package main

import (
	"context"
	"fmt"
	"os"
	"sync"
	"sync/atomic"
	"time"

	"github.com/aws/aws-lambda-go/lambda"
	"github.com/redis/go-redis/v9"
)

type Request struct {
	Target string `json:"target"` // "crabcache" or "redis"
	UserID int    `json:"user_id"`
	Mode   string `json:"mode"` // "mget" | "seq" | "ping"
}

type Response struct {
	Target    string  `json:"target"`
	ColdStart bool    `json:"cold_start"`
	ConnectMs float64 `json:"connect_ms"`
	CacheMs   float64 `json:"cache_ms"`
	TotalMs   float64 `json:"total_ms"`
	Hits      int     `json:"hits"`
	Error     string  `json:"error,omitempty"`
}

var (
	warmedUp atomic.Bool
	mu       sync.Mutex
	clients  = make(map[string]*redis.Client)
)

func getClient(target string) (*redis.Client, bool, error) {
	addrEnv := "REDIS_ADDR"
	if target == "crabcache" {
		addrEnv = "CRABCACHE_ADDR"
	}
	addr := os.Getenv(addrEnv)
	if addr == "" {
		return nil, false, fmt.Errorf("missing env %s", addrEnv)
	}

	mu.Lock()
	defer mu.Unlock()
	if c, ok := clients[target]; ok {
		return c, false, nil
	}
	c := redis.NewClient(&redis.Options{
		Addr:            addr,
		Protocol:        2,
		DisableIdentity: true,
		PoolSize:        4,
		MinIdleConns:    1,
		DialTimeout:     2 * time.Second,
		ReadTimeout:     2 * time.Second,
		WriteTimeout:    2 * time.Second,
		MaxRetries:      0,
	})
	clients[target] = c
	return c, true, nil
}

func handle(ctx context.Context, req Request) (Response, error) {
	t0 := time.Now()
	cold := !warmedUp.Swap(true)
	target := req.Target
	if target == "" {
		target = "crabcache"
	}
	mode := req.Mode
	if mode == "" {
		mode = "mget"
	}

	c, created, err := getClient(target)
	if err != nil {
		return Response{Target: target, ColdStart: cold, Error: err.Error()}, nil
	}

	var connDur time.Duration
	if created {
		cStart := time.Now()
		if err := c.Ping(ctx).Err(); err != nil {
			return Response{
				Target:    target,
				ColdStart: cold,
				ConnectMs: float64(time.Since(cStart).Microseconds()) / 1000.0,
				TotalMs:   float64(time.Since(t0).Microseconds()) / 1000.0,
				Error:     err.Error(),
			}, nil
		}
		connDur = time.Since(cStart)
	}

	cacheStart := time.Now()
	var hits int
	k1 := fmt.Sprintf("user_perm:%d", req.UserID)
	k2 := fmt.Sprintf("user_menu:%d", req.UserID)
	k3 := fmt.Sprintf("user_profile:%d", req.UserID)

	switch mode {
	case "ping":
		if err := c.Ping(ctx).Err(); err != nil {
			return Response{Target: target, ColdStart: cold, Error: err.Error()}, nil
		}
	case "seq":
		for _, k := range [3]string{k1, k2, k3} {
			if _, err := c.Get(ctx, k).Bytes(); err == nil {
				hits++
			} else if err != redis.Nil {
				return Response{Target: target, ColdStart: cold, Error: err.Error()}, nil
			}
		}
	default:
		vals, err := c.MGet(ctx, k1, k2, k3).Result()
		if err != nil {
			return Response{Target: target, ColdStart: cold, Error: err.Error()}, nil
		}
		for _, v := range vals {
			if v != nil {
				hits++
			}
		}
	}

	cacheDur := time.Since(cacheStart)
	totalDur := time.Since(t0)

	return Response{
		Target:    target,
		ColdStart: cold,
		ConnectMs: float64(connDur.Microseconds()) / 1000.0,
		CacheMs:   float64(cacheDur.Microseconds()) / 1000.0,
		TotalMs:   float64(totalDur.Microseconds()) / 1000.0,
		Hits:      hits,
	}, nil
}

func main() {
	lambda.Start(handle)
}
