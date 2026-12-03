package main

import (
	"encoding/json"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"
)

// PricingRates holds configurable us-east-1 reference on-demand rates (USD).
type PricingRates struct {
	Region             string  `json:"region"`
	LoadGenHourlyUSD   float64 `json:"loadgen_hourly_usd"`
	CacheNodeHourlyUSD float64 `json:"cache_node_hourly_usd"`
	HalfCacheHourlyUSD float64 `json:"half_cache_hourly_usd"`
	PostgresHourlyUSD  float64 `json:"postgres_hourly_usd"`
	EBSGBMonthUSD      float64 `json:"ebs_gb_month_usd"`
	PublicIPv4Hourly   float64 `json:"public_ipv4_hourly_usd"`
}

func DefaultUSPricing() PricingRates {
	return PricingRates{
		Region:             "us-east-1",
		LoadGenHourlyUSD:   0.2896, // c7g.2xlarge
		CacheNodeHourlyUSD: 0.1448, // c7g.xlarge
		HalfCacheHourlyUSD: 0.0725, // c7g.large (4 GiB)
		PostgresHourlyUSD:  0.1632, // m7g.xlarge
		EBSGBMonthUSD:      0.08,   // gp3
		PublicIPv4Hourly:   0.005,  // per public IPv4
	}
}

type EnvMeta struct {
	Date               string   `json:"date"`
	Region             string   `json:"region"`
	Dist               string   `json:"dist"`
	Users              int      `json:"users"`
	Repetitions        int      `json:"repetitions"`
	LoadGenInstance    string   `json:"loadgen_instance"`
	CacheInstance      string   `json:"cache_instance"`
	PostgresInstance   string   `json:"postgres_instance"`
	RSSMethod          string   `json:"rss_method"`
	ScenariosExecuted  []string `json:"scenarios_executed"`
	TotalWallClockSecs float64  `json:"total_wall_clock_secs"`
}

type RawReport struct {
	Meta    EnvMeta      `json:"meta"`
	Pricing PricingRates `json:"pricing"`
	E1      []E1Run      `json:"e1,omitempty"`
	E2      []E2Run      `json:"e2,omitempty"`
	E3      []E3Run      `json:"e3,omitempty"`
	E4      []E4Run      `json:"e4,omitempty"`
	E5      []E5Run      `json:"e5,omitempty"`
	E6      []E6Run      `json:"e6,omitempty"`
	E7      []E7Run      `json:"e7,omitempty"`
	E8      []E8Run      `json:"e8,omitempty"`
}

type StatBand struct {
	Median float64
	Min    float64
	Max    float64
}

func computeBand(vals []float64) StatBand {
	if len(vals) == 0 {
		return StatBand{}
	}
	sorted := slices.Clone(vals)
	slices.Sort(sorted)
	n := len(sorted)
	var med float64
	if n%2 == 1 {
		med = sorted[n/2]
	} else {
		med = (sorted[n/2-1] + sorted[n/2]) / 2.0
	}
	return StatBand{Median: med, Min: sorted[0], Max: sorted[n-1]}
}

func fmtBand(b StatBand, decimals int) string {
	format := fmt.Sprintf("%%.%df [%%.%df–%%.%df]", decimals, decimals, decimals)
	return fmt.Sprintf(format, b.Median, b.Min, b.Max)
}

func bytesToMiB(b uint64) float64 {
	return float64(b) / (1024.0 * 1024.0)
}

func signedBytesToMiB(b int64) float64 {
	return float64(b) / (1024.0 * 1024.0)
}

func costPer1MOpsUSD(hourlyUSD, opsPerSec float64) float64 {
	if opsPerSec <= 0 {
		return math.NaN()
	}
	return (hourlyUSD / 3600.0) / opsPerSec * 1_000_000.0
}

func WriteArtifacts(outDir string, raw *RawReport) (rawPath, mdPath string, err error) {
	if err := os.MkdirAll(outDir, 0o755); err != nil {
		return "", "", err
	}
	rawPath = filepath.Join(outDir, "raw.json")
	mdPath = filepath.Join(outDir, "REPORT.md")

	b, err := json.MarshalIndent(raw, "", "  ")
	if err != nil {
		return "", "", err
	}
	if err := os.WriteFile(rawPath, b, 0o644); err != nil {
		return "", "", err
	}
	md := RenderMarkdown(raw)
	if err := os.WriteFile(mdPath, []byte(md), 0o644); err != nil {
		return "", "", err
	}
	return rawPath, mdPath, nil
}

func RenderMarkdown(raw *RawReport) string {
	var sb strings.Builder
	m := raw.Meta

	sb.WriteString("# Experimento AWS: CrabCache v0.8.0 vs Redis 8 (ARM64 Graviton3)\n\n")
	fmt.Fprintf(&sb, "> Gerado automaticamente a partir de `raw.json` (zero transcrição manual). Valores exibem **mediana [mín–máx]** de **%d repetições** em ordem alternada.\n\n", m.Repetitions)

	sb.WriteString("## Metadados do Ambiente\n\n")
	sb.WriteString("| Parâmetro | Valor |\n|---|---|\n")
	fmt.Fprintf(&sb, "| Data | `%s` |\n", m.Date)
	fmt.Fprintf(&sb, "| Região AWS | `%s` (Single-AZ) |\n", m.Region)
	fmt.Fprintf(&sb, "| Instâncias | LoadGen `%s` · Caches `%s` · PostgreSQL `%s` |\n", m.LoadGenInstance, m.CacheInstance, m.PostgresInstance)
	fmt.Fprintf(&sb, "| Dataset & Distribuição | `%d` usuários (`%d` chaves) · `%s` |\n", m.Users, m.Users*3, m.Dist)
	fmt.Fprintf(&sb, "| Método de RSS do SO | `%s` |\n", m.RSSMethod)
	fmt.Fprintf(&sb, "| Duração total | `%.1f s` |\n\n", m.TotalWallClockSecs)

	if len(raw.E1) > 0 {
		renderE1(&sb, raw)
	}
	if len(raw.E2) > 0 {
		renderE2(&sb, raw)
	}
	if len(raw.E3) > 0 {
		renderE3(&sb, raw)
	}
	if len(raw.E4) > 0 {
		renderE4(&sb, raw)
	}
	if len(raw.E5) > 0 {
		renderE5(&sb, raw)
	}
	if len(raw.E6) > 0 {
		renderE6(&sb, raw)
	}
	if len(raw.E7) > 0 {
		renderE7(&sb, raw)
	}
	if len(raw.E8) > 0 {
		renderE8(&sb, raw)
	}

	sb.WriteString("## Limitações Declaradas\n\n")
	sb.WriteString("- O simulador em EC2 (`c7g.2xlarge`) mede concorrência determinística e reutilização de conexões na mesma VPC/AZ; o cenário opcional **E8** valida o comportamento em AWS Lambdas reais.\n")
	sb.WriteString("- Todos os números acima provêm diretamente de `raw.json`.\n")
	return sb.String()
}

func uniqueSorted[T ~int | ~string](in []T) []T {
	seen := make(map[T]struct{}, len(in))
	out := make([]T, 0, len(in))
	for _, v := range in {
		if _, ok := seen[v]; !ok {
			seen[v] = struct{}{}
			out = append(out, v)
		}
	}
	slices.Sort(out)
	return out
}

func renderE1(sb *strings.Builder, raw *RawReport) {
	sb.WriteString("## E1 — Cache Quente (Conexões Persistentes)\n\n")
	sb.WriteString("| Modo | Leitura | Workers | req/s | ops/s | P50 (ms) | P95 (ms) | P99 (ms) | CPU (%) | Peak RSS (MiB) | Custo / 1M ops (USD) |\n")
	sb.WriteString("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n")

	readModes := []string{"seq", "mget"}
	modes := []string{"redis", "crabcache_plain", "crabcache_pack"}
	var workerLevels []int
	for _, r := range raw.E1 {
		workerLevels = append(workerLevels, r.Workers)
	}
	workerLevels = uniqueSorted(workerLevels)

	for _, rm := range readModes {
		for _, w := range workerLevels {
			for _, mode := range modes {
				var subset []E1Run
				for _, r := range raw.E1 {
					if r.ReadMode == rm && r.Workers == w && r.Mode == mode {
						subset = append(subset, r)
					}
				}
				if len(subset) == 0 {
					continue
				}
				rps := make([]float64, len(subset))
				ops := make([]float64, len(subset))
				p50 := make([]float64, len(subset))
				p95 := make([]float64, len(subset))
				p99 := make([]float64, len(subset))
				cpu := make([]float64, len(subset))
				rss := make([]float64, len(subset))
				costs := make([]float64, len(subset))
				for i, s := range subset {
					rps[i] = s.ReqPerSec
					ops[i] = s.OpsPerSec
					p50[i] = s.Latency.P50Ms
					p95[i] = s.Latency.P95Ms
					p99[i] = s.Latency.P99Ms
					cpu[i] = s.AvgCPUPct
					rss[i] = bytesToMiB(s.PeakRSSBytes)
					costs[i] = costPer1MOpsUSD(raw.Pricing.CacheNodeHourlyUSD, s.OpsPerSec)
				}
				fmt.Fprintf(sb, "| `%s` | `%s` | %d | %s | %s | %s | %s | %s | %s | %s | %s |\n",
					mode, rm, w,
					fmtBand(computeBand(rps), 0),
					fmtBand(computeBand(ops), 0),
					fmtBand(computeBand(p50), 3),
					fmtBand(computeBand(p95), 3),
					fmtBand(computeBand(p99), 3),
					fmtBand(computeBand(cpu), 1),
					fmtBand(computeBand(rss), 1),
					fmtBand(computeBand(costs), 5),
				)
			}
		}
	}
	sb.WriteByte('\n')
}

func renderE2(sb *strings.Builder, raw *RawReport) {
	sb.WriteString("## E2 — Connection Storm (Abertura Simultânea de Conexões)\n\n")
	sb.WriteString("| Modo | Workers | Tentativas | Falhas | Connect P99 (ms) | Invocação P99 (ms) | Max Open FDs | Peak RSS (MiB) |\n")
	sb.WriteString("|---|---:|---:|---:|---:|---:|---:|---:|\n")

	var workerLevels []int
	for _, r := range raw.E2 {
		workerLevels = append(workerLevels, r.Workers)
	}
	for _, w := range uniqueSorted(workerLevels) {
		for _, mode := range []string{"redis", "crabcache_plain"} {
			var subset []E2Run
			for _, r := range raw.E2 {
				if r.Workers == w && r.Mode == mode {
					subset = append(subset, r)
				}
			}
			if len(subset) == 0 {
				continue
			}
			fails := make([]float64, len(subset))
			cp99 := make([]float64, len(subset))
			ip99 := make([]float64, len(subset))
			fds := make([]float64, len(subset))
			rss := make([]float64, len(subset))
			for i, s := range subset {
				fails[i] = float64(s.FailedConns)
				cp99[i] = s.ConnectLatency.P99Ms
				ip99[i] = s.InvocationLatency.P99Ms
				fds[i] = float64(s.MaxOpenFDs)
				rss[i] = bytesToMiB(s.PeakRSSBytes)
			}
			fmt.Fprintf(sb, "| `%s` | %d | %d | %s | %s | %s | %s | %s |\n",
				mode, w, subset[0].TotalAttempts,
				fmtBand(computeBand(fails), 0),
				fmtBand(computeBand(cp99), 3),
				fmtBand(computeBand(ip99), 3),
				fmtBand(computeBand(fds), 0),
				fmtBand(computeBand(rss), 1),
			)
		}
	}
	sb.WriteByte('\n')
}

func renderE3(sb *strings.Builder, raw *RawReport) {
	sb.WriteString("## E3 — Cache Frio (Cold Start Global com PostgreSQL Real)\n\n")
	sb.WriteString("| Modo | Workers | req/s | App P99 (ms) | Hit Rate Final (%) | Tempo até 80% Hit (s) | Queries PG | PG QPS | PG Conns Pico | PG CPU Pico (%) |\n")
	sb.WriteString("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n")

	var workerLevels []int
	for _, r := range raw.E3 {
		workerLevels = append(workerLevels, r.Workers)
	}
	for _, w := range uniqueSorted(workerLevels) {
		for _, mode := range []string{"redis", "crabcache_plain"} {
			var subset []E3Run
			for _, r := range raw.E3 {
				if r.Workers == w && r.Mode == mode {
					subset = append(subset, r)
				}
			}
			if len(subset) == 0 {
				continue
			}
			rps := make([]float64, len(subset))
			p99 := make([]float64, len(subset))
			hr := make([]float64, len(subset))
			t80 := make([]float64, len(subset))
			pgq := make([]float64, len(subset))
			pgqps := make([]float64, len(subset))
			pgconns := make([]float64, len(subset))
			pgcpu := make([]float64, len(subset))
			for i, s := range subset {
				rps[i] = s.ReqPerSec
				p99[i] = s.AppLatency.P99Ms
				hr[i] = s.FinalHitRatePct
				t80[i] = s.TimeTo80PctSec
				pgq[i] = float64(s.PG.AppQueries)
				pgqps[i] = s.PG.QPS
				pgconns[i] = float64(s.PG.PeakActiveConns)
				pgcpu[i] = s.PGPeakCPUPct
			}
			fmt.Fprintf(sb, "| `%s` | %d | %s | %s | %s | %s | %s | %s | %s | %s |\n",
				mode, w,
				fmtBand(computeBand(rps), 0),
				fmtBand(computeBand(p99), 3),
				fmtBand(computeBand(hr), 1),
				fmtBand(computeBand(t80), 1),
				fmtBand(computeBand(pgq), 0),
				fmtBand(computeBand(pgqps), 1),
				fmtBand(computeBand(pgconns), 0),
				fmtBand(computeBand(pgcpu), 1),
			)
		}
	}
	sb.WriteByte('\n')
}

func renderE4(sb *strings.Builder, raw *RawReport) {
	sb.WriteString("## E4 — Pico das 8h + Anti-Stampede (`SW.GET`/`SW.SET` vs TTL Padrão)\n\n")
	sb.WriteString("| Modo | Workers | req/s | App P99 (ms) | Queries PG | PG Conns Pico | Refresh Leases | Stale Servidos | Misses |\n")
	sb.WriteString("|---|---:|---:|---:|---:|---:|---:|---:|---:|\n")

	var workerLevels []int
	for _, r := range raw.E4 {
		workerLevels = append(workerLevels, r.Workers)
	}
	for _, w := range uniqueSorted(workerLevels) {
		for _, mode := range []string{"redis", "crabcache_swr"} {
			var subset []E4Run
			for _, r := range raw.E4 {
				if r.Workers == w && r.Mode == mode {
					subset = append(subset, r)
				}
			}
			if len(subset) == 0 {
				continue
			}
			rps := make([]float64, len(subset))
			p99 := make([]float64, len(subset))
			pgq := make([]float64, len(subset))
			pgc := make([]float64, len(subset))
			ref := make([]float64, len(subset))
			stl := make([]float64, len(subset))
			mis := make([]float64, len(subset))
			for i, s := range subset {
				rps[i] = s.ReqPerSec
				p99[i] = s.AppLatency.P99Ms
				pgq[i] = float64(s.PG.AppQueries)
				pgc[i] = float64(s.PG.PeakActiveConns)
				ref[i] = float64(s.RefreshCount)
				stl[i] = float64(s.StaleServed)
				mis[i] = float64(s.Misses)
			}
			fmt.Fprintf(sb, "| `%s` | %d | %s | %s | %s | %s | %s | %s | %s |\n",
				mode, w,
				fmtBand(computeBand(rps), 0),
				fmtBand(computeBand(p99), 3),
				fmtBand(computeBand(pgq), 0),
				fmtBand(computeBand(pgc), 0),
				fmtBand(computeBand(ref), 0),
				fmtBand(computeBand(stl), 0),
				fmtBand(computeBand(mis), 0),
			)
		}
	}
	sb.WriteByte('\n')
}

func renderE5(sb *strings.Builder, raw *RawReport) {
	sb.WriteString("## E5 — Eficiência de Memória no Linux (Payload Bruto JSON)\n\n")
	sb.WriteString("| Modo | Payload Bruto (MiB) | Post-Load RSS (MiB) | Post-Pack RSS (MiB) | `used_memory` (MiB) | Ratio CrabPack | Economia Líquida (MiB) | Cabe em 4 GiB (`c7g.large`) | Custo Mensal/GB Útil (USD) |\n")
	sb.WriteString("|---|---:|---:|---:|---:|---:|---:|---|---:|\n")

	for _, mode := range []string{"redis", "crabcache_plain", "crabcache_pack"} {
		var subset []E5Run
		for _, r := range raw.E5 {
			if r.Mode == mode {
				subset = append(subset, r)
			}
		}
		if len(subset) == 0 {
			continue
		}
		rawMiB := make([]float64, len(subset))
		loadRSS := make([]float64, len(subset))
		packRSS := make([]float64, len(subset))
		usedMem := make([]float64, len(subset))
		ratio := make([]float64, len(subset))
		saved := make([]float64, len(subset))
		costPerGB := make([]float64, len(subset))
		fits4G := true
		for i, s := range subset {
			rawMiB[i] = signedBytesToMiB(s.RawPayloadBytes)
			loadRSS[i] = bytesToMiB(s.PostLoadRSSBytes)
			packRSS[i] = bytesToMiB(s.PostPackRSSBytes)
			usedMem[i] = bytesToMiB(s.UsedMemoryBytes)
			ratio[i] = s.CompressionRatio
			saved[i] = signedBytesToMiB(s.NetMemorySavedBytes)
			if !s.FitsInHalfInstance4GB {
				fits4G = false
			}
			nodeMonthly := raw.Pricing.CacheNodeHourlyUSD * 730.0
			if s.Mode == "crabcache_pack" && s.FitsInHalfInstance4GB {
				nodeMonthly = raw.Pricing.HalfCacheHourlyUSD * 730.0
			}
			usefulGB := max(float64(s.RawPayloadBytes)/(1024.0*1024.0*1024.0), 0.001)
			costPerGB[i] = nodeMonthly / usefulGB
		}
		fitsLabel := "Não"
		if fits4G {
			fitsLabel = "Sim"
		}
		fmt.Fprintf(sb, "| `%s` | %s | %s | %s | %s | %s | %s | %s | %s |\n",
			mode,
			fmtBand(computeBand(rawMiB), 1),
			fmtBand(computeBand(loadRSS), 1),
			fmtBand(computeBand(packRSS), 1),
			fmtBand(computeBand(usedMem), 1),
			fmtBand(computeBand(ratio), 2),
			fmtBand(computeBand(saved), 1),
			fitsLabel,
			fmtBand(computeBand(costPerGB), 2),
		)
	}
	sb.WriteByte('\n')
}

func renderE6(sb *strings.Builder, raw *RawReport) {
	sb.WriteString("## E6 — Persistência sob Carga (`BGSAVE` + Restart + Integridade)\n\n")
	sb.WriteString("| Modo | P99 Antes (ms) | P99 Durante (ms) | Pre-BGSAVE RSS (MiB) | Peak RSS (MiB) | Overhead RSS (MiB) | Snapshot (MiB) | WAL/AOF (MiB) | Recovery (ms) | Integridade |\n")
	sb.WriteString("|---|---:|---:|---:|---:|---:|---:|---:|---:|---|\n")

	for _, mode := range []string{"redis_persist", "crabcache_persist"} {
		var subset []E6Run
		for _, r := range raw.E6 {
			if r.Mode == mode {
				subset = append(subset, r)
			}
		}
		if len(subset) == 0 {
			continue
		}
		b99 := make([]float64, len(subset))
		d99 := make([]float64, len(subset))
		pre := make([]float64, len(subset))
		pk := make([]float64, len(subset))
		ov := make([]float64, len(subset))
		sn := make([]float64, len(subset))
		wl := make([]float64, len(subset))
		rc := make([]float64, len(subset))
		okAll := true
		for i, s := range subset {
			b99[i] = s.BeforeLatency.P99Ms
			d99[i] = s.DuringLatency.P99Ms
			pre[i] = bytesToMiB(s.PreBgsaveRSSBytes)
			pk[i] = bytesToMiB(s.PeakBgsaveRSSBytes)
			ov[i] = bytesToMiB(s.RSSOverheadBytes)
			sn[i] = signedBytesToMiB(s.SnapshotFileBytes)
			wl[i] = signedBytesToMiB(s.WalAofFileBytes)
			rc[i] = s.RecoveryMs
			if !s.IntegrityOK {
				okAll = false
			}
		}
		intLabel := "FALHA"
		if okAll {
			intLabel = "100% OK"
		}
		fmt.Fprintf(sb, "| `%s` | %s | %s | %s | %s | %s | %s | %s | %s | %s |\n",
			mode,
			fmtBand(computeBand(b99), 3),
			fmtBand(computeBand(d99), 3),
			fmtBand(computeBand(pre), 1),
			fmtBand(computeBand(pk), 1),
			fmtBand(computeBand(ov), 1),
			fmtBand(computeBand(sn), 2),
			fmtBand(computeBand(wl), 2),
			fmtBand(computeBand(rc), 1),
			intLabel,
		)
	}
	sb.WriteByte('\n')
}

func renderE7(sb *strings.Builder, raw *RawReport) {
	sb.WriteString("## E7 — Consistência & Invalidação em Massa (`user_menu:*` sob Leitura Ativa)\n\n")
	sb.WriteString("| Modo | Consistência Pontual | Invalidação (ms) | Invalidação (µs) | `user_perm:*` P50 (ms) | `user_perm:*` P99 (ms) | `user_menu:*` Restantes | `user_perm:*` Intactas |\n")
	sb.WriteString("|---|---|---:|---:|---:|---:|---:|---:|\n")

	for _, mode := range []string{"redis", "crabcache"} {
		var subset []E7Run
		for _, r := range raw.E7 {
			if r.Mode == mode {
				subset = append(subset, r)
			}
		}
		if len(subset) == 0 {
			continue
		}
		ims := make([]float64, len(subset))
		ius := make([]float64, len(subset))
		p50 := make([]float64, len(subset))
		p99 := make([]float64, len(subset))
		rem := make([]float64, len(subset))
		intact := make([]float64, len(subset))
		ptOK := true
		for i, s := range subset {
			ims[i] = s.InvalidationMs
			ius[i] = s.InvalidationUs
			p50[i] = s.PermP50DuringMs
			p99[i] = s.PermP99DuringMs
			rem[i] = float64(s.RemainingMenuKeys)
			intact[i] = float64(s.IntactPermKeys)
			if !s.PointConsistencyOK {
				ptOK = false
			}
		}
		ptLabel := "FALHA"
		if ptOK {
			ptLabel = "100% OK"
		}
		fmt.Fprintf(sb, "| `%s` | %s | %s | %s | %s | %s | %s | %s |\n",
			mode, ptLabel,
			fmtBand(computeBand(ims), 3),
			fmtBand(computeBand(ius), 0),
			fmtBand(computeBand(p50), 3),
			fmtBand(computeBand(p99), 3),
			fmtBand(computeBand(rem), 0),
			fmtBand(computeBand(intact), 0),
		)
	}
	sb.WriteByte('\n')
}

func renderE8(sb *strings.Builder, raw *RawReport) {
	sb.WriteString("## E8 — Validação Real em AWS Lambda (`provided.al2023`, ARM64)\n\n")
	sb.WriteString("| Alvo | Concorrência | Invocações | Cold Starts | Erros | Client P50 (ms) | Client P99 (ms) | Lambda P50 (ms) | Lambda P99 (ms) |\n")
	sb.WriteString("|---|---:|---:|---:|---:|---:|---:|---:|---:|\n")
	for _, r := range raw.E8 {
		fmt.Fprintf(sb, "| `%s` | %d | %d | %d | %d | %.3f | %.3f | %.3f | %.3f |\n",
			r.Target, r.Concurrency, r.Invocations, r.ColdStarts, r.Errors,
			r.ClientLatency.P50Ms, r.ClientLatency.P99Ms,
			r.LambdaLatency.P50Ms, r.LambdaLatency.P99Ms,
		)
	}
	sb.WriteByte('\n')
}

func defaultDate() string {
	return time.Now().UTC().Format("2006-01-02")
}
