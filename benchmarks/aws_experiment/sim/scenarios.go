package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/HdrHistogram/hdrhistogram-go"
	"github.com/aws/aws-sdk-go-v2/service/lambda"
	"github.com/redis/go-redis/v9"
)

// SimConfig holds runtime parameters for E1..E8 execution.
type SimConfig struct {
	CrabCacheAddr       string
	RedisAddr           string
	PGDSN               string
	CrabCacheInstanceID string
	RedisInstanceID     string
	LambdaFunctionName  string
	Users               int
	Reps                int
	Dist                string // "zipf" or "uniform"
	E1Workers           []int
	E1Duration          time.Duration
	E1Warmup            time.Duration
	E2Workers           []int
	E2Waves             int
	E3Workers           []int
	E3Duration          time.Duration
	E4Workers           []int
	E4Duration          time.Duration
	E6TrafficWorkers    int
	E8Concurrencies     []int
	OutputDir           string
	PGMaxConns          int32
	Scenarios           map[string]bool
}

func newRedisClient(addr string, poolSize int) *redis.Client {
	return redis.NewClient(&redis.Options{
		Addr:            addr,
		Protocol:        2,
		DisableIdentity: true,
		PoolSize:        max(poolSize, 16),
		MinIdleConns:    min(max(poolSize, 16), 32),
		DialTimeout:     3 * time.Second,
		ReadTimeout:     3 * time.Second,
		WriteTimeout:    3 * time.Second,
		PoolTimeout:     5 * time.Second,
		MaxRetries:      0,
	})
}

func cacheHost(addr string) string {
	h, _, err := net.SplitHostPort(addr)
	if err != nil {
		return addr
	}
	return h
}

func pgHostFromDSN(dsn string) string {
	// Handles postgres://user:pass@host:port/db or key=val
	if _, after, ok := strings.Cut(dsn, "@"); ok {
		hostPort, _, _ := strings.Cut(after, "/")
		h, _, err := net.SplitHostPort(hostPort)
		if err == nil {
			return h
		}
		return hostPort
	}
	return ""
}

func pickUserID(rng *Rng, zipf *ZipfSampler, numUsers int, dist string) int {
	if dist == "uniform" || zipf == nil {
		return rng.IntN(numUsers)
	}
	return zipf.Sample(rng)
}

func prepareTarget(ctx context.Context, tc *TargetController, engine, ctlMode, addr string) (*redis.Client, error) {
	if tc.Enabled(engine) {
		if _, err := tc.RunCtl(ctx, engine, ctlMode); err != nil {
			return nil, err
		}
	}
	rdb := newRedisClient(addr, 128)
	if !tc.Enabled(engine) {
		if err := rdb.FlushAll(ctx).Err(); err != nil {
			_ = rdb.Close()
			return nil, fmt.Errorf("flushall %s: %w", engine, err)
		}
		if strings.HasPrefix(engine, "crabcache") {
			on := "no"
			if engine == "crabcache_pack" {
				on = "yes"
			}
			_ = rdb.Do(ctx, "CONFIG", "SET", "compression", on, "compression-algorithm", "auto", "compression-min-idle", "0").Err()
		}
	}
	for range 40 {
		if err := rdb.Ping(ctx).Err(); err == nil {
			return rdb, nil
		}
		time.Sleep(100 * time.Millisecond)
	}
	_ = rdb.Close()
	return nil, fmt.Errorf("%s not responding to PING at %s", engine, addr)
}

func preloadUsers(ctx context.Context, addr string, numUsers int) (int64, error) {
	const workers = 16
	const batchUsers = 200
	var nextStart atomic.Int64
	var rawBytes atomic.Int64
	var errOnce sync.Once
	var firstErr error

	var wg sync.WaitGroup
	for range workers {
		wg.Go(func() {
			rdb := newRedisClient(addr, 4)
			defer rdb.Close()
			for {
				start := int(nextStart.Add(batchUsers) - batchUsers)
				if start >= numUsers {
					return
				}
				end := min(start+batchUsers, numUsers)
				pipe := rdb.Pipeline()
				var batchBytes int64
				for id := start; id < end; id++ {
					k1, k2, k3 := KeysForUser(id)
					v1 := UserPermJSON(id)
					v2 := UserMenuJSON(id)
					v3 := UserProfileJSON(id)
					batchBytes += int64(len(v1) + len(v2) + len(v3))
					pipe.Set(ctx, k1, v1, 0)
					pipe.Set(ctx, k2, v2, 0)
					pipe.Set(ctx, k3, v3, 0)
				}
				if _, err := pipe.Exec(ctx); err != nil {
					errOnce.Do(func() { firstErr = fmt.Errorf("preload batch %d..%d: %w", start, end, err) })
					return
				}
				rawBytes.Add(batchBytes)
			}
		})
	}
	wg.Wait()
	return rawBytes.Load(), firstErr
}

func waitForCrabPack(ctx context.Context, rdb *redis.Client, timeout time.Duration) CacheInfo {
	deadline := time.Now().Add(timeout)
	var prev uint64
	stable := 0
	var last CacheInfo
	for time.Now().Before(deadline) {
		info, err := FetchCacheInfo(ctx, rdb)
		if err == nil {
			last = info
			if info.CompressedKeys > 0 && info.CompressedKeys == prev {
				stable++
				if stable >= 4 {
					return info
				}
			} else {
				stable = 0
			}
			prev = info.CompressedKeys
		}
		time.Sleep(250 * time.Millisecond)
	}
	return last
}

// --- E1: Hot Cache (Persistent Connections) ---

type E1Run struct {
	Rep                 int            `json:"rep"`
	Mode                string         `json:"mode"`
	ReadMode            string         `json:"read_mode"`
	Workers             int            `json:"workers"`
	DurationSecs        float64        `json:"duration_secs"`
	TotalRequests       int64          `json:"total_requests"`
	TotalOps            int64          `json:"total_ops"`
	ReqPerSec           float64        `json:"req_per_sec"`
	OpsPerSec           float64        `json:"ops_per_sec"`
	Latency             LatencySummary `json:"latency"`
	Hits                int64          `json:"hits"`
	Misses              int64          `json:"misses"`
	HitRatePct          float64        `json:"hit_rate_pct"`
	Errors              int64          `json:"errors"`
	Timeouts            int64          `json:"timeouts"`
	PostLoadRSSBytes    uint64         `json:"post_load_rss_bytes"`
	PostPackRSSBytes    uint64         `json:"post_pack_rss_bytes"`
	PeakRSSBytes        uint64         `json:"peak_rss_bytes"`
	UsedMemoryBytes     uint64         `json:"used_memory_bytes"`
	AvgCPUPct           float64        `json:"avg_cpu_pct"`
	PeakCPUPct          float64        `json:"peak_cpu_pct"`
	MaxOpenFDs          int            `json:"max_open_fds"`
	CompressionRatio    float64        `json:"compression_ratio,omitzero"`
	NetMemorySavedBytes int64          `json:"net_memory_saved_bytes,omitzero"`
	DecompressUs        uint64         `json:"decompress_us,omitzero"`
}

func runE1Block(ctx context.Context, cfg SimConfig, tc *TargetController, rep int, mode string, zipf *ZipfSampler) ([]E1Run, error) {
	addr := cfg.RedisAddr
	proc := "redis"
	ctlMode := "plain"
	if strings.HasPrefix(mode, "crabcache") {
		addr = cfg.CrabCacheAddr
		proc = "crabcache"
		if mode == "crabcache_pack" {
			ctlMode = "pack"
		}
	}

	rdb, err := prepareTarget(ctx, tc, mode, ctlMode, addr)
	if err != nil {
		return nil, err
	}
	defer rdb.Close()

	osClient := NewOSMetricsClient(cacheHost(addr), proc, "")
	if _, err := preloadUsers(ctx, addr, cfg.Users); err != nil {
		return nil, err
	}
	postLoadSnap, _ := osClient.Fetch(ctx)
	postPackSnap := postLoadSnap
	if mode == "crabcache_pack" {
		_ = waitForCrabPack(ctx, rdb, 60*time.Second)
		postPackSnap, _ = osClient.Fetch(ctx)
	}

	// Explicit warmup
	if cfg.E1Warmup > 0 {
		_ = executeE1Pass(ctx, addr, cfg.Users, 32, "mget", cfg.E1Warmup, cfg.Dist, zipf, rep, osClient, rdb)
	}

	var runs []E1Run
	for _, readMode := range []string{"seq", "mget"} {
		for _, w := range cfg.E1Workers {
			run := executeE1Pass(ctx, addr, cfg.Users, w, readMode, cfg.E1Duration, cfg.Dist, zipf, rep, osClient, rdb)
			run.Mode = mode
			run.PostLoadRSSBytes = postLoadSnap.VmRSSBytes
			run.PostPackRSSBytes = postPackSnap.VmRSSBytes
			runs = append(runs, run)
		}
	}
	return runs, nil
}

func executeE1Pass(
	ctx context.Context,
	addr string,
	numUsers, workers int,
	readMode string,
	dur time.Duration,
	dist string,
	zipf *ZipfSampler,
	rep int,
	osClient *OSMetricsClient,
	infoClient *redis.Client,
) E1Run {
	rdb := newRedisClient(addr, workers+16)
	defer rdb.Close()

	sampler := StartResourceSampler(ctx, osClient)
	stopAt := time.Now().Add(dur)

	var hits, misses, errorsCnt, timeoutsCnt atomic.Int64
	hists := make([]*hdrhistogram.Histogram, workers)

	var wg sync.WaitGroup
	start := time.Now()
	for wi := range workers {
		hists[wi] = newLatencyHist()
		wg.Go(func() {
			rng := NewRng(DefaultSeed ^ (uint64(rep) << 16) ^ uint64(wi+1))
			h := hists[wi]
			for time.Now().Before(stopAt) {
				uid := pickUserID(rng, zipf, numUsers, dist)
				k1, k2, k3 := KeysForUser(uid)
				t0 := time.Now()
				if readMode == "mget" {
					vals, err := rdb.MGet(ctx, k1, k2, k3).Result()
					recordMicros(h, time.Since(t0))
					if err != nil {
						if errors.Is(err, context.DeadlineExceeded) {
							timeoutsCnt.Add(1)
						} else {
							errorsCnt.Add(1)
						}
						continue
					}
					for _, v := range vals {
						if v == nil {
							misses.Add(1)
						} else {
							hits.Add(1)
						}
					}
				} else {
					for _, k := range [3]string{k1, k2, k3} {
						_, err := rdb.Get(ctx, k).Bytes()
						if err == nil {
							hits.Add(1)
						} else if errors.Is(err, redis.Nil) {
							misses.Add(1)
						} else if errors.Is(err, context.DeadlineExceeded) {
							timeoutsCnt.Add(1)
						} else {
							errorsCnt.Add(1)
						}
					}
					recordMicros(h, time.Since(t0))
				}
			}
		})
	}
	wg.Wait()
	elapsed := time.Since(start)
	osRes := sampler.Stop()
	cInfo, _ := FetchCacheInfo(ctx, infoClient)

	merged := newLatencyHist()
	for _, h := range hists {
		merged.Merge(h)
	}
	totalReqs := merged.TotalCount()
	totalOps := totalReqs
	if readMode == "seq" {
		totalOps = totalReqs * 3
	}
	hCnt := hits.Load()
	mCnt := misses.Load()
	hitRate := 0.0
	if hCnt+mCnt > 0 {
		hitRate = float64(hCnt) * 100.0 / float64(hCnt+mCnt)
	}
	secs := max(elapsed.Seconds(), 0.001)
	return E1Run{
		Rep:                 rep,
		ReadMode:            readMode,
		Workers:             workers,
		DurationSecs:        secs,
		TotalRequests:       totalReqs,
		TotalOps:            totalOps,
		ReqPerSec:           float64(totalReqs) / secs,
		OpsPerSec:           float64(totalOps) / secs,
		Latency:             summarizeHist(merged),
		Hits:                hCnt,
		Misses:              mCnt,
		HitRatePct:          hitRate,
		Errors:              errorsCnt.Load(),
		Timeouts:            timeoutsCnt.Load(),
		PeakRSSBytes:        osRes.PeakRSSBytes,
		UsedMemoryBytes:     cInfo.UsedMemoryBytes,
		AvgCPUPct:           osRes.AvgCPUPct,
		PeakCPUPct:          osRes.PeakCPUPct,
		MaxOpenFDs:          osRes.MaxOpenFDs,
		CompressionRatio:    cInfo.CompressionRatio,
		NetMemorySavedBytes: cInfo.NetMemorySavedBytes,
		DecompressUs:        cInfo.CompressionDecompressU,
	}
}

// --- E2: Connection Storm ---

type E2Run struct {
	Rep                 int            `json:"rep"`
	Mode                string         `json:"mode"`
	Workers             int            `json:"workers"`
	Waves               int            `json:"waves"`
	TotalAttempts       int64          `json:"total_attempts"`
	FailedConns         int64          `json:"failed_conns"`
	ErrorRatePct        float64        `json:"error_rate_pct"`
	RejectedConnections uint64         `json:"rejected_connections"`
	ConnectLatency      LatencySummary `json:"connect_latency"`
	InvocationLatency   LatencySummary `json:"invocation_latency"`
	MaxOpenFDs          int            `json:"max_open_fds"`
	PeakCPUPct          float64        `json:"peak_cpu_pct"`
	PeakRSSBytes        uint64         `json:"peak_rss_bytes"`
}

func runE2(ctx context.Context, cfg SimConfig, tc *TargetController, rep int, mode string) ([]E2Run, error) {
	addr := cfg.RedisAddr
	proc := "redis"
	if mode == "crabcache_plain" {
		addr = cfg.CrabCacheAddr
		proc = "crabcache"
	}
	rdb, err := prepareTarget(ctx, tc, mode, "plain", addr)
	if err != nil {
		return nil, err
	}
	// Load 1,000 keys so storm invocations read real values.
	seedN := min(cfg.Users, 1000)
	if _, err := preloadUsers(ctx, addr, seedN); err != nil {
		_ = rdb.Close()
		return nil, err
	}
	infoBefore, _ := FetchCacheInfo(ctx, rdb)
	_ = rdb.Close()

	osClient := NewOSMetricsClient(cacheHost(addr), proc, "")
	var runs []E2Run
	for _, w := range cfg.E2Workers {
		sampler := StartResourceSampler(ctx, osClient)
		connMerged := newLatencyHist()
		invMerged := newLatencyHist()
		var failedCnt atomic.Int64

		for wave := range cfg.E2Waves {
			gate := make(chan struct{})
			connHists := make([]*hdrhistogram.Histogram, w)
			invHists := make([]*hdrhistogram.Histogram, w)
			var readyWg sync.WaitGroup
			var doneWg sync.WaitGroup

			for wi := range w {
				connHists[wi] = newLatencyHist()
				invHists[wi] = newLatencyHist()
				readyWg.Add(1)
				doneWg.Go(func() {
					rng := NewRng(DefaultSeed ^ uint64(rep*1000+wave*100+wi+1))
					uid := rng.IntN(seedN)
					k1, k2, k3 := KeysForUser(uid)
					readyWg.Done()
					<-gate

					invStart := time.Now()
					dialStart := time.Now()
					c := redis.NewClient(&redis.Options{
						Addr:            addr,
						Protocol:        2,
						DisableIdentity: true,
						PoolSize:        1,
						DialTimeout:     3 * time.Second,
						ReadTimeout:     3 * time.Second,
						WriteTimeout:    3 * time.Second,
						MaxRetries:      0,
					})
					err := c.Ping(ctx).Err()
					recordMicros(connHists[wi], time.Since(dialStart))
					if err != nil {
						failedCnt.Add(1)
						_ = c.Close()
						return
					}
					if _, err := c.MGet(ctx, k1, k2, k3).Result(); err != nil {
						failedCnt.Add(1)
					}
					recordMicros(invHists[wi], time.Since(invStart))
					_ = c.Close()
				})
			}
			readyWg.Wait()
			close(gate)
			doneWg.Wait()

			for wi := range w {
				connMerged.Merge(connHists[wi])
				invMerged.Merge(invHists[wi])
			}
			time.Sleep(150 * time.Millisecond)
		}

		osRes := sampler.Stop()
		infoCheck := newRedisClient(addr, 2)
		infoAfter, _ := FetchCacheInfo(ctx, infoCheck)
		_ = infoCheck.Close()

		attempts := int64(w) * int64(cfg.E2Waves)
		failed := failedCnt.Load()
		errRate := float64(failed) * 100.0 / float64(max(attempts, 1))
		rejected := uint64(0)
		if infoAfter.RejectedConnections >= infoBefore.RejectedConnections {
			rejected = infoAfter.RejectedConnections - infoBefore.RejectedConnections
		}
		infoBefore = infoAfter

		runs = append(runs, E2Run{
			Rep:                 rep,
			Mode:                mode,
			Workers:             w,
			Waves:               cfg.E2Waves,
			TotalAttempts:       attempts,
			FailedConns:         failed,
			ErrorRatePct:        errRate,
			RejectedConnections: rejected,
			ConnectLatency:      summarizeHist(connMerged),
			InvocationLatency:   summarizeHist(invMerged),
			MaxOpenFDs:          osRes.MaxOpenFDs,
			PeakCPUPct:          osRes.PeakCPUPct,
			PeakRSSBytes:        osRes.PeakRSSBytes,
		})
	}
	return runs, nil
}

// --- E3: Cold Cache (Global Cold Start -> Real PostgreSQL) ---

type HitRateSample struct {
	Second     int     `json:"second"`
	HitRatePct float64 `json:"hit_rate_pct"`
}

type E3Run struct {
	Rep               int             `json:"rep"`
	Mode              string          `json:"mode"`
	Workers           int             `json:"workers"`
	DurationSecs      float64         `json:"duration_secs"`
	TotalRequests     int64           `json:"total_requests"`
	ReqPerSec         float64         `json:"req_per_sec"`
	AppLatency        LatencySummary  `json:"app_latency"`
	Hits              int64           `json:"hits"`
	Misses            int64           `json:"misses"`
	FinalHitRatePct   float64         `json:"final_hit_rate_pct"`
	TimeTo80PctSec    float64         `json:"time_to_80_pct_sec"`
	Errors            int64           `json:"errors"`
	PG                PGStatDelta     `json:"pg"`
	PGPeakCPUPct      float64         `json:"pg_peak_cpu_pct"`
	PGPeakRSSBytes    uint64          `json:"pg_peak_rss_bytes"`
	CachePeakRSSBytes uint64          `json:"cache_peak_rss_bytes"`
	HitRateCurve      []HitRateSample `json:"hit_rate_curve"`
}

func runE3(ctx context.Context, cfg SimConfig, tc *TargetController, pg *PGStore, rep int, mode string, zipf *ZipfSampler) ([]E3Run, error) {
	addr := cfg.RedisAddr
	proc := "redis"
	if mode == "crabcache_plain" {
		addr = cfg.CrabCacheAddr
		proc = "crabcache"
	}

	pgOS := NewOSMetricsClient(pgHostFromDSN(cfg.PGDSN), "postgres", "")
	cacheOS := NewOSMetricsClient(cacheHost(addr), proc, "")

	var runs []E3Run
	for _, w := range cfg.E3Workers {
		rdb, err := prepareTarget(ctx, tc, mode, "plain", addr)
		if err != nil {
			return nil, err
		}
		_ = rdb.Close()
		rdb = newRedisClient(addr, w+16)

		pg.ResetCounters()
		pgSampler := StartPGSampler(ctx, pg)
		pgOSSampler := StartResourceSampler(ctx, pgOS)
		cacheOSSampler := StartResourceSampler(ctx, cacheOS)

		var hits, misses, errCnt atomic.Int64
		appHists := make([]*hdrhistogram.Histogram, w)
		pgHists := make([]*hdrhistogram.Histogram, w)

		stopAt := time.Now().Add(cfg.E3Duration)
		var curveMu sync.Mutex
		var curve []HitRateSample
		timeTo80 := -1.0

		curveCtx, curveCancel := context.WithCancel(ctx)
		var curveWg sync.WaitGroup
		curveWg.Go(func() {
			var prevH, prevM int64
			sec := 0
			ticker := time.NewTicker(1 * time.Second)
			defer ticker.Stop()
			for {
				select {
				case <-curveCtx.Done():
					return
				case <-ticker.C:
					sec++
					curH := hits.Load()
					curM := misses.Load()
					dH := curH - prevH
					dM := curM - prevM
					prevH, prevM = curH, curM
					pct := 0.0
					if dH+dM > 0 {
						pct = float64(dH) * 100.0 / float64(dH+dM)
					}
					curveMu.Lock()
					curve = append(curve, HitRateSample{Second: sec, HitRatePct: pct})
					if timeTo80 < 0 && pct >= 80.0 {
						timeTo80 = float64(sec)
					}
					curveMu.Unlock()
				}
			}
		})

		start := time.Now()
		var wg sync.WaitGroup
		for wi := range w {
			appHists[wi] = newLatencyHist()
			pgHists[wi] = newLatencyHist()
			wg.Go(func() {
				rng := NewRng(DefaultSeed ^ uint64(rep*1000+wi+1))
				ah := appHists[wi]
				ph := pgHists[wi]
				for time.Now().Before(stopAt) {
					uid := pickUserID(rng, zipf, cfg.Users, cfg.Dist)
					k1, k2, k3 := KeysForUser(uid)
					t0 := time.Now()
					vals, err := rdb.MGet(ctx, k1, k2, k3).Result()
					if err != nil {
						errCnt.Add(1)
						continue
					}
					allHit := true
					for _, v := range vals {
						if v == nil {
							allHit = false
							break
						}
					}
					if allHit {
						hits.Add(1)
						recordMicros(ah, time.Since(t0))
						continue
					}
					misses.Add(1)
					rows, err := pg.QueryUserEntries(ctx, uid, ph)
					if err != nil {
						errCnt.Add(1)
						continue
					}
					pipe := rdb.Pipeline()
					for k, payload := range rows {
						pipe.Set(ctx, k, payload, 5*time.Minute)
					}
					_, _ = pipe.Exec(ctx)
					recordMicros(ah, time.Since(t0))
				}
			})
		}
		wg.Wait()
		elapsed := time.Since(start)
		curveCancel()
		curveWg.Wait()
		_ = rdb.Close()

		appMerged := newLatencyHist()
		pgMerged := newLatencyHist()
		for wi := range w {
			appMerged.Merge(appHists[wi])
			pgMerged.Merge(pgHists[wi])
		}
		pgDelta := pgSampler.Stop(elapsed, pgMerged)
		pgOSRes := pgOSSampler.Stop()
		cacheOSRes := cacheOSSampler.Stop()

		hCnt := hits.Load()
		mCnt := misses.Load()
		finalHitRate := 0.0
		if hCnt+mCnt > 0 {
			finalHitRate = float64(hCnt) * 100.0 / float64(hCnt+mCnt)
		}
		secs := max(elapsed.Seconds(), 0.001)
		runs = append(runs, E3Run{
			Rep:               rep,
			Mode:              mode,
			Workers:           w,
			DurationSecs:      secs,
			TotalRequests:     appMerged.TotalCount(),
			ReqPerSec:         float64(appMerged.TotalCount()) / secs,
			AppLatency:        summarizeHist(appMerged),
			Hits:              hCnt,
			Misses:            mCnt,
			FinalHitRatePct:   finalHitRate,
			TimeTo80PctSec:    timeTo80,
			Errors:            errCnt.Load(),
			PG:                pgDelta,
			PGPeakCPUPct:      pgOSRes.PeakCPUPct,
			PGPeakRSSBytes:    pgOSRes.PeakRSSBytes,
			CachePeakRSSBytes: cacheOSRes.PeakRSSBytes,
			HitRateCurve:      curve,
		})
	}
	return runs, nil
}

// --- E4: 8AM Peak + Anti-Stampede (SWR vs TTL) ---

type E4Run struct {
	Rep            int            `json:"rep"`
	Mode           string         `json:"mode"`
	Workers        int            `json:"workers"`
	DurationSecs   float64        `json:"duration_secs"`
	TotalRequests  int64          `json:"total_requests"`
	ReqPerSec      float64        `json:"req_per_sec"`
	AppLatency     LatencySummary `json:"app_latency"`
	PG             PGStatDelta    `json:"pg"`
	PGPeakCPUPct   float64        `json:"pg_peak_cpu_pct"`
	RefreshCount   int64          `json:"refresh_count"`
	StaleServed    int64          `json:"stale_served"`
	Misses         int64          `json:"misses"`
	Errors         int64          `json:"errors"`
}

func runE4(ctx context.Context, cfg SimConfig, tc *TargetController, pg *PGStore, rep int, mode string) ([]E4Run, error) {
	isSWR := mode == "crabcache_swr"
	addr := cfg.RedisAddr
	engine := "redis"
	if isSWR {
		addr = cfg.CrabCacheAddr
		engine = "crabcache_plain"
	}
	pgOS := NewOSMetricsClient(pgHostFromDSN(cfg.PGDSN), "postgres", "")
	const hotKeys = 5

	var runs []E4Run
	for _, w := range cfg.E4Workers {
		rdb, err := prepareTarget(ctx, tc, engine, "plain", addr)
		if err != nil {
			return nil, err
		}
		// Pre-seed 5 hot keys with 1500ms soft/hard TTL so waves hit synchronized expiry.
		for k := range hotKeys {
			key := fmt.Sprintf("user_menu:%d", k)
			val := UserMenuJSON(k)
			if isSWR {
				if err := rdb.Do(ctx, "SW.SET", key, val, "SOFT", 1500, "HARD", 10000, "LEASE", 2000).Err(); err != nil {
					_ = rdb.Close()
					return nil, fmt.Errorf("sw.set seed: %w", err)
				}
			} else {
				if err := rdb.Set(ctx, key, val, 1500*time.Millisecond).Err(); err != nil {
					_ = rdb.Close()
					return nil, fmt.Errorf("redis set seed: %w", err)
				}
			}
		}
		_ = rdb.Close()

		rdb = newRedisClient(addr, w+16)
		pg.ResetCounters()
		pgSampler := StartPGSampler(ctx, pg)
		pgOSSampler := StartResourceSampler(ctx, pgOS)

		var refreshCnt, staleCnt, missCnt, errCnt atomic.Int64
		appHists := make([]*hdrhistogram.Histogram, w)
		pgHists := make([]*hdrhistogram.Histogram, w)
		stopAt := time.Now().Add(cfg.E4Duration)

		start := time.Now()
		var wg sync.WaitGroup
		for wi := range w {
			appHists[wi] = newLatencyHist()
			pgHists[wi] = newLatencyHist()
			wg.Go(func() {
				ah := appHists[wi]
				ph := pgHists[wi]
				keyIdx := wi % hotKeys
				key := fmt.Sprintf("user_menu:%d", keyIdx)
				for time.Now().Before(stopAt) {
					t0 := time.Now()
					if isSWR {
						res, err := rdb.Do(ctx, "SW.GET", key).Slice()
						if err != nil || len(res) != 2 {
							errCnt.Add(1)
							continue
						}
						state, _ := res[1].(string)
						switch state {
						case "fresh":
						case "stale":
							staleCnt.Add(1)
						case "refresh":
							refreshCnt.Add(1)
							fresh, err := pg.QueryKey(ctx, key, ph)
							if err != nil {
								errCnt.Add(1)
							} else {
								_ = rdb.Do(ctx, "SW.SET", key, fresh, "SOFT", 1500, "HARD", 10000, "LEASE", 2000).Err()
							}
						default:
							missCnt.Add(1)
							fresh, err := pg.QueryKey(ctx, key, ph)
							if err != nil {
								errCnt.Add(1)
							} else {
								_ = rdb.Do(ctx, "SW.SET", key, fresh, "SOFT", 1500, "HARD", 10000, "LEASE", 2000).Err()
							}
						}
					} else {
						_, err := rdb.Get(ctx, key).Bytes()
						if errors.Is(err, redis.Nil) {
							missCnt.Add(1)
							fresh, err := pg.QueryKey(ctx, key, ph)
							if err != nil {
								errCnt.Add(1)
							} else {
								_ = rdb.Set(ctx, key, fresh, 1500*time.Millisecond).Err()
							}
						} else if err != nil {
							errCnt.Add(1)
						}
					}
					recordMicros(ah, time.Since(t0))
					time.Sleep(2 * time.Millisecond)
				}
			})
		}
		wg.Wait()
		elapsed := time.Since(start)
		_ = rdb.Close()

		appMerged := newLatencyHist()
		pgMerged := newLatencyHist()
		for wi := range w {
			appMerged.Merge(appHists[wi])
			pgMerged.Merge(pgHists[wi])
		}
		pgDelta := pgSampler.Stop(elapsed, pgMerged)
		pgOSRes := pgOSSampler.Stop()
		secs := max(elapsed.Seconds(), 0.001)

		runs = append(runs, E4Run{
			Rep:           rep,
			Mode:          mode,
			Workers:       w,
			DurationSecs:  secs,
			TotalRequests: appMerged.TotalCount(),
			ReqPerSec:     float64(appMerged.TotalCount()) / secs,
			AppLatency:    summarizeHist(appMerged),
			PG:            pgDelta,
			PGPeakCPUPct:  pgOSRes.PeakCPUPct,
			RefreshCount:  refreshCnt.Load(),
			StaleServed:   staleCnt.Load(),
			Misses:        missCnt.Load(),
			Errors:        errCnt.Load(),
		})
	}
	return runs, nil
}

// --- E5: Linux Memory Efficiency (~570 MB JSON) ---

type E5Run struct {
	Rep                   int     `json:"rep"`
	Mode                  string  `json:"mode"`
	Users                 int     `json:"users"`
	KeysLoaded            int     `json:"keys_loaded"`
	RawPayloadBytes       int64   `json:"raw_payload_bytes"`
	PostLoadRSSBytes      uint64  `json:"post_load_rss_bytes"`
	PostPackRSSBytes      uint64  `json:"post_pack_rss_bytes"`
	UsedMemoryBytes       uint64  `json:"used_memory_bytes"`
	UsedMemoryRSSBytes    uint64  `json:"used_memory_rss_bytes"`
	MemFragmentationRatio float64 `json:"mem_fragmentation_ratio"`
	CompressedKeys        uint64  `json:"compressed_keys"`
	CompressionRatio      float64 `json:"compression_ratio"`
	NetMemorySavedBytes   int64   `json:"net_memory_saved_bytes"`
	FitsInHalfInstance4GB bool    `json:"fits_in_half_instance_4gb"`
}

func runE5(ctx context.Context, cfg SimConfig, tc *TargetController, rep int, mode string) (E5Run, error) {
	addr := cfg.RedisAddr
	proc := "redis"
	ctlMode := "plain"
	if strings.HasPrefix(mode, "crabcache") {
		addr = cfg.CrabCacheAddr
		proc = "crabcache"
		if mode == "crabcache_pack" {
			ctlMode = "pack"
		}
	}
	rdb, err := prepareTarget(ctx, tc, mode, ctlMode, addr)
	if err != nil {
		return E5Run{}, err
	}
	defer rdb.Close()

	osClient := NewOSMetricsClient(cacheHost(addr), proc, "")
	rawBytes, err := preloadUsers(ctx, addr, cfg.Users)
	if err != nil {
		return E5Run{}, err
	}
	loadSnap, _ := osClient.Fetch(ctx)
	packSnap := loadSnap
	if mode == "crabcache_pack" {
		_ = waitForCrabPack(ctx, rdb, 60*time.Second)
		packSnap, _ = osClient.Fetch(ctx)
	}
	info, _ := FetchCacheInfo(ctx, rdb)
	effectiveRSS := packSnap.VmRSSBytes
	if effectiveRSS == 0 {
		effectiveRSS = info.UsedMemoryRSSBytes
	}

	return E5Run{
		Rep:                   rep,
		Mode:                  mode,
		Users:                 cfg.Users,
		KeysLoaded:            cfg.Users * 3,
		RawPayloadBytes:       rawBytes,
		PostLoadRSSBytes:      loadSnap.VmRSSBytes,
		PostPackRSSBytes:      effectiveRSS,
		UsedMemoryBytes:       info.UsedMemoryBytes,
		UsedMemoryRSSBytes:    info.UsedMemoryRSSBytes,
		MemFragmentationRatio: info.MemFragmentationRatio,
		CompressedKeys:        info.CompressedKeys,
		CompressionRatio:      info.CompressionRatio,
		NetMemorySavedBytes:   info.NetMemorySavedBytes,
		FitsInHalfInstance4GB: effectiveRSS < 3*1024*1024*1024,
	}, nil
}

// --- E6: Persistence under Load (BGSAVE + Restart + 100% Integrity) ---

type E6Run struct {
	Rep                int            `json:"rep"`
	Mode               string         `json:"mode"`
	PreBgsaveRSSBytes  uint64         `json:"pre_bgsave_rss_bytes"`
	PeakBgsaveRSSBytes uint64         `json:"peak_bgsave_rss_bytes"`
	RSSOverheadBytes   uint64         `json:"rss_overhead_bytes"`
	BeforeLatency      LatencySummary `json:"before_latency"`
	DuringLatency      LatencySummary `json:"during_latency"`
	BgsaveDurationMs   float64        `json:"bgsave_duration_ms"`
	SnapshotFileBytes  int64          `json:"snapshot_file_bytes"`
	WalAofFileBytes    int64          `json:"wal_aof_file_bytes"`
	RecoveryMs         float64        `json:"recovery_ms"`
	IntegrityOK        bool           `json:"integrity_ok"`
	IntegrityErrors    int64          `json:"integrity_errors"`
}

func runE6(ctx context.Context, cfg SimConfig, tc *TargetController, rep int, mode string) (E6Run, error) {
	isCrab := mode == "crabcache_persist"
	addr := cfg.RedisAddr
	proc := "redis"
	dataDir := "/var/lib/redis"
	if isCrab {
		addr = cfg.CrabCacheAddr
		proc = "crabcache"
		dataDir = "/var/lib/crabcache"
	}

	rdb, err := prepareTarget(ctx, tc, mode, "persist", addr)
	if err != nil {
		return E6Run{}, err
	}
	if _, err := preloadUsers(ctx, addr, cfg.Users); err != nil {
		_ = rdb.Close()
		return E6Run{}, err
	}
	if isCrab {
		_ = waitForCrabPack(ctx, rdb, 60*time.Second)
	} else {
		// Wait for any automatic post-preload Redis AOF rewrite fork() to settle
		// before measuring baseline RSS and BGSAVE overhead.
		for range 240 {
			info, err := FetchCacheInfo(ctx, rdb)
			if err == nil && !info.AofRewriteInProgress && !info.BgsaveInProgress {
				break
			}
			time.Sleep(250 * time.Millisecond)
		}
	}

	osClient := NewOSMetricsClient(cacheHost(addr), proc, dataDir)
	preSnap, _ := osClient.Fetch(ctx)

	// Run background traffic (64 workers) before & during BGSAVE
	beforeHist := runShortTraffic(ctx, addr, cfg.Users, 64, 3*time.Second)

	bgCtx, bgCancel := context.WithCancel(ctx)
	duringHistCh := make(chan *hdrhistogram.Histogram, 1)
	go func() {
		duringHistCh <- runShortTrafficUntilCancel(bgCtx, addr, cfg.Users, 64)
	}()

	sampler := StartResourceSampler(ctx, osClient)
	bgStart := time.Now()
	var bgErr error
	for range 120 {
		bgErr = rdb.BgSave(ctx).Err()
		if bgErr == nil || !strings.Contains(bgErr.Error(), "Another child process is active") {
			break
		}
		time.Sleep(500 * time.Millisecond)
		bgStart = time.Now()
	}
	if bgErr != nil {
		bgCancel()
		<-duringHistCh
		_ = sampler.Stop()
		_ = rdb.Close()
		return E6Run{}, fmt.Errorf("bgsave %s: %w", mode, bgErr)
	}

	for range 400 {
		time.Sleep(150 * time.Millisecond)
		info, err := FetchCacheInfo(ctx, rdb)
		if err == nil && !info.BgsaveInProgress && time.Since(bgStart) >= 300*time.Millisecond {
			break
		}
	}
	bgDurationMs := float64(time.Since(bgStart).Microseconds()) / 1000.0
	bgCancel()
	duringHist := <-duringHistCh
	osRes := sampler.Stop()
	fileSnap, _ := osClient.Fetch(ctx)
	_ = rdb.Close()

	var snapBytes, walBytes int64
	for name, sz := range fileSnap.Files {
		if strings.HasSuffix(name, ".crab") || strings.HasSuffix(name, ".rdb") {
			snapBytes += sz
		} else if strings.Contains(name, "appendonly") || strings.HasSuffix(name, ".wal") || strings.HasSuffix(name, ".aof") {
			walBytes += sz
		}
	}

	var recoveryMs float64
	if tc.Enabled(mode) {
		out, err := tc.RunCtl(ctx, mode, "restart-persist")
		if err != nil {
			return E6Run{}, err
		}
		for line := range strings.SplitSeq(out, "\n") {
			if val, ok := strings.CutPrefix(strings.TrimSpace(line), "RECOVERY_MS="); ok {
				recoveryMs, _ = strconv.ParseFloat(val, 64)
			}
		}
	}

	// Verify 100% key integrity (sample up to all users in batches)
	checkClient := newRedisClient(addr, 16)
	defer checkClient.Close()
	var integrityErrs int64
	const batch = 250
	for start := 0; start < cfg.Users; start += batch {
		end := min(start+batch, cfg.Users)
		pipe := checkClient.Pipeline()
		cmds := make([]*redis.StringCmd, 0, (end-start)*3)
		expected := make([][]byte, 0, (end-start)*3)
		for id := start; id < end; id++ {
			k1, k2, k3 := KeysForUser(id)
			cmds = append(cmds, pipe.Get(ctx, k1), pipe.Get(ctx, k2), pipe.Get(ctx, k3))
			expected = append(expected, UserPermJSON(id), UserMenuJSON(id), UserProfileJSON(id))
		}
		_, _ = pipe.Exec(ctx)
		for i, c := range cmds {
			b, err := c.Bytes()
			if err != nil || string(b) != string(expected[i]) {
				integrityErrs++
			}
		}
	}

	peakRSS := max(osRes.PeakRSSBytes, preSnap.VmRSSBytes)
	overhead := uint64(0)
	if peakRSS > preSnap.VmRSSBytes {
		overhead = peakRSS - preSnap.VmRSSBytes
	}
	return E6Run{
		Rep:                rep,
		Mode:               mode,
		PreBgsaveRSSBytes:  preSnap.VmRSSBytes,
		PeakBgsaveRSSBytes: peakRSS,
		RSSOverheadBytes:   overhead,
		BeforeLatency:      summarizeHist(beforeHist),
		DuringLatency:      summarizeHist(duringHist),
		BgsaveDurationMs:   bgDurationMs,
		SnapshotFileBytes:  snapBytes,
		WalAofFileBytes:    walBytes,
		RecoveryMs:         recoveryMs,
		IntegrityOK:        integrityErrs == 0,
		IntegrityErrors:    integrityErrs,
	}, nil
}

func runShortTraffic(ctx context.Context, addr string, numUsers, workers int, dur time.Duration) *hdrhistogram.Histogram {
	tCtx, cancel := context.WithTimeout(ctx, dur)
	defer cancel()
	return runShortTrafficUntilCancel(tCtx, addr, numUsers, workers)
}

func runShortTrafficUntilCancel(ctx context.Context, addr string, numUsers, workers int) *hdrhistogram.Histogram {
	rdb := newRedisClient(addr, workers+8)
	defer rdb.Close()
	hists := make([]*hdrhistogram.Histogram, workers)
	var wg sync.WaitGroup
	for wi := range workers {
		hists[wi] = newLatencyHist()
		wg.Go(func() {
			rng := NewRng(DefaultSeed ^ uint64(wi+77))
			h := hists[wi]
			for ctx.Err() == nil {
				id := rng.IntN(numUsers)
				k, _, _ := KeysForUser(id)
				t0 := time.Now()
				_ = rdb.Get(ctx, k).Err()
				recordMicros(h, time.Since(t0))
			}
		})
	}
	wg.Wait()
	merged := newLatencyHist()
	for _, h := range hists {
		merged.Merge(h)
	}
	return merged
}

// --- E7: Consistency & Mass Invalidation ---

type E7Run struct {
	Rep                  int     `json:"rep"`
	Mode                 string  `json:"mode"`
	PointConsistencyOK   bool    `json:"point_consistency_ok"`
	UsersInvalidated     int     `json:"users_invalidated"`
	InvalidationMs       float64 `json:"invalidation_ms"`
	InvalidationUs       float64 `json:"invalidation_us"`
	PermP50DuringMs      float64 `json:"perm_p50_during_ms"`
	PermP99DuringMs      float64 `json:"perm_p99_during_ms"`
	RemainingMenuKeys    int     `json:"remaining_menu_keys"`
	IntactPermKeys       int     `json:"intact_perm_keys"`
}

func runE7(ctx context.Context, cfg SimConfig, tc *TargetController, pg *PGStore, rep int, mode string) (E7Run, error) {
	isCrab := mode == "crabcache"
	addr := cfg.RedisAddr
	engine := "redis"
	if isCrab {
		addr = cfg.CrabCacheAddr
		engine = "crabcache_plain"
	}
	rdb, err := prepareTarget(ctx, tc, engine, "plain", addr)
	if err != nil {
		return E7Run{}, err
	}
	defer rdb.Close()

	// Part (a): Point update in PG + DEL invalidation + immediate verify
	const targetUID = 42
	if targetUID >= cfg.Users {
		return E7Run{}, fmt.Errorf("users=%d too small for E7 point check", cfg.Users)
	}
	_, _, profKey := KeysForUser(targetUID)
	origProfile := UserProfileJSON(targetUID)
	if err := rdb.Set(ctx, profKey, origProfile, 5*time.Minute).Err(); err != nil {
		return E7Run{}, err
	}
	updatedProfile := append([]byte(nil), origProfile...)
	updatedProfile = []byte(strings.Replace(string(updatedProfile), `"verified":true`, `"verified":false`, 1))
	if err := pg.UpdateKey(ctx, profKey, updatedProfile); err != nil {
		return E7Run{}, err
	}
	if err := rdb.Del(ctx, profKey).Err(); err != nil {
		return E7Run{}, err
	}
	_, err = rdb.Get(ctx, profKey).Bytes()
	pointOK := errors.Is(err, redis.Nil)
	if pointOK {
		fromPG, err := pg.QueryKey(ctx, profKey, nil)
		pointOK = err == nil && string(fromPG) == string(updatedProfile)
		if pointOK {
			_ = rdb.Set(ctx, profKey, fromPG, 5*time.Minute).Err()
			gotAfter, err := rdb.Get(ctx, profKey).Bytes()
			pointOK = err == nil && string(gotAfter) == string(updatedProfile)
		}
	}
	// Restore original row in PG so future runs see deterministic state.
	_ = pg.UpdateKey(ctx, profKey, origProfile)

	// Part (b): Load user_menu:* and user_perm:* for all users, invalidate user_menu:* under active user_perm:* reads.
	if _, err := preloadUsers(ctx, addr, cfg.Users); err != nil {
		return E7Run{}, err
	}

	readCtx, readCancel := context.WithCancel(ctx)
	histCh := make(chan *hdrhistogram.Histogram, 1)
	go func() {
		histCh <- runShortTrafficUntilCancel(readCtx, addr, cfg.Users, 32)
	}()
	time.Sleep(250 * time.Millisecond)

	t0 := time.Now()
	if isCrab {
		if err := rdb.Do(ctx, "PREFIX.DEL", "user_menu:").Err(); err != nil {
			readCancel()
			<-histCh
			return E7Run{}, fmt.Errorf("prefix.del: %w", err)
		}
	} else {
		var cursor uint64
		for {
			keys, next, err := rdb.Scan(ctx, cursor, "user_menu:*", 1000).Result()
			if err != nil {
				readCancel()
				<-histCh
				return E7Run{}, fmt.Errorf("scan: %w", err)
			}
			if len(keys) > 0 {
				if err := rdb.Unlink(ctx, keys...).Err(); err != nil {
					readCancel()
					<-histCh
					return E7Run{}, fmt.Errorf("unlink: %w", err)
				}
			}
			cursor = next
			if cursor == 0 {
				break
			}
		}
	}
	invElapsed := time.Since(t0)
	time.Sleep(250 * time.Millisecond)
	readCancel()
	permHist := <-histCh
	permSum := summarizeHist(permHist)

	// Verify 0 remaining user_menu:* and all user_perm:* intact
	remMenu := 0
	intactPerm := 0
	const checkBatch = 500
	for start := 0; start < cfg.Users; start += checkBatch {
		end := min(start+checkBatch, cfg.Users)
		pipe := rdb.Pipeline()
		mCmds := make([]*redis.IntCmd, 0, end-start)
		pCmds := make([]*redis.IntCmd, 0, end-start)
		for id := start; id < end; id++ {
			kp, km, _ := KeysForUser(id)
			mCmds = append(mCmds, pipe.Exists(ctx, km))
			pCmds = append(pCmds, pipe.Exists(ctx, kp))
		}
		_, _ = pipe.Exec(ctx)
		for i := range mCmds {
			if mCmds[i].Val() > 0 {
				remMenu++
			}
			if pCmds[i].Val() > 0 {
				intactPerm++
			}
		}
	}

	return E7Run{
		Rep:                rep,
		Mode:               mode,
		PointConsistencyOK: pointOK,
		UsersInvalidated:   cfg.Users,
		InvalidationMs:     float64(invElapsed.Microseconds()) / 1000.0,
		InvalidationUs:     float64(invElapsed.Microseconds()),
		PermP50DuringMs:    permSum.P50Ms,
		PermP99DuringMs:    permSum.P99Ms,
		RemainingMenuKeys:  remMenu,
		IntactPermKeys:     intactPerm,
	}, nil
}

// --- E8: Real AWS Lambda VPC Validation (Optional) ---

type LambdaPayload struct {
	Target string `json:"target"` // "crabcache" or "redis"
	UserID int    `json:"user_id"`
	Mode   string `json:"mode"` // "seq" or "mget"
}

type LambdaResult struct {
	Target    string  `json:"target"`
	ColdStart bool    `json:"cold_start"`
	ConnectMs float64 `json:"connect_ms"`
	CacheMs   float64 `json:"cache_ms"`
	TotalMs   float64 `json:"total_ms"`
	Hits      int     `json:"hits"`
	Error     string  `json:"error,omitempty"`
}

type E8Run struct {
	Target         string         `json:"target"`
	Concurrency    int            `json:"concurrency"`
	Invocations    int            `json:"invocations"`
	ColdStarts     int64          `json:"cold_starts"`
	Errors         int64          `json:"errors"`
	ClientLatency  LatencySummary `json:"client_latency"`
	LambdaLatency  LatencySummary `json:"lambda_latency"`
}

func runE8(ctx context.Context, cfg SimConfig, lambdaClient *lambda.Client) ([]E8Run, error) {
	if lambdaClient == nil || cfg.LambdaFunctionName == "" {
		return nil, nil
	}
	// Ensure CrabCache and Redis both have keys populated
	for _, addr := range []string{cfg.CrabCacheAddr, cfg.RedisAddr} {
		if _, err := preloadUsers(ctx, addr, min(cfg.Users, 10000)); err != nil {
			return nil, fmt.Errorf("e8 preload %s: %w", addr, err)
		}
	}

	var runs []E8Run
	for _, target := range []string{"redis", "crabcache"} {
		for _, conc := range cfg.E8Concurrencies {
			clientHist := newLatencyHist()
			lambdaHist := newLatencyHist()
			var coldCnt, errCnt atomic.Int64
			var mu sync.Mutex
			var wg sync.WaitGroup

			for wi := range conc {
				wg.Go(func() {
					payloadBytes, _ := json.Marshal(LambdaPayload{
						Target: target,
						UserID: wi % min(cfg.Users, 1000),
						Mode:   "mget",
					})
					t0 := time.Now()
					out, err := lambdaClient.Invoke(ctx, &lambda.InvokeInput{
						FunctionName: new(cfg.LambdaFunctionName),
						Payload:      payloadBytes,
					})
					cDur := time.Since(t0)
					if err != nil || out.FunctionError != nil {
						errCnt.Add(1)
						return
					}
					var res LambdaResult
					if err := json.Unmarshal(out.Payload, &res); err != nil || res.Error != "" {
						errCnt.Add(1)
						return
					}
					if res.ColdStart {
						coldCnt.Add(1)
					}
					mu.Lock()
					recordMicros(clientHist, cDur)
					recordMicros(lambdaHist, time.Duration(res.TotalMs*float64(time.Millisecond)))
					mu.Unlock()
				})
			}
			wg.Wait()

			runs = append(runs, E8Run{
				Target:        target,
				Concurrency:   conc,
				Invocations:   conc,
				ColdStarts:    coldCnt.Load(),
				Errors:        errCnt.Load(),
				ClientLatency: summarizeHist(clientHist),
				LambdaLatency: summarizeHist(lambdaHist),
			})
		}
	}
	return runs, nil
}
