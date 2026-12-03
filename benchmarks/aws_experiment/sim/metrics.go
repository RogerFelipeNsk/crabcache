package main

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/HdrHistogram/hdrhistogram-go"
	"github.com/aws/aws-sdk-go-v2/aws"
	"github.com/aws/aws-sdk-go-v2/service/ssm"
	"github.com/redis/go-redis/v9"
)

// LatencySummary captures exact microsecond-resolution HDR percentiles rendered in ms.
type LatencySummary struct {
	Count  int64   `json:"count"`
	MinMs  float64 `json:"min_ms"`
	P50Ms  float64 `json:"p50_ms"`
	P95Ms  float64 `json:"p95_ms"`
	P99Ms  float64 `json:"p99_ms"`
	MaxMs  float64 `json:"max_ms"`
	MeanMs float64 `json:"mean_ms"`
}

func newLatencyHist() *hdrhistogram.Histogram {
	return hdrhistogram.New(1, 60_000_000, 3)
}

func summarizeHist(h *hdrhistogram.Histogram) LatencySummary {
	if h == nil || h.TotalCount() == 0 {
		return LatencySummary{}
	}
	return LatencySummary{
		Count:  h.TotalCount(),
		MinMs:  float64(h.Min()) / 1000.0,
		P50Ms:  float64(h.ValueAtQuantile(50.0)) / 1000.0,
		P95Ms:  float64(h.ValueAtQuantile(95.0)) / 1000.0,
		P99Ms:  float64(h.ValueAtQuantile(99.0)) / 1000.0,
		MaxMs:  float64(h.Max()) / 1000.0,
		MeanMs: h.Mean() / 1000.0,
	}
}

func recordMicros(h *hdrhistogram.Histogram, d time.Duration) {
	us := max(d.Microseconds(), 1)
	if us > 60_000_000 {
		us = 60_000_000
	}
	_ = h.RecordValue(us)
}

// OSMetricsSnapshot mirrors the JSON payload returned by os-metrics-agent.py (:9100).
type OSMetricsSnapshot struct {
	Target        string           `json:"target"`
	PIDs          []int            `json:"pids"`
	VmRSSBytes    uint64           `json:"vm_rss_bytes"`
	ProcCPUTicks  uint64           `json:"proc_cpu_ticks"`
	SysTotalTicks uint64           `json:"sys_total_ticks"`
	SysIdleTicks  uint64           `json:"sys_idle_ticks"`
	CPUCount      int              `json:"cpu_count"`
	OpenFDs       int              `json:"open_fds"`
	Files         map[string]int64 `json:"files"`
}

// OSMetricsClient queries the read-only OS metrics agent on a target EC2 host.
type OSMetricsClient struct {
	endpoint string
	proc     string
	dataDir  string
	http     *http.Client
}

func NewOSMetricsClient(host, proc, dataDir string) *OSMetricsClient {
	if host == "" {
		return nil
	}
	return &OSMetricsClient{
		endpoint: fmt.Sprintf("http://%s:9100/metrics-os?proc=%s&data_dir=%s", host, proc, dataDir),
		proc:     proc,
		dataDir:  dataDir,
		http:     &http.Client{Timeout: 2 * time.Second},
	}
}

func (c *OSMetricsClient) Fetch(ctx context.Context) (OSMetricsSnapshot, error) {
	if c == nil {
		return OSMetricsSnapshot{}, nil
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, c.endpoint, nil)
	if err != nil {
		return OSMetricsSnapshot{}, err
	}
	resp, err := c.http.Do(req)
	if err != nil {
		return OSMetricsSnapshot{}, err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return OSMetricsSnapshot{}, fmt.Errorf("os metrics status %d", resp.StatusCode)
	}
	var snap OSMetricsSnapshot
	if err := json.NewDecoder(resp.Body).Decode(&snap); err != nil {
		return OSMetricsSnapshot{}, err
	}
	return snap, nil
}

// ResourceSample aggregates OS CPU %, VmRSS peak/avg, and open FDs over a window.
type ResourceSample struct {
	PeakRSSBytes uint64  `json:"peak_rss_bytes"`
	LastRSSBytes uint64  `json:"last_rss_bytes"`
	AvgCPUPct    float64 `json:"avg_cpu_pct"`
	PeakCPUPct   float64 `json:"peak_cpu_pct"`
	MaxOpenFDs   int     `json:"max_open_fds"`
}

// ResourceSampler polls OSMetricsClient every 100ms in the background.
type ResourceSampler struct {
	client *OSMetricsClient
	cancel context.CancelFunc
	wg     sync.WaitGroup
	mu     sync.Mutex
	res    ResourceSample
}

func StartResourceSampler(ctx context.Context, client *OSMetricsClient) *ResourceSampler {
	sCtx, cancel := context.WithCancel(ctx)
	rs := &ResourceSampler{client: client, cancel: cancel}
	if client == nil {
		return rs
	}
	rs.wg.Go(func() {
		var first, prev OSMetricsSnapshot
		hasFirst := false
		var peakCPU float64
		ticker := time.NewTicker(100 * time.Millisecond)
		defer ticker.Stop()

		sampleOnce := func() {
			snap, err := client.Fetch(sCtx)
			if err != nil {
				return
			}
			if !hasFirst {
				first = snap
				hasFirst = true
			}
			var instCPU float64
			if prev.SysTotalTicks > 0 && snap.SysTotalTicks > prev.SysTotalTicks && snap.ProcCPUTicks >= prev.ProcCPUTicks {
				dProc := float64(snap.ProcCPUTicks - prev.ProcCPUTicks)
				dSys := float64(snap.SysTotalTicks - prev.SysTotalTicks)
				instCPU = (dProc / dSys) * float64(max(snap.CPUCount, 1)) * 100.0
				peakCPU = max(peakCPU, instCPU)
			}
			var avgCPU float64
			if hasFirst && snap.SysTotalTicks > first.SysTotalTicks && snap.ProcCPUTicks >= first.ProcCPUTicks {
				dProc := float64(snap.ProcCPUTicks - first.ProcCPUTicks)
				dSys := float64(snap.SysTotalTicks - first.SysTotalTicks)
				avgCPU = (dProc / dSys) * float64(max(snap.CPUCount, 1)) * 100.0
			}
			prev = snap

			rs.mu.Lock()
			rs.res.PeakRSSBytes = max(rs.res.PeakRSSBytes, snap.VmRSSBytes)
			rs.res.LastRSSBytes = snap.VmRSSBytes
			rs.res.AvgCPUPct = avgCPU
			rs.res.PeakCPUPct = peakCPU
			rs.res.MaxOpenFDs = max(rs.res.MaxOpenFDs, snap.OpenFDs)
			rs.mu.Unlock()
		}

		sampleOnce()
		for {
			select {
			case <-sCtx.Done():
				sampleOnce()
				return
			case <-ticker.C:
				sampleOnce()
			}
		}
	})
	return rs
}

func (rs *ResourceSampler) Stop() ResourceSample {
	rs.cancel()
	rs.wg.Wait()
	rs.mu.Lock()
	defer rs.mu.Unlock()
	return rs.res
}

// CacheInfo holds parsed fields from Redis / CrabCache INFO.
type CacheInfo struct {
	UsedMemoryBytes        uint64  `json:"used_memory_bytes"`
	UsedMemoryRSSBytes     uint64  `json:"used_memory_rss_bytes"`
	MemFragmentationRatio  float64 `json:"mem_fragmentation_ratio"`
	KeyspaceHits           uint64  `json:"keyspace_hits"`
	KeyspaceMisses         uint64  `json:"keyspace_misses"`
	RejectedConnections    uint64  `json:"rejected_connections"`
	EvictedKeys            uint64  `json:"evicted_keys"`
	ConnectedClients       uint64  `json:"connected_clients"`
	CompressedKeys         uint64  `json:"compressed_keys"`
	CompressionRatio       float64 `json:"compression_ratio"`
	NetMemorySavedBytes    int64   `json:"net_memory_saved_bytes"`
	CompressionDecompressU uint64  `json:"compression_decompress_us"`
	BgsaveInProgress       bool    `json:"bgsave_in_progress"`
	AofRewriteInProgress   bool    `json:"aof_rewrite_in_progress"`
	DB0Keys                uint64  `json:"db0_keys"`
}

func ParseInfoText(raw string) CacheInfo {
	var info CacheInfo
	for line := range strings.SplitSeq(raw, "\n") {
		line = strings.TrimSpace(line)
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		k, v, ok := strings.Cut(line, ":")
		if !ok {
			continue
		}
		switch k {
		case "used_memory":
			info.UsedMemoryBytes, _ = strconv.ParseUint(v, 10, 64)
		case "used_memory_rss":
			info.UsedMemoryRSSBytes, _ = strconv.ParseUint(v, 10, 64)
		case "mem_fragmentation_ratio":
			info.MemFragmentationRatio, _ = strconv.ParseFloat(v, 64)
		case "keyspace_hits":
			info.KeyspaceHits, _ = strconv.ParseUint(v, 10, 64)
		case "keyspace_misses":
			info.KeyspaceMisses, _ = strconv.ParseUint(v, 10, 64)
		case "rejected_connections":
			info.RejectedConnections, _ = strconv.ParseUint(v, 10, 64)
		case "evicted_keys":
			info.EvictedKeys, _ = strconv.ParseUint(v, 10, 64)
		case "connected_clients":
			info.ConnectedClients, _ = strconv.ParseUint(v, 10, 64)
		case "compressed_keys":
			info.CompressedKeys, _ = strconv.ParseUint(v, 10, 64)
		case "compression_ratio":
			info.CompressionRatio, _ = strconv.ParseFloat(v, 64)
		case "compression_net_memory_saved_bytes":
			info.NetMemorySavedBytes, _ = strconv.ParseInt(v, 10, 64)
		case "compression_decompress_us":
			info.CompressionDecompressU, _ = strconv.ParseUint(v, 10, 64)
		case "rdb_bgsave_in_progress":
			info.BgsaveInProgress = v == "1"
		case "aof_rewrite_in_progress":
			info.AofRewriteInProgress = v == "1"
		case "db0":
			for part := range strings.SplitSeq(v, ",") {
				if val, found := strings.CutPrefix(part, "keys="); found {
					info.DB0Keys, _ = strconv.ParseUint(val, 10, 64)
				}
			}
		}
	}
	return info
}

func FetchCacheInfo(ctx context.Context, rdb *redis.Client) (CacheInfo, error) {
	raw, err := rdb.Info(ctx).Result()
	if err != nil {
		return CacheInfo{}, err
	}
	return ParseInfoText(raw), nil
}

// FetchPromMetrics fetches CrabCache /metrics (:9090) text when available.
func FetchPromMetrics(ctx context.Context, host string) string {
	if host == "" {
		return ""
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, fmt.Sprintf("http://%s:9090/metrics", host), nil)
	if err != nil {
		return ""
	}
	client := &http.Client{Timeout: 2 * time.Second}
	resp, err := client.Do(req)
	if err != nil {
		return ""
	}
	defer resp.Body.Close()
	b, _ := io.ReadAll(io.LimitReader(resp.Body, 256*1024))
	return string(b)
}

// TargetController switches container modes / restarts targets via AWS SSM SendCommand.
type TargetController struct {
	ssmClient           *ssm.Client
	crabcacheInstanceID string
	redisInstanceID     string
}

func NewTargetController(ssmClient *ssm.Client, crabID, redisID string) *TargetController {
	return &TargetController{
		ssmClient:           ssmClient,
		crabcacheInstanceID: crabID,
		redisInstanceID:     redisID,
	}
}

func (tc *TargetController) Enabled(engine string) bool {
	if tc == nil || tc.ssmClient == nil {
		return false
	}
	if strings.HasPrefix(engine, "crabcache") {
		return tc.crabcacheInstanceID != ""
	}
	return tc.redisInstanceID != ""
}

func (tc *TargetController) RunCtl(ctx context.Context, engine, mode string) (string, error) {
	if !tc.Enabled(engine) {
		return "", nil
	}
	instanceID := tc.redisInstanceID
	if strings.HasPrefix(engine, "crabcache") {
		instanceID = tc.crabcacheInstanceID
	}
	var out *ssm.SendCommandOutput
	var err error
	for attempt := range 6 {
		out, err = tc.ssmClient.SendCommand(ctx, &ssm.SendCommandInput{
			DocumentName: new("AWS-RunShellScript"),
			InstanceIds:  []string{instanceID},
			Parameters: map[string][]string{
				"commands": {fmt.Sprintf("/usr/local/bin/bench-ctl.sh %s", mode)},
			},
			TimeoutSeconds: new(int32(120)),
		})
		if err == nil {
			break
		}
		if !strings.Contains(err.Error(), "AccessDeniedException") || attempt == 5 {
			return "", fmt.Errorf("ssm send-command (%s %s): %w", engine, mode, err)
		}
		time.Sleep(2 * time.Second)
	}
	cmdID := aws.ToString(out.Command.CommandId)

	deadline := time.Now().Add(90 * time.Second)
	for time.Now().Before(deadline) {
		time.Sleep(1 * time.Second)
		inv, err := tc.ssmClient.GetCommandInvocation(ctx, &ssm.GetCommandInvocationInput{
			CommandId:  new(cmdID),
			InstanceId: new(instanceID),
		})
		if err != nil {
			continue
		}
		switch inv.Status {
		case "Success":
			return aws.ToString(inv.StandardOutputContent), nil
		case "Failed", "Cancelled", "TimedOut":
			return "", fmt.Errorf("bench-ctl %s %s failed (%s): %s", engine, mode, inv.Status, aws.ToString(inv.StandardErrorContent))
		}
	}
	return "", fmt.Errorf("bench-ctl %s %s timed out waiting for SSM", engine, mode)
}
