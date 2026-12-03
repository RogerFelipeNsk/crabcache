package main

import (
	"bytes"
	"encoding/json"
	"strings"
	"testing"
	"time"
)

func TestDatasetDeterminismAndPayloadSize(t *testing.T) {
	p1 := UserPermJSON(42)
	p2 := UserPermJSON(42)
	if !bytes.Equal(p1, p2) {
		t.Fatalf("UserPermJSON is not deterministic")
	}

	m1 := UserMenuJSON(42)
	pr1 := UserProfileJSON(42)
	if !json.Valid(p1) || !json.Valid(m1) || !json.Valid(pr1) {
		t.Fatalf("generated payloads must be valid JSON")
	}

	// Verify approximate sizes match spec (~1.5 KB, ~3.0 KB, ~1.2 KB -> ~5.7 KB/user => ~570 MB for 100k).
	totalPerUser := len(p1) + len(m1) + len(pr1)
	if totalPerUser < 5000 || totalPerUser > 6800 {
		t.Fatalf("unexpected total payload per user: %d bytes (perm=%d menu=%d profile=%d)",
			totalPerUser, len(p1), len(m1), len(pr1))
	}
}

func TestZipfSkew8020(t *testing.T) {
	const n = 1000
	z := NewZipfSampler(n, 0.92)
	rng := NewRng(DefaultSeed)
	top20 := n / 5
	var topHits int
	const samples = 20_000
	for range samples {
		id := z.Sample(rng)
		if id < 0 || id >= n {
			t.Fatalf("out of range sample: %d", id)
		}
		if id < top20 {
			topHits++
		}
	}
	pct := float64(topHits) * 100.0 / float64(samples)
	if pct < 65.0 || pct > 90.0 {
		t.Fatalf("expected strong Zipf skew for top 20%% keys, got %.2f%%", pct)
	}
}

func TestParseInfoTextAndLatencySummary(t *testing.T) {
	rawInfo := "# Memory\r\nused_memory:10485760\r\nused_memory_rss:12582912\r\nmem_fragmentation_ratio:1.20\r\n# Compression\r\ncompressed_keys:300000\r\ncompression_ratio:4.12\r\ncompression_net_memory_saved_bytes:400000000\r\ncompression_decompress_us:15400\r\n# Persistence\r\nrdb_bgsave_in_progress:1\r\n# Keyspace\r\ndb0:keys=300000,expires=10,avg_ttl=0\r\n"
	info := ParseInfoText(rawInfo)
	if info.UsedMemoryBytes != 10485760 || info.CompressedKeys != 300000 || !info.BgsaveInProgress || info.DB0Keys != 300000 {
		t.Fatalf("unexpected parsed info: %+v", info)
	}
	if info.CompressionRatio != 4.12 || info.NetMemorySavedBytes != 400000000 {
		t.Fatalf("unexpected compression fields: %+v", info)
	}

	h := newLatencyHist()
	for i := 1; i <= 100; i++ {
		recordMicros(h, time.Duration(i)*100*time.Microsecond)
	}
	sum := summarizeHist(h)
	if sum.Count != 100 || sum.P50Ms < 4.5 || sum.P50Ms > 5.5 || sum.P99Ms < 9.5 {
		t.Fatalf("unexpected latency summary: %+v", sum)
	}
}

func TestRenderMarkdownBands(t *testing.T) {
	raw := &RawReport{
		Meta: EnvMeta{
			Date:             "2026-12-02",
			Region:           "us-east-1",
			Dist:             "zipf",
			Users:            100_000,
			Repetitions:      3,
			LoadGenInstance:  "c7g.2xlarge",
			CacheInstance:    "c7g.xlarge",
			PostgresInstance: "m7g.xlarge",
			RSSMethod:        "/proc/<pid>/status VmRSS",
		},
		Pricing: DefaultUSPricing(),
		E1: []E1Run{
			{Rep: 1, Mode: "redis", ReadMode: "mget", Workers: 100, ReqPerSec: 40000, OpsPerSec: 40000, Latency: LatencySummary{P50Ms: 1.0, P95Ms: 2.0, P99Ms: 3.0}, PeakRSSBytes: 600 * 1024 * 1024},
			{Rep: 2, Mode: "redis", ReadMode: "mget", Workers: 100, ReqPerSec: 42000, OpsPerSec: 42000, Latency: LatencySummary{P50Ms: 1.1, P95Ms: 2.1, P99Ms: 3.1}, PeakRSSBytes: 610 * 1024 * 1024},
			{Rep: 3, Mode: "redis", ReadMode: "mget", Workers: 100, ReqPerSec: 41000, OpsPerSec: 41000, Latency: LatencySummary{P50Ms: 1.05, P95Ms: 2.05, P99Ms: 3.05}, PeakRSSBytes: 605 * 1024 * 1024},
		},
		E7: []E7Run{
			{Rep: 1, Mode: "crabcache", PointConsistencyOK: true, UsersInvalidated: 100000, InvalidationMs: 0.25, InvalidationUs: 250, RemainingMenuKeys: 0, IntactPermKeys: 100000},
		},
	}

	tmp := t.TempDir()
	rawPath, mdPath, err := WriteArtifacts(tmp, raw)
	if err != nil {
		t.Fatalf("WriteArtifacts failed: %v", err)
	}
	if rawPath == "" || mdPath == "" {
		t.Fatalf("expected non-empty output paths")
	}
	md := RenderMarkdown(raw)
	if !strings.Contains(md, "41000 [40000–42000]") {
		t.Fatalf("expected median [min–max] band in markdown, got:\n%s", md)
	}
	if !strings.Contains(md, "E7 — Consistência & Invalidação em Massa") {
		t.Fatalf("expected E7 section in markdown")
	}
}
