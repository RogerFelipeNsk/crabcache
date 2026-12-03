package main

import (
	"fmt"
	"math"
	"sort"
	"strings"
	"sync"
)

const (
	// DefaultSeed ensures deterministic datasets and workloads across runs.
	DefaultSeed uint64 = 0x5EED_C0DE_2026_0800
	// DefaultUsers is 100,000 users (~570 MB raw JSON across 300,000 keys).
	DefaultUsers = 100_000
)

// Rng implements a fast deterministic xorshift64* generator.
type Rng struct {
	state uint64
}

// NewRng constructs a deterministic PRNG seeded with s.
func NewRng(s uint64) *Rng {
	return &Rng{state: s | 1}
}

func (r *Rng) NextUint64() uint64 {
	x := r.state
	x ^= x << 13
	x ^= x >> 7
	x ^= x << 17
	r.state = x
	return x
}

func (r *Rng) NextFloat64() float64 {
	return float64(r.NextUint64()>>11) / float64(uint64(1)<<53)
}

func (r *Rng) IntN(upper int) int {
	if upper <= 1 {
		return 0
	}
	return int(r.NextUint64() % uint64(upper))
}

// ZipfSampler samples [0, n) following a Zipf distribution (exponent s ~ 0.92 => 80/20 skew).
type ZipfSampler struct {
	cdf   []float64
	total float64
}

// NewZipfSampler builds a CDF for n items with Zipf exponent s.
func NewZipfSampler(n int, s float64) *ZipfSampler {
	if n < 1 {
		n = 1
	}
	cdf := make([]float64, n)
	var sum float64
	for i := range n {
		sum += 1.0 / math.Pow(float64(i+1), s)
		cdf[i] = sum
	}
	return &ZipfSampler{cdf: cdf, total: sum}
}

func (z *ZipfSampler) Sample(rng *Rng) int {
	u := rng.NextFloat64() * z.total
	idx := sort.SearchFloat64s(z.cdf, u)
	if idx >= len(z.cdf) {
		return len(z.cdf) - 1
	}
	return idx
}

// KeysForUser returns the three prefix-separated keys for a user ID.
func KeysForUser(id int) (perm, menu, profile string) {
	return fmt.Sprintf("user_perm:%d", id),
		fmt.Sprintf("user_menu:%d", id),
		fmt.Sprintf("user_profile:%d", id)
}

var (
	permPad    = sync.OnceValue(func() string { return strings.Repeat("svc.read,svc.write,audit.view,", 34) })
	menuPad    = sync.OnceValue(func() string { return strings.Repeat(`{"label":"Analytics","icon":"chart","href":"/app/analytics","badge":"new","children":[{"label":"Live","href":"/app/analytics/live"},{"label":"Exports","href":"/app/analytics/exports"}]},`, 13) })
	profilePad = sync.OnceValue(func() string { return strings.Repeat("verified_enterprise_workspace_region_us_east_1_", 18) })
)

// UserPermJSON builds a deterministic ~1.5 KB JSON payload for user_perm:{id}.
func UserPermJSON(id int) []byte {
	role := "member"
	switch id % 4 {
	case 0:
		role = "admin"
	case 1:
		role = "editor"
	case 2:
		role = "billing_owner"
	}
	tier := "pro"
	if id%3 == 0 {
		tier = "enterprise"
	}
	return fmt.Appendf(nil,
		`{"entity":"user_perm","user_id":%d,"tenant_id":"tenant_%04d","role":"%s","tier":"%s","mfa_enforced":true,"ip_allowlist":["10.0.%d.%d","10.1.%d.%d"],"scopes":["%sread","write","admin:users"],"feature_flags":{"crabpack":true,"swr":true,"tiered_storage":true,"audit_v2":%t},"updated_epoch":%d}`,
		id, id%500, role, tier, (id>>8)&255, (id&250)+1, (id>>4)&255, (id&250)+2,
		permPad(), id%2 == 0, 1764700000+id,
	)
}

// UserMenuJSON builds a deterministic ~3.0 KB JSON payload for user_menu:{id}.
func UserMenuJSON(id int) []byte {
	layout := "compact"
	if id%2 == 0 {
		layout = "expanded"
	}
	return fmt.Appendf(nil,
		`{"entity":"user_menu","user_id":%d,"locale":"pt-BR","layout":"%s","theme":"dark","pinned":["/dashboard","/orders","/billing","/users/%d"],"items":[%s{"label":"Settings","icon":"gear","href":"/settings/%d"}],"checksum":"menu_%012x"}`,
		id, layout, id, menuPad(), id, uint64(id)*0x9E3779B97F4A7C15,
	)
}

// UserProfileJSON builds a deterministic ~1.2 KB JSON payload for user_profile:{id}.
func UserProfileJSON(id int) []byte {
	country := "BR"
	if id%5 == 0 {
		country = "US"
	}
	return fmt.Appendf(nil,
		`{"entity":"user_profile","user_id":%d,"username":"user_%06d","email":"user_%06d@crabcache-bench.internal","full_name":"Benchmark User %06d","country":"%s","timezone":"America/Sao_Paulo","department":"platform-%02d","avatar_url":"https://cdn.crabcache.internal/avatars/%06d.webp","bio":"%s","verified":true,"created_at":%d}`,
		id, id, id, id, country, id%32, id, profilePad(), 1700000000+id,
	)
}

// PayloadForEntity returns the deterministic JSON payload for ("user_perm"|"user_menu"|"user_profile", id).
func PayloadForEntity(entity string, id int) []byte {
	switch entity {
	case "user_perm":
		return UserPermJSON(id)
	case "user_menu":
		return UserMenuJSON(id)
	case "user_profile":
		return UserProfileJSON(id)
	default:
		return nil
	}
}
