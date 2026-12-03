package main

import (
	"context"
	"fmt"
	"sync/atomic"
	"time"

	"github.com/HdrHistogram/hdrhistogram-go"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"
)

// PGStore wraps a real PostgreSQL 16 connection pool and collects query/stat metrics.
type PGStore struct {
	pool       *pgxpool.Pool
	queryCount atomic.Int64
	errorCount atomic.Int64
}

// PGStatDelta captures PostgreSQL server-side activity over a scenario window.
type PGStatDelta struct {
	AppQueries       int64          `json:"app_queries"`
	AppErrors        int64          `json:"app_errors"`
	QueryLatency     LatencySummary `json:"query_latency"`
	DBXactCommits    int64          `json:"db_xact_commits"`
	DBTupFetched     int64          `json:"db_tup_fetched"`
	PeakActiveConns  int            `json:"peak_active_conns"`
	AvgActiveConns   float64        `json:"avg_active_conns"`
	PeakWaitingLocks int            `json:"peak_waiting_locks"`
	QPS              float64        `json:"qps"`
}

// NewPGStore connects to PostgreSQL 16 with a bounded pool (default MaxConns = 100).
func NewPGStore(ctx context.Context, dsn string, maxConns int32) (*PGStore, error) {
	cfg, err := pgxpool.ParseConfig(dsn)
	if err != nil {
		return nil, fmt.Errorf("parse pg dsn: %w", err)
	}
	if maxConns <= 0 {
		maxConns = 100
	}
	cfg.MaxConns = maxConns
	cfg.MinConns = min(int32(10), maxConns)
	cfg.MaxConnLifetime = 30 * time.Minute

	pool, err := pgxpool.NewWithConfig(ctx, cfg)
	if err != nil {
		return nil, fmt.Errorf("pgxpool new: %w", err)
	}
	if err := pool.Ping(ctx); err != nil {
		pool.Close()
		return nil, fmt.Errorf("pg ping: %w", err)
	}
	return &PGStore{pool: pool}, nil
}

func (p *PGStore) Close() {
	if p != nil && p.pool != nil {
		p.pool.Close()
	}
}

func (p *PGStore) EnsureSchema(ctx context.Context) error {
	_, err := p.pool.Exec(ctx, `
		CREATE TABLE IF NOT EXISTS user_cache_entries (
			cache_key  TEXT PRIMARY KEY,
			user_id    INT NOT NULL,
			entity     TEXT NOT NULL,
			payload    TEXT NOT NULL,
			updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
		);
		CREATE INDEX IF NOT EXISTS idx_user_cache_entries_user_id ON user_cache_entries (user_id);
	`)
	return err
}

// SeedUsers populates numUsers * 3 deterministic rows using PostgreSQL COPY.
func (p *PGStore) SeedUsers(ctx context.Context, numUsers int, force bool) (bool, error) {
	if err := p.EnsureSchema(ctx); err != nil {
		return false, err
	}
	expected := int64(numUsers) * 3
	var current int64
	if err := p.pool.QueryRow(ctx, `SELECT COUNT(*) FROM user_cache_entries`).Scan(&current); err != nil {
		return false, err
	}
	if !force && current == expected {
		return false, nil
	}

	if _, err := p.pool.Exec(ctx, `TRUNCATE TABLE user_cache_entries`); err != nil {
		return false, fmt.Errorf("truncate: %w", err)
	}

	const batchUsers = 5000
	entities := [3]string{"user_perm", "user_menu", "user_profile"}
	for start := 0; start < numUsers; start += batchUsers {
		end := min(start+batchUsers, numUsers)
		rows := make([][]any, 0, (end-start)*3)
		for uid := start; uid < end; uid++ {
			for _, ent := range entities {
				key := fmt.Sprintf("%s:%d", ent, uid)
				payload := string(PayloadForEntity(ent, uid))
				rows = append(rows, []any{key, uid, ent, payload})
			}
		}
		_, err := p.pool.CopyFrom(
			ctx,
			pgx.Identifier{"user_cache_entries"},
			[]string{"cache_key", "user_id", "entity", "payload"},
			pgx.CopyFromRows(rows),
		)
		if err != nil {
			return false, fmt.Errorf("copy users [%d..%d): %w", start, end, err)
		}
	}
	_, _ = p.pool.Exec(ctx, `ANALYZE user_cache_entries`)
	return true, nil
}

func (p *PGStore) ResetCounters() {
	p.queryCount.Store(0)
	p.errorCount.Store(0)
}

// QueryUserEntries fetches all 3 keys for userID from PostgreSQL and optionally records latency.
func (p *PGStore) QueryUserEntries(ctx context.Context, userID int, hist *hdrhistogram.Histogram) (map[string][]byte, error) {
	t0 := time.Now()
	rows, err := p.pool.Query(ctx,
		`SELECT cache_key, payload FROM user_cache_entries WHERE user_id = $1`, userID)
	if hist != nil {
		recordMicros(hist, time.Since(t0))
	}
	p.queryCount.Add(1)
	if err != nil {
		p.errorCount.Add(1)
		return nil, err
	}
	defer rows.Close()

	res := make(map[string][]byte, 3)
	for rows.Next() {
		var k, v string
		if err := rows.Scan(&k, &v); err != nil {
			p.errorCount.Add(1)
			return nil, err
		}
		res[k] = []byte(v)
	}
	if err := rows.Err(); err != nil {
		p.errorCount.Add(1)
		return nil, err
	}
	return res, nil
}

// QueryKey fetches a single cache_key payload from PostgreSQL.
func (p *PGStore) QueryKey(ctx context.Context, key string, hist *hdrhistogram.Histogram) ([]byte, error) {
	t0 := time.Now()
	var payload string
	err := p.pool.QueryRow(ctx,
		`SELECT payload FROM user_cache_entries WHERE cache_key = $1`, key).Scan(&payload)
	if hist != nil {
		recordMicros(hist, time.Since(t0))
	}
	p.queryCount.Add(1)
	if err != nil {
		p.errorCount.Add(1)
		return nil, err
	}
	return []byte(payload), nil
}

// UpdateKey updates a single cache_key payload in PostgreSQL (for E7 consistency check).
func (p *PGStore) UpdateKey(ctx context.Context, key string, payload []byte) error {
	p.queryCount.Add(1)
	_, err := p.pool.Exec(ctx,
		`UPDATE user_cache_entries SET payload = $2, updated_at = NOW() WHERE cache_key = $1`,
		key, string(payload))
	if err != nil {
		p.errorCount.Add(1)
	}
	return err
}

type pgCounters struct {
	xactCommit int64
	tupFetched int64
}

func (p *PGStore) readDBStats(ctx context.Context) (pgCounters, int, int) {
	var c pgCounters
	_ = p.pool.QueryRow(ctx,
		`SELECT COALESCE(xact_commit,0), COALESCE(tup_fetched,0) FROM pg_stat_database WHERE datname = current_database()`,
	).Scan(&c.xactCommit, &c.tupFetched)

	var active int
	_ = p.pool.QueryRow(ctx,
		`SELECT COUNT(*) FROM pg_stat_activity WHERE datname = current_database() AND state = 'active'`,
	).Scan(&active)

	var waitingLocks int
	_ = p.pool.QueryRow(ctx,
		`SELECT COUNT(*) FROM pg_locks WHERE NOT granted`,
	).Scan(&waitingLocks)

	return c, active, waitingLocks
}

// PGSampler tracks active connections, locks, and pg_stat_database counters during a run.
type PGSampler struct {
	pg       *PGStore
	start    pgCounters
	startAt  time.Time
	cancel   context.CancelFunc
	peakAct  int
	sumAct   int64
	samples  int64
	peakLock int
	end      pgCounters
	done     chan struct{}
}

func StartPGSampler(ctx context.Context, pg *PGStore) *PGSampler {
	sCtx, cancel := context.WithCancel(ctx)
	startC, act, locks := pg.readDBStats(ctx)
	ps := &PGSampler{
		pg:       pg,
		start:    startC,
		startAt:  time.Now(),
		cancel:   cancel,
		peakAct:  act,
		sumAct:   int64(act),
		samples:  1,
		peakLock: locks,
		done:     make(chan struct{}),
	}
	go func() {
		defer close(ps.done)
		ticker := time.NewTicker(250 * time.Millisecond)
		defer ticker.Stop()
		for {
			select {
			case <-sCtx.Done():
				endC, a, l := pg.readDBStats(context.Background())
				ps.end = endC
				ps.peakAct = max(ps.peakAct, a)
				ps.peakLock = max(ps.peakLock, l)
				return
			case <-ticker.C:
				_, a, l := pg.readDBStats(sCtx)
				ps.peakAct = max(ps.peakAct, a)
				ps.sumAct += int64(a)
				ps.samples++
				ps.peakLock = max(ps.peakLock, l)
			}
		}
	}()
	return ps
}

func (ps *PGSampler) Stop(elapsed time.Duration, queryHist *hdrhistogram.Histogram) PGStatDelta {
	ps.cancel()
	<-ps.done
	q := ps.pg.queryCount.Load()
	secs := max(elapsed.Seconds(), 0.001)
	avgAct := 0.0
	if ps.samples > 0 {
		avgAct = float64(ps.sumAct) / float64(ps.samples)
	}
	return PGStatDelta{
		AppQueries:       q,
		AppErrors:        ps.pg.errorCount.Load(),
		QueryLatency:     summarizeHist(queryHist),
		DBXactCommits:    max(ps.end.xactCommit-ps.start.xactCommit, 0),
		DBTupFetched:     max(ps.end.tupFetched-ps.start.tupFetched, 0),
		PeakActiveConns:  ps.peakAct,
		AvgActiveConns:   avgAct,
		PeakWaitingLocks: ps.peakLock,
		QPS:              float64(q) / secs,
	}
}
