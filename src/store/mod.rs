//! The keyspace: a fixed set of mutex-protected shards selected by key hash, with global memory
//! accounting for `maxmemory`.

pub mod chunked;
pub mod compress;
pub mod entry;
pub mod object;
pub mod prefix;
pub mod shard;
pub mod spill;
pub mod stream;

pub use compress::Codec;
pub use entry::Entry;
pub use object::ObjKind;
pub use object::Object;
pub use prefix::{MAX_PREFIXES, OTHER_BUCKET, PrefixRegistry, PrefixSnapshot};
pub use shard::{
    Held, ObjAccess, PackCandidate, PackStats, Shard, ShardStats, SnapEntry, SnapKind, SwrMeta,
    SwrState,
};
pub use spill::{SpillLoc, SpillSnapshot, SpillStore};
pub use stream::{StreamGroupSnap, StreamId, StreamObj, StreamSnap};

use ahash::RandomState;
use parking_lot::{Mutex, MutexGuard};
use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU8, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed},
};
use std::sync::{Arc, Weak};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{Notify, mpsc};

/// Time snapshot taken once per batch of commands.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    /// Unix time in milliseconds (expiry deadlines).
    pub ms: u64,
    /// Seconds since server start (LRU/LFU clocks).
    pub secs: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Policy {
    NoEviction = 0,
    AllKeysLru = 1,
    AllKeysLfu = 2,
    AllKeysRandom = 3,
}

impl Policy {
    pub fn parse(s: &[u8]) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_slice() {
            b"noeviction" => Self::NoEviction,
            b"allkeys-lru" => Self::AllKeysLru,
            b"allkeys-lfu" => Self::AllKeysLfu,
            b"allkeys-random" => Self::AllKeysRandom,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::NoEviction => "noeviction",
            Self::AllKeysLru => "allkeys-lru",
            Self::AllKeysLfu => "allkeys-lfu",
            Self::AllKeysRandom => "allkeys-random",
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::AllKeysLru,
            2 => Self::AllKeysLfu,
            3 => Self::AllKeysRandom,
            _ => Self::NoEviction,
        }
    }
}

/// Write rejected because `maxmemory`, `maxmemory-rss`, or a prefix quota is reached under `noeviction`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutOfMemory {
    MaxMemory,
    MaxMemoryRss,
    PrefixLimit(String),
}

impl OutOfMemory {
    pub fn message(&self) -> Cow<'static, str> {
        match self {
            Self::MaxMemory => {
                Cow::Borrowed("OOM command not allowed when used memory > 'maxmemory'.")
            }
            Self::MaxMemoryRss => {
                Cow::Borrowed("OOM command not allowed when used memory > 'maxmemory-rss'.")
            }
            Self::PrefixLimit(prefix) => {
                Cow::Owned(format!("OOM prefix '{prefix}' memory limit exceeded"))
            }
        }
    }
}

/// Keeps each shard's mutex on its own cache line (128 bytes covers Apple silicon and x86 prefetch pairs).
#[repr(align(128))]
struct Padded<T>(T);

type WaitQueue = VecDeque<(u64, Weak<Notify>)>;
type WaitBucket = Mutex<HashMap<Vec<u8>, WaitQueue, RandomState>>;

/// Per-key FIFO waiter registry for `BLPOP` / `BRPOP`, sharded into buckets to limit contention.
pub struct ListWaiters {
    buckets: Box<[WaitBucket]>,
    hasher: RandomState,
    next_id: AtomicU64,
}

impl ListWaiters {
    fn new(hasher: RandomState) -> Self {
        let buckets = (0..64)
            .map(|_| Mutex::new(HashMap::with_hasher(hasher.clone())))
            .collect();
        Self {
            buckets,
            hasher,
            next_id: AtomicU64::new(1),
        }
    }

    fn bucket(&self, key: &[u8]) -> &WaitBucket {
        let h = self.hasher.hash_one(key);
        &self.buckets[(h as usize) & (self.buckets.len() - 1)]
    }

    pub fn alloc(&self) -> (u64, Arc<Notify>) {
        (self.next_id.fetch_add(1, Relaxed), Arc::new(Notify::new()))
    }

    pub fn register(&self, key: &[u8], waiter_id: u64, notify: &Arc<Notify>) {
        let mut map = self.bucket(key).lock();
        let queue = map.entry(key.to_vec()).or_default();
        if !queue.iter().any(|(id, _)| *id == waiter_id) {
            queue.push_back((waiter_id, Arc::downgrade(notify)));
        }
    }

    /// Removes `waiter_id` from `key`'s queue. Returns true if it was still queued.
    pub fn unregister(&self, key: &[u8], waiter_id: u64) -> bool {
        let mut map = self.bucket(key).lock();
        let Some(queue) = map.get_mut(key) else {
            return false;
        };
        let before = queue.len();
        queue.retain(|(id, weak)| *id != waiter_id && weak.strong_count() > 0);
        let found = queue.len() < before;
        if queue.is_empty() {
            map.remove(key);
        }
        found
    }

    /// Wakes up to `count` live waiters queued on `key` in FIFO order.
    pub fn notify(&self, key: &[u8], count: usize) {
        if count == 0 {
            return;
        }
        let mut to_wake = Vec::new();
        {
            let mut map = self.bucket(key).lock();
            if let Some(queue) = map.get_mut(key) {
                while to_wake.len() < count {
                    let Some((_, weak)) = queue.pop_front() else {
                        break;
                    };
                    if let Some(notify) = weak.upgrade() {
                        to_wake.push(notify);
                    }
                }
                if queue.is_empty() {
                    map.remove(key);
                }
            }
        }
        for notify in to_wake {
            notify.notify_one();
        }
    }

    /// Wakes all live waiters queued on `key`.
    pub fn notify_all(&self, key: &[u8]) {
        let mut to_wake = Vec::new();
        {
            let mut map = self.bucket(key).lock();
            if let Some(mut queue) = map.remove(key) {
                while let Some((_, weak)) = queue.pop_front() {
                    if let Some(notify) = weak.upgrade() {
                        to_wake.push(notify);
                    }
                }
            }
        }
        for notify in to_wake {
            notify.notify_one();
        }
    }
}

/// Something the `crab-lazyfree` worker frees off the command path. The payloads are only ever dropped.
#[allow(dead_code)]
enum Garbage {
    Object(Object),
    Entry(Entry),
    Shard(shard::ShardGarbage),
}

struct LazyFree {
    tx: Option<mpsc::UnboundedSender<Garbage>>,
    handle: Option<std::thread::JoinHandle<()>>,
    enqueued: AtomicU64,
    freed: Arc<AtomicU64>,
}

impl LazyFree {
    fn new() -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<Garbage>();
        let freed = Arc::new(AtomicU64::new(0));
        let freed_worker = Arc::clone(&freed);
        let handle = std::thread::Builder::new()
            .name("crab-lazyfree".into())
            .spawn(move || {
                while let Some(garbage) = rx.blocking_recv() {
                    drop(garbage);
                    freed_worker.fetch_add(1, Relaxed);
                }
            })
            .expect("spawn crab-lazyfree thread");
        Self {
            tx: Some(tx),
            handle: Some(handle),
            enqueued: AtomicU64::new(0),
            freed,
        }
    }

    fn enqueue(&self, obj: Garbage) {
        if let Some(tx) = &self.tx {
            self.enqueued.fetch_add(1, Relaxed);
            if let Err(err) = tx.send(obj) {
                self.enqueued.fetch_sub(1, Relaxed);
                drop(err.0);
            }
        }
    }

    fn counts(&self) -> (u64, u64) {
        (self.enqueued.load(Relaxed), self.freed.load(Relaxed))
    }
}

impl Drop for LazyFree {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub struct Db {
    shards: Box<[Padded<Mutex<Shard>>]>,
    hasher: RandomState,
    mask: u64,
    used: AtomicI64,
    maxmemory: AtomicU64,
    maxmemory_rss: AtomicU64,
    cached_rss: AtomicU64,
    policy: AtomicU8,
    samples: AtomicUsize,
    start: Instant,
    /// Wakes the background evictor when a writer could not free enough memory in its own shard.
    pub evict_notify: Notify,
    /// Waiters blocked on `BLPOP` / `BRPOP`.
    pub list_waiters: ListWaiters,
    /// Waiters blocked on `XREAD` / `XREADGROUP`.
    pub stream_waiters: ListWaiters,
    /// CrabPack value compression (disabled until configured).
    pub codec: Codec,
    /// Global prefix generations, quotas, and per-prefix stats.
    pub prefixes: Arc<PrefixRegistry>,
    /// Optional Tiered Storage spill store (RAM -> Disk/NVMe). `None` when disabled.
    pub spill: Option<Arc<SpillStore>>,
    /// Packed `(epoch: u32, watched_sessions: u32)` for zero-overhead `WATCH` version tracking.
    pub watch_state: Arc<AtomicU64>,
    snap_active: AtomicBool,
    lazy_free: LazyFree,
    sample_rng: AtomicU64,
}

/// Position of the background compressor in the keyspace.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackCursor {
    shard: usize,
    pos: usize,
}

pub struct PackBudget {
    pub bytes: usize,
    pub max_value_bytes: usize,
    pub until: Instant,
}

#[derive(Default)]
pub struct PackWork {
    pub input_bytes: usize,
    pub scanned: usize,
    pub packed: usize,
}

/// Single-pass metrics snapshot gathered with one lock acquisition per shard.
#[derive(Debug, Clone, Default)]
pub struct MetricsSnapshot {
    pub keys: usize,
    pub ttl: usize,
    pub stats: ShardStats,
    pub pack: PackStats,
    pub pack_metadata_bytes: usize,
    pub prefixes: Vec<PrefixSnapshot>,
}

impl Db {
    /// `shards` is rounded up to a power of two.
    pub fn new(shards: usize, maxmemory: u64, policy: Policy, samples: usize) -> Self {
        Self::with_spill(shards, maxmemory, policy, samples, None)
    }

    pub fn with_spill(
        shards: usize,
        maxmemory: u64,
        policy: Policy,
        samples: usize,
        spill: Option<Arc<SpillStore>>,
    ) -> Self {
        let n = shards.clamp(1, 1 << 16).next_power_of_two();
        let hasher = RandomState::new();
        let codec = Codec::new(false, 60, 64);
        let registry = codec.registry();
        let prefixes = Arc::new(PrefixRegistry::new());
        let watch_state = Arc::new(AtomicU64::new(0));
        let shards = (0..n)
            .map(|i| {
                let mut shard = Shard::with_tiered(
                    hasher.clone(),
                    0x9E37_79B9_7F4A_7C15 ^ (i as u64 + 1),
                    registry.clone(),
                    Arc::clone(&prefixes),
                    spill.clone(),
                );
                shard.set_watch_state(Arc::clone(&watch_state));
                Padded(Mutex::new(shard))
            })
            .collect();
        let list_waiters = ListWaiters::new(hasher.clone());
        let stream_waiters = ListWaiters::new(hasher.clone());
        Self {
            shards,
            hasher,
            mask: (n - 1) as u64,
            used: AtomicI64::new(0),
            maxmemory: AtomicU64::new(maxmemory),
            maxmemory_rss: AtomicU64::new(0),
            cached_rss: AtomicU64::new(0),
            policy: AtomicU8::new(policy as u8),
            samples: AtomicUsize::new(samples),
            start: Instant::now(),
            evict_notify: Notify::new(),
            list_waiters,
            stream_waiters,
            codec,
            prefixes,
            spill,
            watch_state,
            snap_active: AtomicBool::new(false),
            lazy_free: LazyFree::new(),
            sample_rng: AtomicU64::new(0x2545_F491_4F6C_DD1D),
        }
    }

    /// Offloads `obj` destruction to the background `crab-lazyfree` worker thread.
    pub fn lazy_free(&self, obj: Object) {
        self.lazy_free.enqueue(Garbage::Object(obj));
    }

    /// Same for a large string entry: freeing a multi-megabyte value is not instant.
    pub fn lazy_free_entry(&self, entry: Entry) {
        self.lazy_free.enqueue(Garbage::Entry(entry));
    }

    /// Returns `(enqueued, freed)` counts for background lazy-free operations.
    pub fn lazy_free_counts(&self) -> (u64, u64) {
        self.lazy_free.counts()
    }

    pub fn watch_inc(&self) {
        self.watch_state.fetch_add(1, AcqRel);
    }

    pub fn watch_dec(atom: &AtomicU64) {
        let mut cur = atom.load(Acquire);
        loop {
            let epoch = (cur >> 32) as u32;
            let count = (cur & 0xFFFF_FFFF) as u32;
            debug_assert!(count > 0);
            let next = if count == 1 {
                u64::from(epoch.wrapping_add(1)) << 32
            } else {
                (u64::from(epoch) << 32) | u64::from(count - 1)
            };
            match atom.compare_exchange_weak(cur, next, AcqRel, Acquire) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    pub fn clock(&self) -> Clock {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Clock {
            ms,
            secs: self.start.elapsed().as_secs() as u32,
        }
    }

    pub fn maintenance_clock_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    pub fn uptime_secs(&self) -> u64 {
        self.start.elapsed().as_secs()
    }

    pub fn hash(&self, key: &[u8]) -> u64 {
        self.hasher.hash_one(key)
    }

    /// Shard owning a hash. Uses bits 40.. so it stays independent of the bits hashbrown uses for its
    /// bucket index (low bits) and control tags (top 7 bits).
    pub fn shard_index(&self, hash: u64) -> usize {
        ((hash >> 40) & self.mask) as usize
    }

    pub fn shard_count(&self) -> usize {
        self.shards.len()
    }

    pub fn lock(&self, shard: usize) -> ShardGuard<'_> {
        let mut guard = self.shards[shard].0.lock();
        let base = guard.used();
        if self.codec.enabled() && !guard.tracks_access() {
            guard.enable_access_tracking(self.start.elapsed().as_secs() as u32);
        }
        if self.prefixes.any_invalidated() && !guard.tracks_gens() {
            guard.enable_gen_tracking();
        }
        ShardGuard {
            db: self,
            shard: guard,
            base,
        }
    }

    /// Locks the shard owning `key` and returns it with the key hash.
    pub fn lock_key(&self, key: &[u8]) -> (ShardGuard<'_>, u64) {
        let h = self.hash(key);
        (self.lock(self.shard_index(h)), h)
    }

    /// Locks several shards in ascending order (deadlock-free). `shards` must be sorted and unique.
    pub fn lock_many(&self, shards: &[usize]) -> Vec<ShardGuard<'_>> {
        debug_assert!(shards.windows(2).all(|w| w[0] < w[1]));
        shards.iter().map(|&i| self.lock(i)).collect()
    }

    pub fn used_memory(&self) -> u64 {
        self.used.load(Relaxed).max(0) as u64
    }

    pub fn maxmemory(&self) -> u64 {
        self.maxmemory.load(Relaxed)
    }

    pub fn set_maxmemory(&self, v: u64) {
        self.maxmemory.store(v, Relaxed);
        self.evict_notify.notify_one();
    }

    pub fn maxmemory_rss(&self) -> u64 {
        self.maxmemory_rss.load(Relaxed)
    }

    pub fn cached_rss(&self) -> u64 {
        self.cached_rss.load(Relaxed)
    }

    pub fn refresh_rss(&self) -> u64 {
        let rss = crate::memory_os::resident_size();
        self.cached_rss.store(rss, Relaxed);
        rss
    }

    pub fn set_maxmemory_rss(&self, v: u64) {
        self.maxmemory_rss.store(v, Relaxed);
        if v > 0 {
            self.refresh_rss();
            self.evict_notify.notify_one();
        }
    }

    pub fn policy(&self) -> Policy {
        Policy::from_u8(self.policy.load(Relaxed))
    }

    pub fn set_policy(&self, p: Policy) {
        self.policy.store(p as u8, Relaxed);
    }

    pub fn samples(&self) -> usize {
        self.samples.load(Relaxed)
    }

    pub fn set_samples(&self, v: usize) {
        self.samples.store(v.clamp(1, 64), Relaxed);
    }

    /// Key count, keys with expiry, and summed stats across all shards.
    pub fn summary(&self) -> (usize, usize, ShardStats) {
        let check_stale = self.prefixes.any_invalidated();
        let (mut keys, mut ttl, mut stats) = (0, 0, ShardStats::default());
        for i in 0..self.shard_count() {
            let mut g = self.lock(i);
            keys += if check_stale { g.live_len() } else { g.len() };
            ttl += g.ttl_keys();
            stats += g.stats;
        }
        (keys, ttl, stats)
    }

    /// Compression counters summed across shards.
    pub fn pack_summary(&self) -> PackStats {
        let mut total = PackStats::default();
        for i in 0..self.shard_count() {
            total += self.lock(i).pack_stats();
        }
        total
    }

    /// Single-pass metrics snapshot across all shards (one lock acquisition per shard).
    pub fn metrics_snapshot(&self) -> MetricsSnapshot {
        let check_stale = self.prefixes.any_invalidated();
        let mut snap = MetricsSnapshot::default();
        let mut prefix_agg = self.init_prefix_agg();
        for i in 0..self.shard_count() {
            let mut g = self.lock(i);
            snap.keys += if check_stale { g.live_len() } else { g.len() };
            snap.ttl += g.ttl_keys();
            snap.stats += g.stats;
            snap.pack += g.pack_stats();
            snap.pack_metadata_bytes += g.pack_metadata_bytes();
            Self::accumulate_shard_prefixes(&mut prefix_agg, &g);
        }
        snap.prefixes = Self::finalize_prefix_agg(prefix_agg);
        snap
    }

    /// Samples up to `n` random values for dictionary training or drift detection. Returns the prefixes
    /// that now have enough samples; the caller trains them with `codec.train` on a blocking thread.
    pub fn pack_sample(&self, n: usize) -> Vec<compress::SampleBatch> {
        let mut ready = Vec::new();
        if !self.codec.enabled() {
            return ready;
        }
        let clock = self.clock();
        let secs = clock.secs;
        let min_size = self.codec.min_size();
        for _ in 0..n {
            let r = self.sample_rng.fetch_add(0x9E37_79B9_7F4A_7C15, Relaxed);
            let shard = (r.rotate_left(17) as usize) % self.shard_count();
            let sample = {
                let mut g = self.lock(shard);
                (0..4).find_map(|_| {
                    let i = g.random_index()?;
                    let e = g.entry(i);
                    let value = e.plain()?;
                    if value.len() < min_size
                        || e.is_expired(clock.ms)
                        || !self.codec.ttl_eligible(e, clock.ms)
                    {
                        return None;
                    }
                    let wants = self.codec.wants_samples(e.key(), secs);
                    Some((
                        compress::prefix_of(e.key()).to_vec(),
                        self.codec.sample_fingerprint(e.key()),
                        value[..value.len().min(compress::MAX_SAMPLE_SIZE)].to_vec(),
                        !wants,
                    ))
                })
            };
            let batch = sample.and_then(|(prefix, key_hash, value, needs_probe)| {
                if needs_probe && !self.codec.probe_drift_prefix(&prefix, &value) {
                    return None;
                }
                self.codec
                    .offer_sample_owned(&prefix, key_hash, value, secs)
            });
            ready.extend(batch);
            if !ready.is_empty() {
                break;
            }
        }
        ready
    }

    /// Byte-bounded snapshots and compression outside the lock. The deadline is cooperative:
    /// a single compression call may finish after it, but its input is bounded by max_value_bytes.
    pub fn pack_step(&self, cursor: &mut PackCursor, scan: usize, budget: &PackBudget) -> PackWork {
        self.pack_step_at(cursor, scan, budget, self.clock())
    }

    fn pack_step_at(
        &self,
        cursor: &mut PackCursor,
        scan: usize,
        budget: &PackBudget,
        clock: Clock,
    ) -> PackWork {
        let mut work = PackWork::default();
        if !self.codec.enabled() || !self.codec.can_pack() || Instant::now() >= budget.until {
            return work;
        }
        let min_idle = self.codec.min_idle_secs().min(u32::MAX as u64) as u32;
        let min_size = self.codec.min_size();
        let policy = self.policy();
        let policy_is_lfu = policy == Policy::AllKeysLfu;
        let maxmemory = self.maxmemory();
        let memory_pressure =
            maxmemory > 0 && self.used_memory().saturating_mul(10) >= maxmemory.saturating_mul(9);
        let shard = cursor.shard % self.shard_count();
        let mut candidates = Vec::new();
        {
            let g = self.lock(shard);
            let n_strings = g.entries().len();
            // Dense entries may have moved since the previous pass.
            cursor.pos = cursor.pos.min(n_strings);
            if g.pack_stats().keys as usize == n_strings && !g.has_retired_dicts(&self.codec) {
                cursor.shard = (shard + 1) % self.shard_count();
                cursor.pos = 0;
                return work;
            }
            let end = cursor.pos.saturating_add(scan).min(n_strings);
            while cursor.pos < end && Instant::now() < budget.until {
                let i = cursor.pos;
                let e = g.entry(i);
                let access_secs = g.last_access_secs(i);
                let idle_ok = clock.secs >= access_secs && clock.secs - access_secs >= min_idle;
                if let Some(value) = e.plain().filter(|v| v.len() >= min_size) {
                    if !self.codec.ttl_eligible(e, clock.ms) {
                        self.codec.stats.short_ttl_skips.fetch_add(1, Relaxed);
                        cursor.pos += 1;
                        work.scanned += 1;
                        continue;
                    }
                    if !e.is_expired(clock.ms)
                        && idle_ok
                        && self.codec.can_pack_entry(e.key(), value.len(), clock.secs)
                    {
                        let bytes = e.key().len().saturating_add(value.len());
                        if bytes > budget.max_value_bytes {
                            self.codec.stats.oversized_skips.fetch_add(1, Relaxed);
                        } else if bytes > budget.bytes.saturating_sub(work.input_bytes) {
                            break; // Resume this candidate with a fresh budget next tick.
                        } else {
                            candidates.push(PackCandidate {
                                index: i,
                                key: e.key().to_vec(),
                                value: value.to_vec(),
                                access_secs,
                                dict: 0,
                                lfu: g.current_lfu(i, policy, clock),
                                source_packed: None,
                            });
                            work.input_bytes += bytes;
                        }
                    }
                } else if let Some(p) = e
                    .packed()
                    .filter(|p| !p.is_lz4() && self.codec.is_dict_retired(p.dict))
                {
                    let should_unpack = self.codec.should_unpack_retired(p.dict);
                    if !e.is_expired(clock.ms)
                        && (idle_ok || should_unpack)
                        && self.codec.ttl_eligible(e, clock.ms)
                    {
                        let bytes = e.key().len().saturating_add(p.original_len as usize);
                        if bytes > budget.max_value_bytes {
                            self.codec.stats.oversized_skips.fetch_add(1, Relaxed);
                        } else if bytes > budget.bytes.saturating_sub(work.input_bytes) {
                            break;
                        } else {
                            candidates.push(PackCandidate {
                                index: i,
                                key: e.key().to_vec(),
                                value: e.stored().to_vec(),
                                access_secs,
                                dict: p.dict,
                                lfu: g.current_lfu(i, policy, clock),
                                source_packed: Some(p),
                            });
                            work.input_bytes += bytes;
                        }
                    }
                }
                cursor.pos += 1;
                work.scanned += 1;
                // Keep individual lock acquisitions small, even with many small values.
                if work.input_bytes >= 64 * 1024 {
                    break;
                }
            }
            if cursor.pos >= n_strings {
                cursor.shard = (shard + 1) % self.shard_count();
                cursor.pos = 0;
            }
        }
        for mut candidate in candidates {
            if Instant::now() >= budget.until {
                break;
            }
            if let Some(src_packed) = candidate.source_packed {
                let Ok(plain) =
                    self.codec
                        .with_packed_value(src_packed, &candidate.value, |bytes| bytes.to_vec())
                else {
                    continue;
                };
                if let Some((new_dict, compressed)) = self.codec.compress_adaptive(
                    &candidate.key,
                    &plain,
                    candidate.lfu,
                    policy_is_lfu,
                    memory_pressure,
                    clock.secs,
                    clock.ms,
                ) {
                    candidate.dict = new_dict;
                    let mut g = self.lock(shard);
                    let clock = self.clock();
                    if g.entries()
                        .get(candidate.index)
                        .is_some_and(|e| self.codec.ttl_eligible(e, clock.ms))
                        && g.pack_at(&candidate, &compressed, clock, min_idle)
                    {
                        work.packed += 1;
                        if new_dict == entry::LZ4_DICT_ID {
                            self.codec.stats.lz4_packed.fetch_add(1, Relaxed);
                        } else {
                            self.codec.stats.zstd_packed.fetch_add(1, Relaxed);
                        }
                    } else {
                        self.codec.stats.candidates_discarded.fetch_add(1, Relaxed);
                    }
                } else {
                    let mut g = self.lock(shard);
                    let clock = self.clock();
                    if !memory_pressure && self.codec.should_unpack_retired(src_packed.dict) {
                        let _ = g.unpack_retired_at(&candidate, &plain, clock);
                    } else {
                        // Keep the entry compressed on its retired dictionary while that dictionary
                        // remains net-profitable, and defer re-evaluation.
                        g.defer_pack_at(&candidate, clock.secs.saturating_add(2));
                    }
                }
                continue;
            }

            let Some((new_dict, compressed)) = self.codec.compress_adaptive(
                &candidate.key,
                &candidate.value,
                candidate.lfu,
                policy_is_lfu,
                memory_pressure,
                clock.secs,
                clock.ms,
            ) else {
                let mut g = self.lock(shard);
                let clock = self.clock();
                g.defer_pack_at(&candidate, clock.secs.saturating_add(1));
                continue;
            };
            candidate.dict = new_dict;
            let mut g = self.lock(shard);
            let clock = self.clock();
            if g.entries()
                .get(candidate.index)
                .is_some_and(|e| self.codec.ttl_eligible(e, clock.ms))
                && g.pack_at(&candidate, &compressed, clock, min_idle)
            {
                work.packed += 1;
                if new_dict == entry::LZ4_DICT_ID {
                    self.codec.stats.lz4_packed.fetch_add(1, Relaxed);
                } else {
                    self.codec.stats.zstd_packed.fetch_add(1, Relaxed);
                }
            } else {
                self.codec.stats.candidates_discarded.fetch_add(1, Relaxed);
            }
        }
        self.codec
            .stats
            .values_packed
            .fetch_add(work.packed as u64, Relaxed);
        self.codec
            .stats
            .pack_input_bytes
            .fetch_add(work.input_bytes as u64, Relaxed);
        work
    }

    pub fn access_clock_bytes(&self) -> usize {
        (0..self.shard_count())
            .map(|i| self.lock(i).access_clock_bytes())
            .sum()
    }

    pub fn pack_metadata_bytes(&self) -> usize {
        (0..self.shard_count())
            .map(|i| self.lock(i).pack_metadata_bytes())
            .sum()
    }

    /// Real net memory savings from CrabPack across the database, using an already-collected
    /// [`PackStats`] summary, after subtracting per-entry `PACKED_BYTES` headers, resident
    /// dictionary tables (active + retired), sampler buffers, and per-shard CrabPack metadata
    /// (`access_secs`, `hot_promoted`, `dict_usage`).
    pub fn net_compression_savings_from(&self, pack: &PackStats) -> i64 {
        self.net_compression_savings_with_meta(pack, self.pack_metadata_bytes())
    }

    /// Single-pass variant of [`Self::net_compression_savings_from`] using pre-collected
    /// per-shard metadata overhead.
    pub fn net_compression_savings_with_meta(
        &self,
        pack: &PackStats,
        shard_meta_overhead: usize,
    ) -> i64 {
        let gross_saved = pack.original_bytes as i64 - pack.stored_bytes as i64;
        let header_overhead = (pack.keys as i64) * (entry::PACKED_BYTES as i64);
        let dict_overhead: i64 = self
            .codec
            .dicts()
            .iter()
            .map(|d| d.prepared_bytes as i64)
            .sum();
        let sampler_overhead = self.codec.sampler_memory().1 as i64;
        gross_saved
            - header_overhead
            - dict_overhead
            - sampler_overhead
            - (shard_meta_overhead as i64)
    }

    /// Real net memory savings from CrabPack across the database, after subtracting per-entry
    /// `PACKED_BYTES` headers, resident dictionary tables (active + retired), sampler buffers,
    /// and per-shard CrabPack metadata (`access_secs`, `hot_promoted`, `dict_usage`).
    pub fn net_compression_savings_bytes(&self) -> i64 {
        let pack = self.pack_summary();
        self.net_compression_savings_from(&pack)
    }

    pub fn hot_resident_bytes(&self) -> usize {
        (0..self.shard_count())
            .map(|i| self.lock(i).hot_resident_bytes())
            .sum()
    }

    pub fn dbsize(&self) -> usize {
        if !self.prefixes.any_invalidated() {
            (0..self.shard_count()).map(|i| self.lock(i).len()).sum()
        } else {
            (0..self.shard_count())
                .map(|i| self.lock(i).live_len())
                .sum()
        }
    }

    pub fn spill_snapshot(&self) -> SpillSnapshot {
        self.spill
            .as_ref()
            .map(|s| s.snapshot())
            .unwrap_or_default()
    }

    pub fn flush(&self) {
        for i in 0..self.shard_count() {
            self.lock(i).clear();
        }
        self.prefixes.reset_live_counts();
        if let Some(spill) = &self.spill {
            spill.truncate_all();
        }
    }

    /// `FLUSHALL ASYNC` / `FLUSHDB ASYNC`: the keyspace is empty and every counter (`used_memory`, `DBSIZE`, prefix
    /// counts) is reset when this returns, but the entries and objects are freed by the `crab-lazyfree` thread, so a
    /// shard lock is held only for the swap and not for one `free` per key. With tiered storage the spill files are
    /// still removed here.
    pub fn flush_async(&self) {
        for i in 0..self.shard_count() {
            let garbage = self.lock(i).clear_deferred();
            self.lazy_free.enqueue(Garbage::Shard(garbage));
        }
        self.prefixes.reset_live_counts();
        if let Some(spill) = &self.spill {
            spill.truncate_all();
        }
    }

    /// Configures a prefix quota and synchronizes existing shard counters for that prefix.
    pub fn set_prefix_quota(
        &self,
        prefix: &[u8],
        limit: u64,
        policy: Option<Policy>,
    ) -> Result<(), &'static str> {
        let state = self.prefixes.set_quota(prefix, limit, policy)?;
        let mut total_keys = 0u64;
        let mut total_bytes = 0u64;
        for i in 0..self.shard_count() {
            let (k, b) = self.lock(i).sync_quota_prefix(prefix, Arc::clone(&state));
            total_keys += k;
            total_bytes += b;
        }
        state.keys.store(total_keys, Relaxed);
        state.used_memory_bytes.store(total_bytes, Relaxed);
        Ok(())
    }

    fn init_prefix_agg(&self) -> std::collections::HashMap<Box<[u8]>, PrefixSnapshot, RandomState> {
        let mut agg: std::collections::HashMap<Box<[u8]>, PrefixSnapshot, RandomState> =
            std::collections::HashMap::with_hasher(self.hasher.clone());
        for snap in self.prefixes.meta_snapshots() {
            agg.insert(snap.name.clone().into_boxed_slice(), snap);
        }
        agg
    }

    fn accumulate_shard_prefixes(
        agg: &mut std::collections::HashMap<Box<[u8]>, PrefixSnapshot, RandomState>,
        g: &Shard,
    ) {
        for (name, st) in g.prefix_stats() {
            let target_key: &[u8] = if agg.contains_key(name.as_ref()) || agg.len() < MAX_PREFIXES {
                name.as_ref()
            } else {
                OTHER_BUCKET
            };
            let entry = agg
                .entry(target_key.into())
                .or_insert_with(|| PrefixSnapshot {
                    name: target_key.to_vec(),
                    keys: 0,
                    used_memory_bytes: 0,
                    hits: 0,
                    misses: 0,
                    evicted: 0,
                    invalidations: 0,
                    generation: 0,
                    maxmemory: 0,
                    policy: Policy::AllKeysLru,
                });
            entry.hits += st.hits;
            entry.misses += st.misses;
            entry.evicted += st.evicted;
            if st.generation >= entry.generation {
                entry.keys += st.keys;
                entry.used_memory_bytes += st.used_memory_bytes;
            }
        }
    }

    fn finalize_prefix_agg(
        agg: std::collections::HashMap<Box<[u8]>, PrefixSnapshot, RandomState>,
    ) -> Vec<PrefixSnapshot> {
        let mut list: Vec<PrefixSnapshot> = agg.into_values().collect();
        list.sort_by(|a, b| {
            b.used_memory_bytes
                .cmp(&a.used_memory_bytes)
                .then_with(|| b.keys.cmp(&a.keys))
                .then_with(|| a.name.cmp(&b.name))
        });
        list
    }

    /// Aggregates per-prefix stats across all shards on demand (cold path for INFO / `/metrics`).
    pub fn prefix_snapshots(&self) -> Vec<PrefixSnapshot> {
        let mut agg = self.init_prefix_agg();
        for i in 0..self.shard_count() {
            let g = self.lock(i);
            Self::accumulate_shard_prefixes(&mut agg, &g);
        }
        Self::finalize_prefix_agg(agg)
    }

    /// Aggregates stats for a single `prefix` across shards.
    pub fn prefix_snapshot(&self, prefix: &[u8]) -> PrefixSnapshot {
        let mut snap = self
            .prefixes
            .get(prefix)
            .map(|s| s.meta_snapshot())
            .unwrap_or_else(|| PrefixSnapshot {
                name: prefix.to_vec(),
                keys: 0,
                used_memory_bytes: 0,
                hits: 0,
                misses: 0,
                evicted: 0,
                invalidations: 0,
                generation: 0,
                maxmemory: 0,
                policy: Policy::AllKeysLru,
            });
        for i in 0..self.shard_count() {
            let g = self.lock(i);
            if let Some(st) = g.prefix_stats().get(prefix) {
                snap.hits += st.hits;
                snap.misses += st.misses;
                snap.evicted += st.evicted;
                if st.generation >= snap.generation {
                    snap.keys += st.keys;
                    snap.used_memory_bytes += st.used_memory_bytes;
                }
            }
        }
        snap
    }

    /// Arms every shard. The caller keeps one sender; dropping it (and these clones) ends the snapshot.
    pub fn arm_snapshot(&self, tx: std::sync::mpsc::Sender<SnapEntry>) {
        for i in 0..self.shard_count() {
            self.lock(i).arm_snapshot(tx.clone());
        }
        self.snap_active
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub fn disarm_snapshot(&self) {
        self.snap_active
            .store(false, std::sync::atomic::Ordering::Release);
        let mut dropped = Vec::with_capacity(self.shard_count());
        for i in 0..self.shard_count() {
            if let Some(track) = self.lock(i).disarm_snapshot() {
                dropped.push(track);
            }
        }
        drop(dropped);
    }

    pub fn snapshot_active(&self) -> bool {
        self.snap_active.load(Acquire)
    }

    pub fn snap_export(&self, shard: usize, limit: usize, at_ms: u64) -> usize {
        self.lock(shard).snap_export(limit, at_ms)
    }

    pub fn reset_stats(&self) {
        for i in 0..self.shard_count() {
            self.lock(i).stats = ShardStats::default();
        }
    }

    /// One active-expiration and invalidated-prefix sweep pass over all shards.
    pub fn expire_cycle(&self, budget_per_shard: usize) -> bool {
        let now = self.clock().ms;
        let check_stale = self.prefixes.any_invalidated();
        let mut more = false;
        for i in 0..self.shard_count() {
            let mut g = self.lock(i);
            more |= g.active_expire(now, budget_per_shard) == budget_per_shard;
            if check_stale {
                more |= g.sweep_invalidated(budget_per_shard);
            }
            g.maintain();
        }
        if let Some(spill) = &self.spill
            && let Some(seg_id) = spill.next_fragmented_segment()
        {
            for i in 0..self.shard_count() {
                self.lock(i)
                    .compact_spilled_segment(seg_id, budget_per_shard);
            }
            let _ = spill.next_fragmented_segment();
        }
        more
    }

    /// Enforces per-prefix memory quota for `key` before acquiring the destination shard lock.
    /// Evictions never cross into other prefixes and never hold two shard locks at once.
    pub fn admit_prefix(
        &self,
        key: &[u8],
        incoming: usize,
        clock: Clock,
    ) -> Result<(), OutOfMemory> {
        if !self.prefixes.any_quota() {
            return Ok(());
        }
        let prefix = compress::prefix_of(key);
        let Some(state) = self.prefixes.get(prefix) else {
            return Ok(());
        };
        let max = state.maxmemory.load(Relaxed);
        if max == 0 {
            return Ok(());
        }
        if state
            .used_memory_bytes
            .load(Relaxed)
            .saturating_add(incoming as u64)
            <= max
        {
            return Ok(());
        }
        let policy = state.policy();
        if policy == Policy::NoEviction {
            return Err(OutOfMemory::PrefixLimit(
                String::from_utf8_lossy(prefix).into_owned(),
            ));
        }
        let start = self.shard_index(self.hash(key));
        let samples = self.samples();
        let shards = self.shard_count();
        let mut empty_streak = 0;
        let mut rounds = 0;
        while state
            .used_memory_bytes
            .load(Relaxed)
            .saturating_add(incoming as u64)
            > max
            && empty_streak < shards
            && rounds < shards * 64
        {
            let s = (start + rounds) % shards;
            rounds += 1;
            let mut g = self.lock(s);
            if g.evict_one_prefix(prefix, policy, samples, clock) {
                empty_streak = 0;
            } else {
                empty_streak += 1;
            }
        }
        Ok(())
    }

    /// Evicts across shards until under `maxmemory` and `maxmemory-rss` or `max_evictions` is reached.
    pub fn evict_cycle(&self, start_shard: &mut usize, max_evictions: usize) -> usize {
        let max = self.maxmemory();
        let max_rss = self.maxmemory_rss();
        let policy = self.policy();
        if (max == 0 && max_rss == 0) || policy == Policy::NoEviction {
            return 0;
        }
        let clock = self.clock();
        let samples = self.samples();
        let mut evicted = 0;
        let mut empty_streak = 0;
        while ((max != 0 && self.used_memory() > max)
            || (max_rss != 0 && self.cached_rss() > max_rss))
            && evicted < max_evictions
            && empty_streak < self.shard_count()
        {
            let i = *start_shard % self.shard_count();
            *start_shard = start_shard.wrapping_add(1);
            let mut g = self.lock(i);
            if g.evict_one(policy, samples, clock) {
                evicted += 1;
                empty_streak = 0;
            } else {
                empty_streak += 1;
            }
            if max_rss != 0 && evicted > 0 && evicted % 64 == 0 {
                self.refresh_rss();
            }
        }
        evicted
    }
}

/// A locked shard. On drop, the change in the shard's memory usage is published to the global counter.
pub struct ShardGuard<'a> {
    db: &'a Db,
    shard: MutexGuard<'a, Shard>,
    base: usize,
}

impl ShardGuard<'_> {
    /// Makes room for a write of about `incoming` bytes, evicting from this shard if needed.
    pub fn admit(&mut self, incoming: usize, clock: Clock) -> Result<(), OutOfMemory> {
        let max = self.db.maxmemory();
        let max_rss = self.db.maxmemory_rss();
        if max == 0 && max_rss == 0 {
            return Ok(());
        }
        let incoming_i64 = i64::try_from(incoming).unwrap_or(i64::MAX);
        let policy = self.db.policy();
        if policy == Policy::NoEviction {
            if max != 0 && self.effective_used().saturating_add(incoming_i64) > max as i64 {
                return Err(OutOfMemory::MaxMemory);
            }
            if max_rss != 0 && self.db.cached_rss() > max_rss {
                return Err(OutOfMemory::MaxMemoryRss);
            }
            return Ok(());
        }
        if max != 0 && (incoming as u64) > max {
            return Err(OutOfMemory::MaxMemory);
        }
        let samples = self.db.samples();
        let mut evicted = 0;
        while (max != 0 && self.effective_used().saturating_add(incoming_i64) > max as i64)
            || (max_rss != 0 && self.db.cached_rss() > max_rss)
        {
            if evicted == 64 || !self.shard.evict_one(policy, samples, clock) {
                // This shard alone cannot cover the overage; let the background evictor rebalance.
                self.db.evict_notify.notify_one();
                break;
            }
            evicted += 1;
        }
        if evicted == 64
            && max != 0
            && self.effective_used().saturating_add(incoming_i64) > max as i64
        {
            return Err(OutOfMemory::MaxMemory);
        }
        Ok(())
    }

    fn effective_used(&self) -> i64 {
        self.db.used.load(Relaxed) + self.shard.used() as i64 - self.base as i64
    }

    pub fn wants_hot_promotion(&self, i: usize) -> bool {
        let budget = self.db.codec.hot_max_bytes();
        let max_rss = self.db.maxmemory_rss();
        if budget == 0
            || !self.db.codec.enabled()
            || self.policy() != Policy::AllKeysLfu
            || (max_rss != 0 && self.db.cached_rss() > max_rss)
        {
            return false;
        }
        let limit = (budget / self.db.shard_count() as u64).min(usize::MAX as u64) as usize;
        self.shard.hot_promotion_growth(i, limit).is_some()
    }

    /// Reserve the growth globally before altering the entry, without eviction or changing a GET
    /// into an OOM response. Synchronize this guard's pending accounting so concurrent promotions
    /// cannot all spend the same headroom. The resident budget is partitioned across shards.
    pub fn promote_hot(&mut self, i: usize, value: &[u8], clock: Clock) -> bool {
        if value.len() != self.shard.entry(i).value_len() || !self.wants_hot_promotion(i) {
            return false;
        }
        let limit = (self.db.codec.hot_max_bytes() / self.db.shard_count() as u64)
            .min(usize::MAX as u64) as usize;
        let Some(growth) = self.shard.hot_promotion_growth(i, limit) else {
            return false;
        };
        let delta = self.shard.used() as i64 - self.base as i64;
        self.db.used.fetch_add(delta, Relaxed);
        self.base = self.shard.used();
        let max = self.db.maxmemory();
        let mut used = self.db.used.load(Relaxed);
        loop {
            let Some(next) = used.checked_add(growth as i64) else {
                return false;
            };
            if max != 0 && next.max(0) as u64 > max {
                return false;
            }
            match self
                .db
                .used
                .compare_exchange_weak(used, next, Relaxed, Relaxed)
            {
                Ok(_) => break,
                Err(actual) => used = actual,
            }
        }
        self.shard.promote_hot_at(i, value, clock);
        self.base = self.shard.used(); // Already charged by the reservation.
        self.db.codec.stats.hot_promotions.fetch_add(1, Relaxed);
        true
    }

    pub fn policy(&self) -> Policy {
        self.db.policy()
    }

    /// True when RAM headroom allows promoting a spilled entry of size `entry_mem` back to RAM.
    pub fn can_promote_spilled(&self, key: &[u8], entry_mem: usize) -> bool {
        let max = self.db.maxmemory();
        let max_rss = self.db.maxmemory_rss();
        if max != 0 && self.effective_used() + entry_mem as i64 > max as i64 {
            return false;
        }
        if max_rss != 0 && self.db.cached_rss() > max_rss {
            return false;
        }
        if self.db.prefixes.any_quota() {
            let p = compress::prefix_of(key);
            if let Some(st) = self.db.prefixes.get(p) {
                let pmax = st.maxmemory.load(Relaxed);
                if pmax != 0
                    && st
                        .used_memory_bytes
                        .load(Relaxed)
                        .saturating_add(entry_mem as u64)
                        > pmax
                {
                    return false;
                }
            }
        }
        true
    }
}

impl Deref for ShardGuard<'_> {
    type Target = Shard;
    fn deref(&self) -> &Shard {
        &self.shard
    }
}

impl DerefMut for ShardGuard<'_> {
    fn deref_mut(&mut self) -> &mut Shard {
        &mut self.shard
    }
}

impl Drop for ShardGuard<'_> {
    fn drop(&mut self) {
        let delta = self.shard.used() as i64 - self.base as i64;
        if delta != 0 {
            self.db.used.fetch_add(delta, Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(db: &Db, k: &[u8], v: &[u8]) -> Result<(), OutOfMemory> {
        let clock = db.clock();
        let (mut g, h) = db.lock_key(k);
        g.admit(k.len() + v.len() + entry::ENTRY_OVERHEAD, clock)?;
        match g.lookup(h, k, clock.ms) {
            Some(i) => g.set_value(i, v, clock.secs),
            None => {
                let meta = g.policy().initial_meta(clock);
                g.insert(h, Entry::new(k, v, 0, meta), clock.secs);
            }
        }
        Ok(())
    }

    #[test]
    fn memory_accounting_tracks_writes_and_flush() {
        let db = Db::new(16, 0, Policy::NoEviction, 5);
        for i in 0..1000 {
            set(&db, format!("key{i}").as_bytes(), &[b'x'; 100]).unwrap();
        }
        let expected: u64 = (0..1000)
            .map(|i| {
                Entry::new(format!("key{i}").as_bytes(), &[b'x'; 100], 0, 0).mem_usage() as u64
            })
            .sum();
        assert_eq!(db.used_memory(), expected);
        assert_eq!(db.dbsize(), 1000);
        db.flush();
        assert_eq!(db.used_memory(), 0);
    }

    #[test]
    fn noeviction_rejects_writes_over_limit() {
        let db = Db::new(4, 50_000, Policy::NoEviction, 5);
        let mut rejected = 0;
        for i in 0..1000 {
            if set(&db, format!("key{i}").as_bytes(), &[b'x'; 100]).is_err() {
                rejected += 1;
            }
        }
        assert!(rejected > 0);
        assert!(db.used_memory() <= 50_000 + 200);
    }

    #[test]
    fn eviction_keeps_memory_near_limit() {
        for policy in [
            Policy::AllKeysLru,
            Policy::AllKeysLfu,
            Policy::AllKeysRandom,
        ] {
            let db = Db::new(8, 200_000, policy, 5);
            for i in 0..20_000 {
                set(&db, format!("key{i}").as_bytes(), &[b'x'; 100]).unwrap();
            }
            let mut cursor = 0;
            db.evict_cycle(&mut cursor, usize::MAX);
            assert!(
                db.used_memory() <= 200_000,
                "{policy:?}: used {}",
                db.used_memory()
            );
            let (keys, _, stats) = db.summary();
            assert!(
                keys > 500 && stats.evicted > 15_000,
                "{policy:?}: keys {keys} evicted {}",
                stats.evicted
            );
        }
    }
    #[test]
    fn access_clock_memory_is_lazy_accounted_and_retained_when_disabled() {
        let db = Db::new(4, 0, Policy::AllKeysLfu, 5);
        set(&db, b"k", b"value").unwrap();
        let plain = db.used_memory();
        assert_eq!(db.access_clock_bytes(), 0);
        db.codec.set_enabled(true);
        assert_eq!(db.access_clock_bytes(), 4);
        assert_eq!(db.used_memory(), plain + 4);
        db.codec.set_enabled(false);
        set(&db, b"other", b"value").unwrap();
        db.flush();
        assert_eq!((db.used_memory(), db.access_clock_bytes()), (0, 0));
    }

    fn trained_db() -> Db {
        let db = Db::new(1, 0, Policy::AllKeysLfu, 5);
        db.codec.set_enabled(true);
        db.codec.set_min_idle_secs(0);
        assert!(matches!(
            db.codec.train(
                b"session:".as_slice().into(),
                compress::tests::sample_values(1000, 9),
                0
            ),
            compress::TrainOutcome::Accepted { .. }
        ));
        for (i, v) in compress::tests::sample_values(50, 123).iter().enumerate() {
            set(&db, format!("session:{i}").as_bytes(), v).unwrap();
        }
        db
    }

    #[test]
    fn packing_respects_byte_budget_and_resumes_without_losing_candidates() {
        let db = trained_db();
        let mut cursor = PackCursor::default();
        let budget = PackBudget {
            bytes: 500,
            max_value_bytes: 500,
            until: Instant::now() + std::time::Duration::from_secs(10),
        };
        for _ in 0..100 {
            let work = db.pack_step(&mut cursor, 128, &budget);
            assert!(work.input_bytes <= budget.bytes);
            if db.pack_summary().keys == 50 {
                break;
            }
        }
        assert_eq!(db.pack_summary().keys, 50);
        for (i, expected) in compress::tests::sample_values(50, 123).iter().enumerate() {
            let (g, h) = db.lock_key(format!("session:{i}").as_bytes());
            let key = format!("session:{i}");
            let index = g
                .entries()
                .iter()
                .position(|e| e.key() == key.as_bytes())
                .unwrap();
            let _ = h;
            assert_eq!(
                db.codec.with_value(g.entry(index), |v| v.to_vec()).unwrap(),
                *expected
            );
        }
    }

    #[test]
    fn expired_budget_and_oversized_values_do_no_compression() {
        let db = trained_db();
        let mut cursor = PackCursor::default();
        let expired = PackBudget {
            bytes: 500,
            max_value_bytes: 500,
            until: Instant::now(),
        };
        assert_eq!(db.pack_step(&mut cursor, 128, &expired).input_bytes, 0);
        let tiny = PackBudget {
            bytes: 1,
            max_value_bytes: 1,
            until: Instant::now() + std::time::Duration::from_secs(1),
        };
        let work = db.pack_step(&mut cursor, 128, &tiny);
        assert_eq!((work.input_bytes, work.packed), (0, 0));
        assert_eq!(db.codec.stats.oversized_skips.load(Relaxed), 50);
        assert_eq!(db.pack_summary().keys, 0);
    }

    #[test]
    fn adaptive_pack_step_selects_zstd_lz4_and_plain() {
        let db = trained_db();
        let large_json = br#"{"service":"checkout","region":"sa-east-1","items":[{"sku":"A1","qty":2,"price":1990},{"sku":"B2","qty":1,"price":4990}]}"#.repeat(50);
        set(&db, b"blob:large", &large_json).unwrap();
        let mut rng = 0xDEAD_BEEF_CAFE_BABEu64;
        let incompressible: Vec<u8> = (0..512)
            .map(|_| {
                rng ^= rng >> 12;
                rng ^= rng << 25;
                rng ^= rng >> 27;
                (rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8
            })
            .collect();
        set(&db, b"session:random", &incompressible).unwrap();

        let mut cursor = PackCursor::default();
        let budget = PackBudget {
            bytes: 256 * 1024,
            max_value_bytes: 64 * 1024,
            until: Instant::now() + std::time::Duration::from_secs(10),
        };
        for _ in 0..20 {
            db.pack_step(&mut cursor, 256, &budget);
        }
        let summary = db.pack_summary();
        assert_eq!(summary.zstd_keys, 50);
        assert_eq!(summary.lz4_keys, 1);
        assert_eq!(summary.keys, 51);
        assert!(db.codec.stats.cost_benefit_skips.load(Relaxed) >= 1);

        let (g, h) = db.lock_key(b"blob:large");
        let idx = g
            .entries()
            .iter()
            .position(|e| e.key() == b"blob:large")
            .unwrap();
        let _ = h;
        assert!(g.entry(idx).packed().unwrap().is_lz4());
        assert_eq!(
            db.codec.with_value(g.entry(idx), |v| v.to_vec()).unwrap(),
            large_json
        );
    }

    #[test]
    fn dynamic_dict_retraining_migrates_entries_and_reclaims_retired_version() {
        let db = trained_db();
        let mut cursor = PackCursor::default();
        let budget = PackBudget {
            bytes: 256 * 1024,
            max_value_bytes: 64 * 1024,
            until: Instant::now() + std::time::Duration::from_secs(10),
        };
        db.pack_step(&mut cursor, 256, &budget);
        assert_eq!(db.pack_summary().zstd_keys, 50);
        assert_eq!(db.codec.active_dicts().len(), 1);
        assert_eq!(db.codec.retired_dicts().len(), 0);

        // Schema shifts on `session:`; insert new values and run `pack_sample` to detect drift & collect samples.
        let v2_samples = compress::tests::drifted_sample_values(1100, 77);
        for (i, v) in v2_samples.iter().enumerate() {
            set(&db, format!("session:v2_{i}").as_bytes(), v).unwrap();
        }
        let mut batches = Vec::new();
        for _ in 0..500 {
            batches.extend(db.pack_sample(64));
            if !batches.is_empty() {
                break;
            }
        }
        assert_eq!(batches.len(), 1);
        let (prefix, samples) = batches.pop().unwrap();
        assert!(matches!(
            db.codec.train(prefix, samples, 10),
            compress::TrainOutcome::Accepted { .. }
        ));
        assert_eq!(db.codec.active_dicts().len(), 1);
        assert_eq!(db.codec.active_dicts()[0].version, 2);
        assert_eq!(db.codec.retired_dicts().len(), 1);
        assert_eq!(db.codec.retired_dicts()[0].active_key_count(), 50);

        // Background packer migrates the 50 old v1 entries and packs the new v2 entries, reclaiming v1 automatically.
        for _ in 0..100 {
            db.pack_step(&mut cursor, 256, &budget);
            if db.codec.retired_dicts().is_empty() {
                break;
            }
        }
        assert_eq!(db.codec.retired_dicts().len(), 0);
        assert!(db.codec.dicts_reclaimed() >= 1);
        for (i, expected) in compress::tests::sample_values(50, 123).iter().enumerate() {
            let (g, _) = db.lock_key(format!("session:{i}").as_bytes());
            let key = format!("session:{i}");
            let index = g
                .entries()
                .iter()
                .position(|e| e.key() == key.as_bytes())
                .unwrap();
            assert_eq!(
                db.codec.with_value(g.entry(index), |v| v.to_vec()).unwrap(),
                *expected
            );
        }
    }

    #[test]
    fn net_compression_savings_accounts_for_dicts_headers_and_metadata() {
        let db = Db::new(1, 0, Policy::AllKeysLfu, 5);
        db.codec.set_enabled(true);
        db.codec.set_min_idle_secs(0);
        assert!(matches!(
            db.codec.train(
                b"session:".as_slice().into(),
                compress::tests::sample_values(1000, 9),
                0
            ),
            compress::TrainOutcome::Accepted { .. }
        ));
        let samples = compress::tests::sample_values(1000, 321);
        set(&db, b"session:0", &samples[0]).unwrap();
        let mut cursor = PackCursor::default();
        let budget = PackBudget {
            bytes: 512 * 1024,
            max_value_bytes: 64 * 1024,
            until: Instant::now() + std::time::Duration::from_secs(10),
        };
        db.pack_step(&mut cursor, 256, &budget);
        assert!(
            db.net_compression_savings_bytes() < 0,
            "1 packed entry cannot amortize a prepared dictionary"
        );
        for (i, v) in samples.iter().enumerate().skip(1) {
            set(&db, format!("session:{i}").as_bytes(), v).unwrap();
        }
        for _ in 0..20 {
            db.pack_step(&mut cursor, 256, &budget);
        }
        assert!(
            db.net_compression_savings_bytes() > 0,
            "1000 packed entries must yield positive net memory savings: {}",
            db.net_compression_savings_bytes()
        );
    }
}

#[cfg(test)]
mod hot_tests {
    use super::entry::Packed;
    use super::*;

    fn packed(db: &Db, key: &[u8], clock: Clock) {
        let (mut g, h) = db.lock_key(key);
        g.insert(
            h,
            Entry::new_packed(
                key,
                b"compressed",
                clock.ms + 60000,
                8,
                Packed {
                    dict: 0,
                    original_len: 512,
                },
            ),
            clock.secs,
        );
    }

    #[test]
    fn promotion_preserves_ttl_metadata_budget_and_dense_index_moves() {
        let db = Db::new(1, 0, Policy::AllKeysLfu, 5);
        db.codec.set_enabled(true);
        db.codec.set_hot_max_bytes(4096);
        let clock = db.clock();
        for k in [b"a", b"b"] {
            packed(&db, k, clock);
        }
        let before = db.used_memory();
        for k in [b"a", b"b"] {
            let (mut g, h) = db.lock_key(k);
            let i = g.lookup(h, k, clock.ms).unwrap();
            assert!(g.promote_hot(i, &[b'x'; 512], clock));
            assert_eq!(g.entry(i).expire_at(), clock.ms + 60000);
            assert_eq!(g.entry(i).meta, 8);
            assert!(g.entry(i).packed().is_none());
        }
        assert!(db.hot_resident_bytes() <= 4096);
        assert!(db.used_memory() > before);
        {
            let (mut g, h) = db.lock_key(b"a");
            let i = g.lookup(h, b"a", clock.ms).unwrap();
            g.remove_at(i, h); // Moves promoted b to index 0.
        }
        {
            let (mut g, h) = db.lock_key(b"b");
            let i = g.lookup(h, b"b", clock.ms).unwrap();
            assert_eq!(i, 0);
            g.set_value(i, b"replacement", clock.secs);
        }
        assert_eq!(db.hot_resident_bytes(), 0);
        db.flush();
        assert_eq!(db.used_memory(), 0);
    }

    #[test]
    fn promoted_resident_accounting_follows_expire_and_persist() {
        let db = Db::new(1, 0, Policy::AllKeysLfu, 5);
        db.codec.set_enabled(true);
        db.codec.set_hot_max_bytes(4096);
        let clock = db.clock();
        packed(&db, b"a", clock);
        let (mut g, h) = db.lock_key(b"a");
        let i = g.lookup(h, b"a", clock.ms).unwrap();
        g.set_expire(i, h, 0);
        assert!(g.promote_hot(i, &[b'x'; 512], clock));
        let before = g.hot_resident_bytes();
        let used = g.used();
        g.set_expire(i, h, clock.ms + 60000);
        assert_eq!(g.hot_resident_bytes(), before + 8);
        assert_eq!(g.used(), used + 8);
        g.set_expire(i, h, clock.ms + 120000);
        assert_eq!(g.hot_resident_bytes(), before + 8);
        g.set_expire(i, h, 0);
        assert_eq!(g.hot_resident_bytes(), before);
        assert_eq!(g.used(), used);
        assert_eq!(g.entry(i).plain(), Some([b'x'; 512].as_slice()));
        assert_eq!(g.entry(i).meta, 8);
    }

    #[test]
    fn promotion_budget_reserves_space_for_a_future_ttl() {
        let db = Db::new(1, 0, Policy::AllKeysLfu, 5);
        db.codec.set_enabled(true);
        let clock = db.clock();
        packed(&db, b"a", clock);
        let plain = Entry::new(b"a", &[b'x'; 512], 0, 8).mem_usage();
        let metadata = 64 * std::mem::size_of::<(usize, usize)>();
        db.codec.set_hot_max_bytes((plain + metadata) as u64);
        let (mut g, h) = db.lock_key(b"a");
        let i = g.lookup(h, b"a", clock.ms).unwrap();
        g.set_expire(i, h, 0);
        assert!(!g.promote_hot(i, &[b'x'; 512], clock));
        db.codec.set_hot_max_bytes((plain + metadata + 8) as u64);
        assert!(g.promote_hot(i, &[b'x'; 512], clock));
        g.set_expire(i, h, clock.ms + 60000);
        assert_eq!(g.hot_resident_bytes() as u64, db.codec.hot_max_bytes());
    }

    #[test]
    fn promotion_cannot_evict_or_exceed_maxmemory_or_resident_budget() {
        let db = Db::new(1, 0, Policy::AllKeysLfu, 5);
        db.codec.set_enabled(true);
        db.codec.set_hot_max_bytes(4096);
        let clock = db.clock();
        packed(&db, b"a", clock);
        let before = db.used_memory();
        db.set_maxmemory(before);
        {
            let (mut g, h) = db.lock_key(b"a");
            let i = g.lookup(h, b"a", clock.ms).unwrap();
            assert!(!g.promote_hot(i, &[b'x'; 512], clock));
            assert!(g.entry(i).packed().is_some());
        }
        assert_eq!(db.used_memory(), before);
        assert_eq!(db.dbsize(), 1);
        db.set_maxmemory(0);
        db.codec.set_hot_max_bytes(100); // Less than value + tracking.
        let (mut g, h) = db.lock_key(b"a");
        let i = g.lookup(h, b"a", clock.ms).unwrap();
        assert!(!g.promote_hot(i, &[b'x'; 512], clock));
    }
    #[test]
    fn concurrent_promotions_share_one_maxmemory_reservation() {
        let db = Db::new(2, 0, Policy::AllKeysLfu, 5);
        db.codec.set_enabled(true);
        db.codec.set_hot_max_bytes(8192);
        let a = b"a".to_vec();
        let b = (0..10000)
            .map(|i| format!("b{i}").into_bytes())
            .find(|k| db.shard_index(db.hash(k)) != db.shard_index(db.hash(&a)))
            .unwrap();
        let clock = db.clock();
        packed(&db, &a, clock);
        packed(&db, &b, clock);
        let growth = {
            let (mut g, h) = db.lock_key(&a);
            let i = g.lookup(h, &a, clock.ms).unwrap();
            g.hot_promotion_growth(i, 4096).unwrap()
        };
        db.set_maxmemory(db.used_memory() + growth as u64);
        let barrier = std::sync::Barrier::new(2);
        let results = std::thread::scope(|scope| {
            let workers: Vec<_> = [&a, &b]
                .into_iter()
                .map(|key| {
                    let db = &db;
                    let barrier = &barrier;
                    scope.spawn(move || {
                        let (mut g, h) = db.lock_key(key);
                        let i = g.lookup(h, key, clock.ms).unwrap();
                        barrier.wait();
                        g.promote_hot(i, &[b'x'; 512], clock)
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(results.iter().filter(|&&ok| ok).count(), 1);
        assert!(db.used_memory() <= db.maxmemory());
        assert_eq!(db.dbsize(), 2);
    }

    #[test]
    fn lazy_free_drains_on_drop_and_keeps_entry_at_16_bytes() {
        assert_eq!(std::mem::size_of::<Entry>(), 16);
        let freed_counter;
        {
            let db = Db::new(4, 0, Policy::NoEviction, 5);
            freed_counter = Arc::clone(&db.lazy_free.freed);
            for k in 0..8u32 {
                let mut obj = Object::new_hash(format!("h:{k}").as_bytes(), 0);
                for f in 0..100u32 {
                    obj.hset(format!("f:{f}").as_bytes(), b"val", 0);
                }
                assert_eq!(obj.element_count(), 100);
                db.lazy_free(obj);
            }
            let (enqueued, _) = db.lazy_free_counts();
            assert_eq!(enqueued, 8);
        }
        assert_eq!(freed_counter.load(Relaxed), 8);
    }

    #[test]
    fn metrics_snapshot_matches_individual_sweeps() {
        let db = Db::new(4, 0, Policy::NoEviction, 5);
        let clock = db.clock();
        {
            let (mut g, h) = db.lock_key(b"k:1");
            g.insert(
                h,
                Entry::new(b"k:1", b"val1", clock.ms + 5000, 8),
                clock.secs,
            );
        }
        {
            let (mut g, h) = db.lock_key(b"k:2");
            g.insert(h, Entry::new(b"k:2", b"val2", 0, 8), clock.secs);
        }
        let snap = db.metrics_snapshot();
        let (keys, ttl, stats) = db.summary();
        let pack = db.pack_summary();
        assert_eq!(snap.keys, keys);
        assert_eq!(snap.ttl, ttl);
        assert_eq!(snap.stats.hits, stats.hits);
        assert_eq!(snap.pack.keys, pack.keys);
        assert_eq!(snap.pack_metadata_bytes, db.pack_metadata_bytes());
        assert_eq!(
            db.net_compression_savings_with_meta(&snap.pack, snap.pack_metadata_bytes),
            db.net_compression_savings_from(&pack)
        );
        assert_eq!(snap.prefixes.len(), db.prefix_snapshots().len());
    }
}
