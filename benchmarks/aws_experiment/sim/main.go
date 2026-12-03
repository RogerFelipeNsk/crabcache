package main

import (
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"log"
	"os"
	"strconv"
	"strings"
	"time"

	awsconfig "github.com/aws/aws-sdk-go-v2/config"
	"github.com/aws/aws-sdk-go-v2/service/lambda"
	"github.com/aws/aws-sdk-go-v2/service/ssm"
)

func parseIntList(s string) ([]int, error) {
	var out []int
	for part := range strings.SplitSeq(s, ",") {
		part = strings.TrimSpace(part)
		if part == "" {
			continue
		}
		n, err := strconv.Atoi(part)
		if err != nil {
			return nil, fmt.Errorf("invalid integer %q: %w", part, err)
		}
		out = append(out, n)
	}
	return out, nil
}

func parseScenarioSet(s string) map[string]bool {
	out := make(map[string]bool)
	for part := range strings.SplitSeq(strings.ToUpper(s), ",") {
		part = strings.TrimSpace(part)
		if part != "" {
			out[part] = true
		}
	}
	return out
}

func main() {
	if len(os.Args) < 2 {
		fmt.Fprintf(os.Stderr, "usage: sim <run|smoke|seed-pg|report> [flags]\n")
		os.Exit(2)
	}
	sub := os.Args[1]
	if sub == "report" {
		runReportCmd(os.Args[2:])
		return
	}

	fs := flag.NewFlagSet(sub, flag.ExitOnError)
	crabAddr := fs.String("crabcache", "127.0.0.1:6379", "CrabCache host:port")
	redisAddr := fs.String("redis", "127.0.0.1:6380", "Redis host:port")
	pgDSN := fs.String("pg-dsn", "", "PostgreSQL DSN")
	crabID := fs.String("crabcache-instance-id", "", "EC2 instance ID for CrabCache (for SSM mode switching)")
	redisID := fs.String("redis-instance-id", "", "EC2 instance ID for Redis (for SSM mode switching)")
	lambdaName := fs.String("lambda-name", "", "Optional AWS Lambda function name for E8")
	region := fs.String("region", "us-east-1", "AWS region")
	users := fs.Int("users", DefaultUsers, "Number of synthetic users (3 keys each)")
	reps := fs.Int("reps", 3, "Repetitions per scenario")
	dist := fs.String("dist", "zipf", "Access distribution: zipf or uniform")
	scenariosStr := fs.String("scenarios", "E1,E2,E3,E4,E5,E6,E7,E8", "Comma-separated scenarios to run")
	e1WorkersStr := fs.String("e1-workers", "100,250,500,1000", "E1 worker counts")
	e1Dur := fs.Duration("e1-duration", 15*time.Second, "E1 duration per pass")
	e1Warm := fs.Duration("e1-warmup", 3*time.Second, "E1 warmup duration")
	e2WorkersStr := fs.String("e2-workers", "100,500,1000", "E2 worker counts")
	e2Waves := fs.Int("e2-waves", 5, "E2 waves per worker count")
	e3WorkersStr := fs.String("e3-workers", "250,500", "E3 worker counts")
	e3Dur := fs.Duration("e3-duration", 25*time.Second, "E3 duration per pass")
	e4WorkersStr := fs.String("e4-workers", "500,1000", "E4 worker counts")
	e4Dur := fs.Duration("e4-duration", 12*time.Second, "E4 duration per pass")
	e8ConcStr := fs.String("e8-concurrencies", "50,100", "E8 concurrent Lambda invocations")
	outDir := fs.String("out", "./results", "Output directory for raw.json and REPORT.md")
	pgMaxConns := fs.Int("pg-max-conns", 100, "PostgreSQL pool max connections")
	forceSeed := fs.Bool("force-seed", false, "Force re-seeding PostgreSQL")
	_ = fs.Parse(os.Args[2:])

	if sub == "smoke" {
		*users = 1000
		*reps = 1
		*e1WorkersStr = "10,50"
		*e1Dur = 3 * time.Second
		*e1Warm = 1 * time.Second
		*e2WorkersStr = "10,50"
		*e2Waves = 2
		*e3WorkersStr = "20"
		*e3Dur = 6 * time.Second
		*e4WorkersStr = "25"
		*e4Dur = 5 * time.Second
		*e8ConcStr = "10"
	}

	e1W, err := parseIntList(*e1WorkersStr)
	must(err)
	e2W, err := parseIntList(*e2WorkersStr)
	must(err)
	e3W, err := parseIntList(*e3WorkersStr)
	must(err)
	e4W, err := parseIntList(*e4WorkersStr)
	must(err)
	e8C, err := parseIntList(*e8ConcStr)
	must(err)

	cfg := SimConfig{
		CrabCacheAddr:       *crabAddr,
		RedisAddr:           *redisAddr,
		PGDSN:               *pgDSN,
		CrabCacheInstanceID: *crabID,
		RedisInstanceID:     *redisID,
		LambdaFunctionName:  *lambdaName,
		Users:               *users,
		Reps:                *reps,
		Dist:                *dist,
		E1Workers:           e1W,
		E1Duration:          *e1Dur,
		E1Warmup:            *e1Warm,
		E2Workers:           e2W,
		E2Waves:             *e2Waves,
		E3Workers:           e3W,
		E3Duration:          *e3Dur,
		E4Workers:           e4W,
		E4Duration:          *e4Dur,
		E6TrafficWorkers:    64,
		E8Concurrencies:     e8C,
		OutputDir:           *outDir,
		PGMaxConns:          int32(*pgMaxConns),
		Scenarios:           parseScenarioSet(*scenariosStr),
	}

	ctx := context.Background()
	if cfg.PGDSN == "" {
		log.Fatal("--pg-dsn is required")
	}
	pg, err := NewPGStore(ctx, cfg.PGDSN, cfg.PGMaxConns)
	must(err)
	defer pg.Close()

	seeded, err := pg.SeedUsers(ctx, cfg.Users, *forceSeed)
	must(err)
	log.Printf("PostgreSQL ready: users=%d (reseeded=%t)", cfg.Users, seeded)
	if sub == "seed-pg" {
		return
	}

	var tc *TargetController
	var lambdaClient *lambda.Client
	if cfg.CrabCacheInstanceID != "" || cfg.RedisInstanceID != "" || cfg.LambdaFunctionName != "" {
		awsCfg, err := awsconfig.LoadDefaultConfig(ctx, awsconfig.WithRegion(*region))
		must(err)
		if cfg.CrabCacheInstanceID != "" || cfg.RedisInstanceID != "" {
			tc = NewTargetController(ssm.NewFromConfig(awsCfg), cfg.CrabCacheInstanceID, cfg.RedisInstanceID)
		}
		if cfg.LambdaFunctionName != "" {
			lambdaClient = lambda.NewFromConfig(awsCfg)
		}
	}

	zipf := NewZipfSampler(cfg.Users, 0.92)
	wallStart := time.Now()
	var executed []string
	raw := &RawReport{
		Meta: EnvMeta{
			Date:             defaultDate(),
			Region:           *region,
			Dist:             cfg.Dist,
			Users:            cfg.Users,
			Repetitions:      cfg.Reps,
			LoadGenInstance:  "c7g.2xlarge",
			CacheInstance:    "c7g.xlarge",
			PostgresInstance: "m7g.xlarge",
			RSSMethod:        "/proc/<pid>/status VmRSS (parent + children)",
		},
		Pricing: DefaultUSPricing(),
	}

	saveCheckpoint := func() {
		raw.Meta.ScenariosExecuted = executed
		raw.Meta.TotalWallClockSecs = time.Since(wallStart).Seconds()
		_, _, _ = WriteArtifacts(cfg.OutputDir, raw)
	}

	if cfg.Scenarios["E1"] {
		executed = append(executed, "E1")
		for rep := 1; rep <= cfg.Reps; rep++ {
			order := []string{"redis", "crabcache_plain", "crabcache_pack"}
			if rep%2 == 0 {
				order = []string{"crabcache_pack", "crabcache_plain", "redis"}
			}
			for _, mode := range order {
				log.Printf("[E1] rep=%d mode=%s", rep, mode)
				runs, err := runE1Block(ctx, cfg, tc, rep, mode, zipf)
				must(err)
				raw.E1 = append(raw.E1, runs...)
			}
		}
		saveCheckpoint()
	}

	if cfg.Scenarios["E2"] {
		executed = append(executed, "E2")
		for rep := 1; rep <= cfg.Reps; rep++ {
			order := []string{"redis", "crabcache_plain"}
			if rep%2 == 0 {
				order = []string{"crabcache_plain", "redis"}
			}
			for _, mode := range order {
				log.Printf("[E2] rep=%d mode=%s", rep, mode)
				runs, err := runE2(ctx, cfg, tc, rep, mode)
				must(err)
				raw.E2 = append(raw.E2, runs...)
			}
		}
		saveCheckpoint()
	}

	if cfg.Scenarios["E3"] {
		executed = append(executed, "E3")
		for rep := 1; rep <= cfg.Reps; rep++ {
			order := []string{"redis", "crabcache_plain"}
			if rep%2 == 0 {
				order = []string{"crabcache_plain", "redis"}
			}
			for _, mode := range order {
				log.Printf("[E3] rep=%d mode=%s", rep, mode)
				runs, err := runE3(ctx, cfg, tc, pg, rep, mode, zipf)
				must(err)
				raw.E3 = append(raw.E3, runs...)
			}
		}
		saveCheckpoint()
	}

	if cfg.Scenarios["E4"] {
		executed = append(executed, "E4")
		for rep := 1; rep <= cfg.Reps; rep++ {
			order := []string{"redis", "crabcache_swr"}
			if rep%2 == 0 {
				order = []string{"crabcache_swr", "redis"}
			}
			for _, mode := range order {
				log.Printf("[E4] rep=%d mode=%s", rep, mode)
				runs, err := runE4(ctx, cfg, tc, pg, rep, mode)
				must(err)
				raw.E4 = append(raw.E4, runs...)
			}
		}
		saveCheckpoint()
	}

	if cfg.Scenarios["E5"] {
		executed = append(executed, "E5")
		for rep := 1; rep <= cfg.Reps; rep++ {
			order := []string{"redis", "crabcache_plain", "crabcache_pack"}
			if rep%2 == 0 {
				order = []string{"crabcache_pack", "crabcache_plain", "redis"}
			}
			for _, mode := range order {
				log.Printf("[E5] rep=%d mode=%s", rep, mode)
				run, err := runE5(ctx, cfg, tc, rep, mode)
				must(err)
				raw.E5 = append(raw.E5, run)
			}
		}
		saveCheckpoint()
	}

	if cfg.Scenarios["E6"] {
		executed = append(executed, "E6")
		for rep := 1; rep <= cfg.Reps; rep++ {
			order := []string{"redis_persist", "crabcache_persist"}
			if rep%2 == 0 {
				order = []string{"crabcache_persist", "redis_persist"}
			}
			for _, mode := range order {
				log.Printf("[E6] rep=%d mode=%s", rep, mode)
				run, err := runE6(ctx, cfg, tc, rep, mode)
				must(err)
				raw.E6 = append(raw.E6, run)
			}
		}
		saveCheckpoint()
	}

	if cfg.Scenarios["E7"] {
		executed = append(executed, "E7")
		for rep := 1; rep <= cfg.Reps; rep++ {
			order := []string{"redis", "crabcache"}
			if rep%2 == 0 {
				order = []string{"crabcache", "redis"}
			}
			for _, mode := range order {
				log.Printf("[E7] rep=%d mode=%s", rep, mode)
				run, err := runE7(ctx, cfg, tc, pg, rep, mode)
				must(err)
				raw.E7 = append(raw.E7, run)
			}
		}
		saveCheckpoint()
	}

	if cfg.Scenarios["E8"] && lambdaClient != nil {
		executed = append(executed, "E8")
		log.Printf("[E8] lambda=%s", cfg.LambdaFunctionName)
		runs, err := runE8(ctx, cfg, lambdaClient)
		must(err)
		raw.E8 = append(raw.E8, runs...)
		saveCheckpoint()
	}

	raw.Meta.ScenariosExecuted = executed
	raw.Meta.TotalWallClockSecs = time.Since(wallStart).Seconds()

	rawPath, mdPath, err := WriteArtifacts(cfg.OutputDir, raw)
	must(err)
	log.Printf("Done! Wrote %s and %s", rawPath, mdPath)
}

func runReportCmd(args []string) {
	fs := flag.NewFlagSet("report", flag.ExitOnError)
	in := fs.String("in", "./results/raw.json", "Path to raw.json")
	out := fs.String("out", "./results", "Output directory")
	_ = fs.Parse(args)

	b, err := os.ReadFile(*in)
	must(err)
	var raw RawReport
	must(json.Unmarshal(b, &raw))
	rawPath, mdPath, err := WriteArtifacts(*out, &raw)
	must(err)
	fmt.Printf("Generated %s and %s\n", rawPath, mdPath)
}

func must(err error) {
	if err != nil {
		log.Fatal(err)
	}
}
