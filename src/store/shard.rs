//! One shard of the keyspace: a dense entry array indexed by a hash table, plus a min-heap of expiry
//! deadlines for active expiration.
//!
//! Entries live in a dense chunked array so a uniformly random entry can be picked in O(1); that is
//! what sampled LRU/LFU eviction needs (the same approach Redis uses). Deletion is a `swap_remove`,
//! with the moved entry's index slot patched.

use super::chunked::Chunked;
use super::compress::{DictRegistry, prefix_of};
use super::entry::{Entry, LZ4_DICT_ID, Packed};
use super::object::{ObjKind, Object};
use super::prefix::{MAX_PREFIXES, OTHER_BUCKET, PrefixRegistry, PrefixState, ShardPrefixEntry};
use super::spill::{SPILL_INDEX_OVERHEAD, SpillLoc, SpillRecord, SpillStore, SpillWritten};
use super::stream::StreamSnap;
use super::{Clock, Policy};
use ahash::RandomState;
use hashbrown::HashTable;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::Sender;

/// Stale-While-Revalidate metadata attached lazily per key (`SW.SET` / `SW.GET`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwrMeta {
    pub soft_expire_at: u64,
    pub lease_ms: u64,
    pub refresh_lease_until: u64,
}

/// Logical SWR state transitions decided atomically under the shard lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwrState {
    Fresh,
    Refresh,
    Stale,
}

/// Previous image of one key, published while a forkless snapshot is in progress.
pub struct SnapEntry {
    pub key: Vec<u8>,
    pub stored: Vec<u8>,
    pub expire_at: u64,
    pub meta: u32,
    pub packed: Option<Packed>,
    pub kind: SnapKind,
}

/// Payload carried by a snapshot image. Strings keep the historical byte layout.
pub enum SnapKind {
    String,
    /// `(field, value, field_expire_at)`.
    Hash(Vec<(Vec<u8>, Vec<u8>, u64)>),
    /// `(member, score_bits)`.
    ZSet(Vec<(Vec<u8>, u64)>),
    List(Vec<Vec<u8>>),
    Set(Vec<Vec<u8>>),
    Stream(StreamSnap),
}

/// A key lifted out of a shard so RENAME can put it back under a new name.
pub enum Held {
    Str(Entry),
    Obj(Object),
}

impl Held {
    pub fn with_key(self, key: &[u8]) -> Self {
        match self {
            Held::Str(entry) => Held::Str(entry.with_key(key)),
            Held::Obj(object) => Held::Obj(object.with_key(key)),
        }
    }
}

/// Returned when a command touches a key of another type.
#[derive(Clone, Copy, Debug)]
pub struct TypeMismatch;

/// Clock and policy passed into a hash or sorted-set mutation.
pub struct ObjAccess {
    pub now_ms: u64,
    pub meta: u32,
    pub policy: Policy,
    pub clock: Clock,
    pub create: bool,
}

pub struct SnapTrack {
    visited: HashSet<u64, RandomState>,
    cursor: usize,
    obj_cursor: usize,
    spilled_keys: Vec<Box<[u8]>>,
    spilled_cursor: usize,
    tx: Sender<SnapEntry>,
}

const LFU_INIT_VAL: u32 = 5;
const LFU_LOG_FACTOR: f64 = 10.0;
const LFU_DECAY_MINUTES: u32 = 1;

/// What `Shard::clear_deferred` takes out of a shard. It only exists to be dropped, which frees the memory:
/// one `free` per entry and object, so for a big keyspace that is the part of a flush worth moving off the lock.
pub struct ShardGarbage {
    #[allow(dead_code)]
    entries: Chunked<Entry>,
    #[allow(dead_code)]
    objects: Vec<Object>,
    #[allow(dead_code)]
    index: HashTable<u32>,
    #[allow(dead_code)]
    object_index: HashTable<u32>,
    #[allow(dead_code)]
    expiries: BinaryHeap<Reverse<(u64, u64)>>,
}

#[derive(Default, Clone, Copy, Debug)]
pub struct ShardStats {
    pub hits: u64,
    pub misses: u64,
    pub expired: u64,
    pub evicted: u64,
}

/// Compressed (CrabPack) entries in a shard.
#[derive(Default, Clone, Copy, Debug)]
pub struct PackStats {
    pub keys: u64,
    pub zstd_keys: u64,
    pub lz4_keys: u64,
    /// Total uncompressed size of the packed values.
    pub original_bytes: u64,
    /// Total stored (compressed) size of the packed values.
    pub stored_bytes: u64,
}

impl std::ops::AddAssign for PackStats {
    fn add_assign(&mut self, o: Self) {
        self.keys += o.keys;
        self.zstd_keys += o.zstd_keys;
        self.lz4_keys += o.lz4_keys;
        self.original_bytes += o.original_bytes;
        self.stored_bytes += o.stored_bytes;
    }
}

impl std::ops::AddAssign for ShardStats {
    fn add_assign(&mut self, o: Self) {
        self.hits += o.hits;
        self.misses += o.misses;
        self.expired += o.expired;
        self.evicted += o.evicted;
    }
}

/// An owned candidate allows compression outside the shard lock.
pub struct PackCandidate {
    pub index: usize,
    pub key: Vec<u8>,
    /// Plain value bytes (when `source_packed` is `None`) or stored compressed bytes (when migrating from a retired dictionary).
    pub value: Vec<u8>,
    pub access_secs: u32,
    pub dict: u32,
    pub lfu: u8,
    pub source_packed: Option<Packed>,
}

pub struct Shard {
    /// Allocated lazily when CrabPack is enabled; does not enlarge the 16-byte Entry.
    access_secs: Option<Chunked<u32>>,
    /// Allocated lazily after the first `PREFIX.DEL`; keeps `Entry` at 16 bytes.
    entry_gen: Option<Chunked<u64>>,
    /// Optional LFU promotions; dense indices are repaired on swap removal.
    hot_promoted: Vec<(usize, usize)>,
    entries: Chunked<Entry>,
    index: HashTable<u32>,
    /// Hash and sorted-set keys. Strings stay in `entries` so `Entry` remains 16 bytes.
    objects: Vec<Object>,
    object_index: HashTable<u32>,
    /// `(deadline_ms, key_hash)`. May hold stale deadlines; they are skipped when popped.
    expiries: BinaryHeap<Reverse<(u64, u64)>>,
    ttl_keys: usize,
    used: usize,
    pack: PackStats,
    /// Per-dictionary `(keys, original_bytes, stored_bytes)` in this shard for O(1) clear/reclaim.
    dict_usage: HashMap<u32, (usize, u64, u64)>,
    registry: Arc<DictRegistry>,
    prefixes: Arc<PrefixRegistry>,
    prefix_stats: HashMap<Box<[u8]>, ShardPrefixEntry, RandomState>,
    /// Lazy SWR metadata per key (zero heap allocations when SWR is unused).
    swr_meta: HashMap<Box<[u8]>, SwrMeta, RandomState>,
    /// Tiered Storage: disk-spilled string entries indexed lightly in RAM (`None` when disabled).
    spilled: HashMap<Box<[u8]>, SpillLoc, RandomState>,
    /// Per-dictionary references held by spilled entries so `DictRegistry` never reclaims active disk dicts.
    spilled_dict_usage: HashMap<u32, (usize, u64, u64)>,
    spilled_expiries: BinaryHeap<Reverse<(u64, Box<[u8]>)>>,
    spill: Option<Arc<SpillStore>>,
    sweep_cursor: usize,
    sweep_obj_cursor: usize,
    hasher: RandomState,
    rng: u64,
    pub stats: ShardStats,
    snap: Option<SnapTrack>,
    /// Shared `(epoch << 32) | watched_session_count` from `Db`.
    watch_state: Arc<AtomicU64>,
    /// Lazy per-key mutation counters populated only while `watched_session_count > 0`.
    key_versions: HashMap<Box<[u8]>, u64, RandomState>,
    /// Incremented on `clear()` so `FLUSHDB`/`FLUSHALL` invalidates watched keys.
    version_epoch: u64,
    /// Last watch epoch observed by this shard for lazy map cleanup.
    seen_watch_epoch: u32,
}

fn snap_image(e: &Entry) -> SnapEntry {
    SnapEntry {
        key: e.key().to_vec(),
        stored: e.stored().to_vec(),
        expire_at: e.expire_at(),
        meta: e.meta,
        packed: e.packed(),
        kind: SnapKind::String,
    }
}

fn snap_object(o: &Object) -> SnapEntry {
    let kind = match o.kind() {
        ObjKind::Hash => SnapKind::Hash(o.hash_fields()),
        ObjKind::ZSet => SnapKind::ZSet(o.zset_members()),
        ObjKind::List => SnapKind::List(o.list_elements()),
        ObjKind::Set => SnapKind::Set(o.set_members()),
        ObjKind::Stream => SnapKind::Stream(o.stream_snapshot()),
    };
    SnapEntry {
        key: o.key().to_vec(),
        stored: Vec::new(),
        expire_at: o.expire_at,
        meta: o.meta,
        packed: None,
        kind,
    }
}

impl Shard {
    pub fn new(hasher: RandomState, seed: u64) -> Self {
        Self::with_stores(
            hasher,
            seed,
            Arc::new(DictRegistry::default()),
            Arc::new(PrefixRegistry::new()),
        )
    }

    pub fn with_registry(hasher: RandomState, seed: u64, registry: Arc<DictRegistry>) -> Self {
        Self::with_stores(hasher, seed, registry, Arc::new(PrefixRegistry::new()))
    }

    pub fn with_stores(
        hasher: RandomState,
        seed: u64,
        registry: Arc<DictRegistry>,
        prefixes: Arc<PrefixRegistry>,
    ) -> Self {
        Self::with_tiered(hasher, seed, registry, prefixes, None)
    }

    pub fn with_tiered(
        hasher: RandomState,
        seed: u64,
        registry: Arc<DictRegistry>,
        prefixes: Arc<PrefixRegistry>,
        spill: Option<Arc<SpillStore>>,
    ) -> Self {
        Self {
            access_secs: None,
            entry_gen: None,
            hot_promoted: Vec::new(),
            entries: Chunked::default(),
            index: HashTable::new(),
            objects: Vec::new(),
            object_index: HashTable::new(),
            expiries: BinaryHeap::new(),
            ttl_keys: 0,
            used: 0,
            pack: PackStats::default(),
            dict_usage: HashMap::new(),
            registry,
            prefixes,
            prefix_stats: HashMap::with_hasher(hasher.clone()),
            swr_meta: HashMap::with_hasher(hasher.clone()),
            spilled: HashMap::with_hasher(hasher.clone()),
            spilled_dict_usage: HashMap::new(),
            spilled_expiries: BinaryHeap::new(),
            spill,
            sweep_cursor: 0,
            sweep_obj_cursor: 0,
            hasher: hasher.clone(),
            rng: seed | 1,
            stats: ShardStats::default(),
            snap: None,
            watch_state: Arc::new(AtomicU64::new(0)),
            key_versions: HashMap::with_hasher(hasher),
            version_epoch: 0,
            seen_watch_epoch: 0,
        }
    }

    pub fn set_watch_state(&mut self, watch_state: Arc<AtomicU64>) {
        self.watch_state = watch_state;
    }

    #[inline]
    pub fn bump_key_version(&mut self, key: &[u8]) {
        Self::bump_version_fields(
            &self.watch_state,
            &mut self.seen_watch_epoch,
            &mut self.key_versions,
            key,
        );
    }

    #[inline]
    fn bump_version_fields(
        watch_state: &AtomicU64,
        seen_watch_epoch: &mut u32,
        key_versions: &mut HashMap<Box<[u8]>, u64, RandomState>,
        key: &[u8],
    ) {
        let state = watch_state.load(Relaxed);
        if (state & 0xFFFF_FFFF) == 0 {
            return;
        }
        Self::bump_version_slow(seen_watch_epoch, key_versions, (state >> 32) as u32, key);
    }

    #[cold]
    #[inline(never)]
    fn bump_version_slow(
        seen_watch_epoch: &mut u32,
        key_versions: &mut HashMap<Box<[u8]>, u64, RandomState>,
        epoch: u32,
        key: &[u8],
    ) {
        if *seen_watch_epoch != epoch {
            key_versions.clear();
            *seen_watch_epoch = epoch;
        }
        if let Some(v) = key_versions.get_mut(key) {
            *v = v.wrapping_add(1);
        } else {
            key_versions.insert(key.into(), 1);
        }
    }

    /// Returns `(version_epoch, key_version)` for optimistic `WATCH` verification.
    /// Lazily expires/invalidates `key` first so pre-existing expired keys do not cause false aborts.
    pub fn key_version(&mut self, hash: u64, key: &[u8], now_ms: u64) -> (u64, u64) {
        if now_ms != 0 {
            let _ = self.lookup(hash, key, now_ms);
            let _ = self.lookup_spilled(key, now_ms);
            let _ = self.lookup_object(hash, key, now_ms);
        }
        let state = self.watch_state.load(Relaxed);
        let epoch = (state >> 32) as u32;
        if self.seen_watch_epoch != epoch {
            self.key_versions.clear();
            self.seen_watch_epoch = epoch;
        }
        let ver = self.key_versions.get(key).copied().unwrap_or(0);
        (self.version_epoch, ver)
    }

    /// Arms logical copy-on-write. Later mutations of keys not yet exported send their pre-image.
    pub fn arm_snapshot(&mut self, tx: Sender<SnapEntry>) {
        let spilled_keys = if self.spilled.is_empty() {
            Vec::new()
        } else {
            self.spilled.keys().cloned().collect()
        };
        let cap = self.entries.len() + self.objects.len() + spilled_keys.len();
        self.snap = Some(SnapTrack {
            visited: HashSet::with_capacity_and_hasher(cap, self.hasher.clone()),
            cursor: 0,
            obj_cursor: 0,
            spilled_keys,
            spilled_cursor: 0,
            tx,
        });
    }

    pub fn disarm_snapshot(&mut self) -> Option<SnapTrack> {
        self.snap.take()
    }

    /// Publishes up to `limit` not-yet-exported live entries. Returns how many were sent.
    pub fn snap_export(&mut self, limit: usize, at_ms: u64) -> usize {
        if self.snap.is_none() {
            return 0;
        }
        let mut sent = 0;
        while sent < limit {
            let cursor = self.snap.as_ref().unwrap().cursor;
            if cursor >= self.entries.len() {
                break;
            }
            let stale = self.is_entry_invalidated(cursor);
            let hash = self.hasher.hash_one(self.entries[cursor].key());
            let fresh = self.snap.as_mut().unwrap().visited.insert(hash);
            if fresh && !stale && !self.entries[cursor].is_expired(at_ms) {
                let image = snap_image(&self.entries[cursor]);
                let _ = self.snap.as_ref().unwrap().tx.send(image);
                sent += 1;
            }
            self.snap.as_mut().unwrap().cursor += 1;
        }
        while sent < limit {
            let obj_cursor = self.snap.as_ref().unwrap().obj_cursor;
            if obj_cursor >= self.objects.len() {
                break;
            }
            let stale = self.is_object_invalidated(obj_cursor);
            let hash = self.hasher.hash_one(self.objects[obj_cursor].key());
            let fresh = self.snap.as_mut().unwrap().visited.insert(hash);
            let expired = self.objects[obj_cursor].expire_at != 0
                && self.objects[obj_cursor].expire_at <= at_ms;
            if fresh && !stale && !expired {
                let image = snap_object(&self.objects[obj_cursor]);
                let _ = self.snap.as_ref().unwrap().tx.send(image);
                sent += 1;
            }
            self.snap.as_mut().unwrap().obj_cursor += 1;
        }
        while sent < limit {
            let track = self.snap.as_mut().unwrap();
            if track.spilled_cursor >= track.spilled_keys.len() {
                break;
            }
            let key = track.spilled_keys[track.spilled_cursor].clone();
            track.spilled_cursor += 1;
            let hash = self.hasher.hash_one(&key);
            if !self.snap.as_mut().unwrap().visited.insert(hash) {
                continue;
            }
            if !self.lookup_spilled(&key, at_ms) {
                continue;
            }
            let Some(loc) = self.spilled.get(&key).cloned() else {
                continue;
            };
            if let Ok(rec) = self.read_spilled_loc(&loc, &key) {
                let image = SnapEntry {
                    key: key.to_vec(),
                    stored: rec.stored,
                    expire_at: loc.expire_at,
                    meta: loc.meta,
                    packed: loc.packed,
                    kind: SnapKind::String,
                };
                let _ = self.snap.as_ref().unwrap().tx.send(image);
                sent += 1;
            }
        }
        sent
    }

    fn snap_observe_spilled(&mut self, hash: u64, key: &[u8]) {
        let Some(track) = self.snap.as_mut() else {
            return;
        };
        if !track.visited.insert(hash) {
            return;
        }
        let Some(loc) = self.spilled.get(key).cloned() else {
            return;
        };
        if let Ok(rec) = self.read_spilled_loc(&loc, key) {
            let image = SnapEntry {
                key: key.to_vec(),
                stored: rec.stored,
                expire_at: loc.expire_at,
                meta: loc.meta,
                packed: loc.packed,
                kind: SnapKind::String,
            };
            if let Some(track) = self.snap.as_ref() {
                let _ = track.tx.send(image);
            }
        }
    }

    fn snap_observe_object(&mut self, hash: u64, index: Option<usize>) {
        let Some(track) = self.snap.as_mut() else {
            return;
        };
        if !track.visited.insert(hash) {
            return;
        }
        let Some(i) = index else {
            return;
        };
        let image = snap_object(&self.objects[i]);
        if let Some(track) = self.snap.as_ref() {
            let _ = track.tx.send(image);
        }
    }

    /// Marks `hash` as covered by the snapshot. `index` is the pre-mutation entry, when one exists.
    fn snap_observe(&mut self, hash: u64, index: Option<usize>) {
        let Some(track) = self.snap.as_mut() else {
            return;
        };
        if !track.visited.insert(hash) {
            return;
        }
        let Some(i) = index else {
            return;
        };
        let image = snap_image(&self.entries[i]);
        if let Some(track) = self.snap.as_ref() {
            let _ = track.tx.send(image);
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len() + self.objects.len() + self.spilled.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.objects.is_empty() && self.spilled.is_empty()
    }

    /// Estimated memory used by the entries of this shard.
    pub fn used(&self) -> usize {
        self.used
            + self.access_clock_bytes()
            + self.hot_promoted.capacity() * std::mem::size_of::<(usize, usize)>()
    }

    pub fn hot_resident_bytes(&self) -> usize {
        self.hot_promoted
            .iter()
            .map(|(_, bytes)| bytes)
            .sum::<usize>()
            + self.hot_promoted.capacity() * std::mem::size_of::<(usize, usize)>()
    }

    fn forget_hot(&mut self, i: usize) {
        if let Some(pos) = self.hot_promoted.iter().position(|&(index, _)| index == i) {
            self.hot_promoted.swap_remove(pos);
            if self.hot_promoted.is_empty() {
                self.hot_promoted = Vec::new();
            }
        }
    }

    pub(crate) fn hot_promotion_growth(&self, i: usize, limit: usize) -> Option<usize> {
        let e = self.entry(i);
        let p = e.packed()?;
        // Uses the existing LFU counter: no per-read heat map or extra clock per key.
        if e.meta & 255 < 8 || self.hot_promoted.len() >= 64 {
            return None;
        }
        let plain_bytes = e
            .mem_usage()
            .checked_add(p.original_len as usize)?
            .checked_sub(e.stored().len())?
            .checked_sub(super::entry::PACKED_BYTES)?;
        let growth = plain_bytes.checked_sub(e.mem_usage())?;
        let ttl_slack = self
            .hot_promoted
            .iter()
            .filter(|&&(idx, _)| self.entries[idx].expire_at() == 0)
            .count()
            .saturating_add(usize::from(e.expire_at() == 0))
            * std::mem::size_of::<u64>();
        let metadata = if self.hot_promoted.capacity() == 0 {
            64 * std::mem::size_of::<(usize, usize)>()
        } else {
            0
        };
        if limit == 0
            || self
                .hot_resident_bytes()
                .saturating_add(plain_bytes)
                .saturating_add(ttl_slack)
                .saturating_add(metadata)
                > limit
        {
            return None;
        }
        Some(growth + metadata)
    }

    pub(crate) fn promote_hot_at(&mut self, i: usize, value: &[u8], clock: Clock) {
        self.set_value_internal(i, value, clock.secs); // Preserves current TTL and LFU metadata.
        if self.hot_promoted.capacity() == 0 {
            self.hot_promoted = Vec::with_capacity(64);
        }
        self.hot_promoted.push((i, self.entry(i).mem_usage()));
    }

    pub fn tracks_gens(&self) -> bool {
        self.entry_gen.is_some()
    }

    pub fn enable_gen_tracking(&mut self) {
        if self.entry_gen.is_none() {
            let mut gens = Chunked::default();
            for _ in 0..self.entries.len() {
                gens.push(0);
            }
            self.entry_gen = Some(gens);
        }
    }

    fn prefix_slot_slow(&mut self, prefix: &[u8]) -> &mut ShardPrefixEntry {
        if self.prefix_stats.len() >= MAX_PREFIXES {
            return self.prefix_stats.entry(OTHER_BUCKET.into()).or_default();
        }
        self.prefix_stats.entry(prefix.into()).or_default()
    }

    #[inline]
    fn prefix_slot_mut(&mut self, key: &[u8]) -> &mut ShardPrefixEntry {
        let prefix = prefix_of(key);
        if self.prefix_stats.contains_key(prefix) {
            return self.prefix_stats.get_mut(prefix).unwrap();
        }
        self.prefix_slot_slow(prefix)
    }

    #[inline]
    fn sync_prefix_slot(&mut self, prefix: &[u8], epoch: u64) -> &mut ShardPrefixEntry {
        let bucket =
            if self.prefix_stats.contains_key(prefix) || self.prefix_stats.len() < MAX_PREFIXES {
                prefix
            } else {
                OTHER_BUCKET
            };
        let need_sync = self
            .prefix_stats
            .get(bucket)
            .is_none_or(|st| st.checked_epoch != epoch);
        if need_sync {
            let state = if epoch == 0 {
                None
            } else {
                self.prefixes.get(bucket)
            };
            let entry = self.prefix_stats.entry(bucket.into()).or_default();
            if let Some(ref st) = state {
                let g = st.generation();
                if g > entry.generation {
                    entry.generation = g;
                    entry.keys = 0;
                    entry.used_memory_bytes = 0;
                }
            }
            entry.global = state;
            entry.checked_epoch = epoch;
        }
        self.prefix_stats.get_mut(bucket).unwrap()
    }

    #[inline]
    fn prefix_gen(&mut self, key: &[u8]) -> u64 {
        if !self.prefixes.any_invalidated() {
            return 0;
        }
        let epoch = self.prefixes.epoch();
        self.sync_prefix_slot(prefix_of(key), epoch).generation
    }

    pub fn prefix_stats(&self) -> &HashMap<Box<[u8]>, ShardPrefixEntry, RandomState> {
        &self.prefix_stats
    }

    pub fn sync_quota_prefix(&mut self, prefix: &[u8], state: Arc<PrefixState>) -> (u64, u64) {
        let epoch = self.prefixes.epoch();
        let g = state.generation();
        if let Some(entry) = self.prefix_stats.get_mut(prefix) {
            if g > entry.generation {
                entry.generation = g;
                entry.keys = 0;
                entry.used_memory_bytes = 0;
            }
            entry.global = Some(state);
            entry.checked_epoch = epoch;
            (entry.keys, entry.used_memory_bytes)
        } else {
            (0, 0)
        }
    }

    pub fn is_entry_invalidated(&mut self, i: usize) -> bool {
        if !self.prefixes.any_invalidated() {
            return false;
        }
        let gen_id = self.entry_gen.as_ref().map_or(0, |g| g[i]);
        let epoch = self.prefixes.epoch();
        let prefix: Box<[u8]> = prefix_of(self.entries[i].key()).into();
        let cur = self.sync_prefix_slot(&prefix, epoch).generation;
        gen_id < cur
    }

    pub fn is_object_invalidated(&mut self, i: usize) -> bool {
        if !self.prefixes.any_invalidated() {
            return false;
        }
        let gen_id = self.objects[i].generation;
        let epoch = self.prefixes.epoch();
        let prefix: Box<[u8]> = prefix_of(self.objects[i].key()).into();
        let cur = self.sync_prefix_slot(&prefix, epoch).generation;
        gen_id < cur
    }

    pub fn live_len(&mut self) -> usize {
        if !self.prefixes.any_invalidated() {
            return self.len();
        }
        let mut live = 0;
        for i in 0..self.entries.len() {
            if !self.is_entry_invalidated(i) {
                live += 1;
            }
        }
        for i in 0..self.objects.len() {
            if !self.is_object_invalidated(i) {
                live += 1;
            }
        }
        if !self.spilled.is_empty() {
            let keys: Vec<Box<[u8]>> = self.spilled.keys().cloned().collect();
            for k in keys {
                if !self.is_spilled_key_invalidated(&k) {
                    live += 1;
                }
            }
        }
        live
    }

    // --- SWR helpers ---

    pub fn set_swr(&mut self, key: &[u8], meta: SwrMeta) {
        self.swr_meta.insert(key.into(), meta);
    }

    pub fn clear_swr(&mut self, key: &[u8]) {
        if !self.swr_meta.is_empty() {
            self.swr_meta.remove(key);
        }
    }

    /// Evaluates SWR state and atomically claims the single refresh lease if within `[soft, hard)`.
    pub fn check_swr_and_grant_lease(&mut self, key: &[u8], now_ms: u64) -> SwrState {
        let Some(meta) = self.swr_meta.get_mut(key) else {
            return SwrState::Fresh;
        };
        if now_ms < meta.soft_expire_at {
            return SwrState::Fresh;
        }
        if now_ms >= meta.refresh_lease_until {
            meta.refresh_lease_until = now_ms.saturating_add(meta.lease_ms);
            SwrState::Refresh
        } else {
            SwrState::Stale
        }
    }

    // --- Tiered Storage helpers ---

    pub fn spill_store(&self) -> Option<&Arc<SpillStore>> {
        self.spill.as_ref()
    }

    pub fn has_spilled(&self) -> bool {
        !self.spilled.is_empty()
    }

    pub fn spilled_keys_snapshot(&self) -> Vec<Box<[u8]>> {
        self.spilled.keys().cloned().collect()
    }

    pub fn spilled_loc(&self, key: &[u8]) -> Option<&SpillLoc> {
        self.spilled.get(key)
    }

    fn is_spilled_key_invalidated(&mut self, key: &[u8]) -> bool {
        if !self.prefixes.any_invalidated() {
            return false;
        }
        let Some(gen_id) = self.spilled.get(key).map(|l| l.generation) else {
            return false;
        };
        let epoch = self.prefixes.epoch();
        let cur = self.sync_prefix_slot(prefix_of(key), epoch).generation;
        gen_id < cur
    }

    /// Checks whether `key` has a live (unexpired, non-invalidated) entry on disk.
    /// Removes stale/expired spilled entries lazily when encountered.
    pub fn lookup_spilled(&mut self, key: &[u8], now_ms: u64) -> bool {
        let Some(loc) = self.spilled.get(key) else {
            return false;
        };
        let expire_at = loc.expire_at;
        if expire_at != 0 && now_ms != 0 && expire_at <= now_ms {
            self.remove_spilled(key);
            self.stats.expired += 1;
            return false;
        }
        if self.is_spilled_key_invalidated(key) {
            self.remove_spilled(key);
            return false;
        }
        true
    }

    pub fn read_spilled_loc(&self, loc: &SpillLoc, key: &[u8]) -> Result<SpillRecord, String> {
        let spill = self
            .spill
            .as_ref()
            .ok_or_else(|| "spill store disabled".to_string())?;
        spill.read_record(loc, key)
    }

    pub fn touch_spilled(&mut self, key: &[u8], policy: Policy, clock: Clock) {
        let new_meta = match policy {
            Policy::AllKeysLfu => {
                let cur = self.spilled.get(key).map_or(0, |l| l.meta);
                let r = self.next_f64();
                let counter = lfu_incr(lfu_decayed(cur, clock), r);
                (lfu_minutes(clock) << 8) | counter
            }
            _ => clock.secs,
        };
        if let Some(loc) = self.spilled.get_mut(key) {
            loc.meta = new_meta;
        }
    }

    pub fn set_spilled_expire(&mut self, hash: u64, key: &[u8], at: u64) {
        self.snap_observe_spilled(hash, key);
        let Some(old) = self.spilled.get(key).map(|l| l.expire_at) else {
            return;
        };
        self.bump_key_version(key);
        match (old != 0, at != 0) {
            (false, true) => self.ttl_keys += 1,
            (true, false) => self.ttl_keys -= 1,
            _ => {}
        }
        if let Some(loc) = self.spilled.get_mut(key) {
            loc.expire_at = at;
        }
        if at != 0 && at != old {
            self.spilled_expiries.push(Reverse((at, key.into())));
        }
    }

    pub fn remove_spilled(&mut self, key: &[u8]) -> Option<SpillLoc> {
        let hash = self.hasher.hash_one(key);
        self.snap_observe_spilled(hash, key);
        let loc = self.spilled.remove(key)?;
        self.bump_key_version(key);
        if !self.swr_meta.is_empty() {
            self.swr_meta.remove(key);
        }
        self.remove_spilled_accounting(key, &loc);
        Some(loc)
    }

    fn remove_spilled_accounting(&mut self, key: &[u8], loc: &SpillLoc) {
        self.used = self.used.saturating_sub(loc.index_mem);
        self.prefix_on_sub(key, loc.generation, loc.index_mem);
        if loc.expire_at != 0 {
            self.ttl_keys = self.ttl_keys.saturating_sub(1);
        }
        if let Some(p) = loc.packed
            && p.dict != LZ4_DICT_ID
        {
            if let Some(usage) = self.spilled_dict_usage.get_mut(&p.dict) {
                usage.0 = usage.0.saturating_sub(1);
                usage.1 = usage.1.saturating_sub(u64::from(p.original_len));
                usage.2 = usage.2.saturating_sub(u64::from(loc.stored_len));
                if usage.0 == 0 {
                    self.spilled_dict_usage.remove(&p.dict);
                }
            }
            self.registry.dec_ref(
                p.dict,
                1,
                u64::from(p.original_len),
                u64::from(loc.stored_len),
            );
        }
        if let Some(spill) = &self.spill {
            spill.on_remove(loc.segment_id, loc.stored_len, loc.frame_bytes);
        }
    }

    /// Promotes a spilled entry back into RAM while preserving `swr_meta`, TTL, and Zstd dict refs.
    pub fn promote_spilled(
        &mut self,
        hash: u64,
        key: &[u8],
        rec: SpillRecord,
        clock: Clock,
    ) -> Option<usize> {
        let loc = self.spilled.remove(key)?;
        let entry = match loc.packed {
            Some(p) => Entry::new_packed(key, &rec.stored, loc.expire_at, loc.meta, p),
            None => Entry::new(key, &rec.stored, loc.expire_at, loc.meta),
        };
        // Insert into RAM *first* so any Zstd dict refcount stays >= 1 across the transition.
        let idx = self.insert_raw(hash, entry, clock.secs);
        self.remove_spilled_accounting(key, &loc);
        if let Some(spill) = &self.spill {
            spill
                .stats
                .promotions
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Some(idx)
    }

    fn spill_entry_at(&mut self, i: usize, hash: u64, written: SpillWritten) {
        self.snap_observe(hash, Some(i));
        let last = self.entries.len() - 1;
        self.forget_hot(i);
        for (index, _) in &mut self.hot_promoted {
            if *index == last {
                *index = i;
            }
        }
        match self.index.find_entry(hash, |&j| j as usize == i) {
            Ok(slot) => {
                slot.remove();
            }
            Err(_) => unreachable!("entry {i} missing from index"),
        }
        if i != last {
            let moved = self.hasher.hash_one(self.entries[last].key());
            if let Some(slot) = self.index.find_mut(moved, |&j| j as usize == last) {
                *slot = i as u32;
            }
        }
        let e = self.entries.swap_remove(i);
        if let Some(clocks) = &mut self.access_secs {
            clocks.swap_remove(i);
        }
        let gen_id = self
            .entry_gen
            .as_mut()
            .map_or(0, |gens| gens.swap_remove(i));
        if let Some(track) = self.snap.as_mut()
            && i < track.cursor
        {
            track.cursor = i;
        }
        if i < self.sweep_cursor {
            self.sweep_cursor = i;
        }

        let entry_mem = e.mem_usage();
        let index_mem = SPILL_INDEX_OVERHEAD + e.key().len();
        self.used = self.used.saturating_sub(entry_mem) + index_mem;

        if let Some(p) = e.packed() {
            let orig = u64::from(p.original_len);
            let stored = e.stored().len() as u64;
            self.pack.keys = self.pack.keys.saturating_sub(1);
            if p.dict == LZ4_DICT_ID {
                self.pack.lz4_keys = self.pack.lz4_keys.saturating_sub(1);
            } else {
                self.pack.zstd_keys = self.pack.zstd_keys.saturating_sub(1);
                if let Some(usage) = self.dict_usage.get_mut(&p.dict) {
                    usage.0 = usage.0.saturating_sub(1);
                    usage.1 = usage.1.saturating_sub(orig);
                    usage.2 = usage.2.saturating_sub(stored);
                    if usage.0 == 0 {
                        self.dict_usage.remove(&p.dict);
                    }
                }
                let sp_usage = self.spilled_dict_usage.entry(p.dict).or_insert((0, 0, 0));
                sp_usage.0 += 1;
                sp_usage.1 += orig;
                sp_usage.2 += stored;
            }
            self.pack.original_bytes = self.pack.original_bytes.saturating_sub(orig);
            self.pack.stored_bytes = self.pack.stored_bytes.saturating_sub(stored);
        }

        let spilled_key = e.key().to_vec();
        self.prefix_on_adjust(&spilled_key, gen_id, entry_mem, index_mem);

        let expire_at = e.expire_at();
        let stored_len = e.stored().len() as u32;
        let key_box: Box<[u8]> = e.key().into();
        if expire_at != 0 {
            self.spilled_expiries
                .push(Reverse((expire_at, key_box.clone())));
        }
        self.spilled.insert(
            key_box,
            SpillLoc {
                segment_id: written.segment_id,
                offset: written.offset,
                frame_bytes: written.frame_bytes,
                stored_len,
                expire_at,
                meta: e.meta,
                packed: e.packed(),
                generation: gen_id,
                index_mem,
            },
        );
    }

    pub fn compact_spilled_segment(&mut self, target_seg_id: u64, budget: usize) -> usize {
        let Some(spill) = self.spill.clone() else {
            return 0;
        };
        let keys: Vec<(Box<[u8]>, SpillLoc)> = self
            .spilled
            .iter()
            .filter(|(_, loc)| loc.segment_id == target_seg_id)
            .take(budget)
            .map(|(k, l)| (k.clone(), l.clone()))
            .collect();
        let mut moved = 0;
        for (key, old_loc) in keys {
            let Ok(rec) = spill.read_record(&old_loc, &key) else {
                continue;
            };
            if let Ok(Some(written)) =
                spill.write_record(&key, &rec.stored, old_loc.expire_at, old_loc.packed)
            {
                if let Some(loc) = self.spilled.get_mut(&key) {
                    loc.segment_id = written.segment_id;
                    loc.offset = written.offset;
                    loc.frame_bytes = written.frame_bytes;
                }
                spill.on_remove(old_loc.segment_id, old_loc.stored_len, old_loc.frame_bytes);
                spill
                    .stats
                    .compactions
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                moved += 1;
            }
        }
        moved
    }

    pub fn random_spilled_key(&mut self) -> Option<Box<[u8]>> {
        if self.spilled.is_empty() {
            return None;
        }
        let target = (self.next_u64() % self.spilled.len() as u64) as usize;
        self.spilled.keys().nth(target).cloned()
    }

    #[inline]
    pub fn record_prefix_hit(&mut self, key: &[u8]) {
        let prefix = prefix_of(key);
        if let Some(st) = self.prefix_stats.get_mut(prefix) {
            st.hits += 1;
            return;
        }
        self.prefix_slot_slow(prefix).hits += 1;
    }

    #[inline]
    pub fn record_prefix_miss(&mut self, key: &[u8]) {
        let prefix = prefix_of(key);
        if let Some(st) = self.prefix_stats.get_mut(prefix) {
            st.misses += 1;
            return;
        }
        self.prefix_slot_slow(prefix).misses += 1;
    }

    #[inline]
    fn record_prefix_evicted(&mut self, key: &[u8]) {
        self.prefix_slot_mut(key).evicted += 1;
    }

    #[inline]
    fn prefix_on_add(&mut self, key: &[u8], gen_id: u64, mem: usize) {
        let epoch = self.prefixes.epoch();
        let prefix = prefix_of(key);
        if let Some(st) = self.prefix_stats.get_mut(prefix)
            && st.checked_epoch == epoch
        {
            if st.generation == gen_id {
                st.keys += 1;
                st.used_memory_bytes += mem as u64;
                if let Some(state) = &st.global
                    && state.maxmemory.load(std::sync::atomic::Ordering::Relaxed) > 0
                {
                    state.on_add(gen_id, mem, self.prefixes.any_invalidated());
                }
            }
            return;
        }
        let any_inv = self.prefixes.any_invalidated();
        let st = self.sync_prefix_slot(prefix, epoch);
        if st.generation == gen_id {
            st.keys += 1;
            st.used_memory_bytes += mem as u64;
            if let Some(state) = &st.global
                && state.maxmemory.load(std::sync::atomic::Ordering::Relaxed) > 0
            {
                state.on_add(gen_id, mem, any_inv);
            }
        }
    }

    #[inline]
    fn prefix_on_sub(&mut self, key: &[u8], gen_id: u64, mem: usize) {
        let epoch = self.prefixes.epoch();
        let prefix = prefix_of(key);
        if let Some(st) = self.prefix_stats.get_mut(prefix)
            && st.checked_epoch == epoch
        {
            if st.generation == gen_id {
                st.keys = st.keys.saturating_sub(1);
                st.used_memory_bytes = st.used_memory_bytes.saturating_sub(mem as u64);
                if let Some(state) = &st.global
                    && state.maxmemory.load(std::sync::atomic::Ordering::Relaxed) > 0
                {
                    state.on_sub(gen_id, mem, self.prefixes.any_invalidated());
                }
            }
            return;
        }
        let any_inv = self.prefixes.any_invalidated();
        let st = self.sync_prefix_slot(prefix, epoch);
        if st.generation == gen_id {
            st.keys = st.keys.saturating_sub(1);
            st.used_memory_bytes = st.used_memory_bytes.saturating_sub(mem as u64);
            if let Some(state) = &st.global
                && state.maxmemory.load(std::sync::atomic::Ordering::Relaxed) > 0
            {
                state.on_sub(gen_id, mem, any_inv);
            }
        }
    }

    #[inline]
    fn prefix_on_adjust(&mut self, key: &[u8], gen_id: u64, before: usize, after: usize) {
        if before == after {
            return;
        }
        let epoch = self.prefixes.epoch();
        let prefix = prefix_of(key);
        if let Some(st) = self.prefix_stats.get_mut(prefix)
            && st.checked_epoch == epoch
        {
            if st.generation == gen_id {
                if after >= before {
                    st.used_memory_bytes += (after - before) as u64;
                } else {
                    st.used_memory_bytes =
                        st.used_memory_bytes.saturating_sub((before - after) as u64);
                }
                if let Some(state) = &st.global
                    && state.maxmemory.load(std::sync::atomic::Ordering::Relaxed) > 0
                {
                    state.on_adjust(gen_id, before, after, self.prefixes.any_invalidated());
                }
            }
            return;
        }
        let any_inv = self.prefixes.any_invalidated();
        let st = self.sync_prefix_slot(prefix, epoch);
        if st.generation == gen_id {
            if after >= before {
                st.used_memory_bytes += (after - before) as u64;
            } else {
                st.used_memory_bytes = st.used_memory_bytes.saturating_sub((before - after) as u64);
            }
            if let Some(state) = &st.global
                && state.maxmemory.load(std::sync::atomic::Ordering::Relaxed) > 0
            {
                state.on_adjust(gen_id, before, after, any_inv);
            }
        }
    }

    pub fn tracks_access(&self) -> bool {
        self.access_secs.is_some()
    }

    pub fn enable_access_tracking(&mut self, now_secs: u32) {
        if self.access_secs.is_none() {
            let mut clocks = Chunked::default();
            for _ in 0..self.entries.len() {
                clocks.push(now_secs);
            }
            self.access_secs = Some(clocks);
        }
    }

    pub fn access_clock_bytes(&self) -> usize {
        self.access_secs
            .as_ref()
            .map_or(0, |c| c.len() * std::mem::size_of::<u32>())
    }

    pub fn last_access_secs(&self, i: usize) -> u32 {
        self.access_secs
            .as_ref()
            .expect("CrabPack access tracking enabled")[i]
    }

    pub fn record_access(&mut self, i: usize, now_secs: u32) {
        if let Some(clocks) = &mut self.access_secs {
            clocks[i] = now_secs;
        }
    }

    pub fn ttl_keys(&self) -> usize {
        self.ttl_keys
    }

    pub fn pack_stats(&self) -> PackStats {
        self.pack
    }

    pub fn pack_metadata_bytes(&self) -> usize {
        self.access_clock_bytes()
            + self.hot_promoted.capacity() * std::mem::size_of::<(usize, usize)>()
            + self.dict_usage.capacity() * std::mem::size_of::<(u32, (usize, u64, u64))>()
    }

    pub fn has_retired_dicts(&self, codec: &super::compress::Codec) -> bool {
        self.dict_usage
            .keys()
            .any(|&dict| codec.is_dict_retired(dict))
    }

    pub fn current_lfu(&self, i: usize, policy: Policy, clock: Clock) -> u8 {
        match policy {
            Policy::AllKeysLfu => lfu_decayed(self.entries[i].meta, clock) as u8,
            _ => LFU_INIT_VAL as u8,
        }
    }

    /// Counts an entry entering the shard (memory and compression stats).
    fn track_add(&mut self, e: &Entry, gen_id: u64) {
        self.account(Footprint::of(e), true);
        let mem = e.mem_usage();
        self.prefix_on_add(e.key(), gen_id, mem);
    }

    /// Counts an entry leaving the shard.
    fn track_sub(&mut self, e: &Entry, gen_id: u64) {
        self.account(Footprint::of(e), false);
        let mem = e.mem_usage();
        self.prefix_on_sub(e.key(), gen_id, mem);
    }

    fn account(&mut self, f: Footprint, add: bool) {
        if add {
            self.used += f.mem;
        } else {
            self.used -= f.mem;
        }
        if let Some((dict, original, stored)) = f.packed {
            if add {
                self.pack.keys += 1;
                if dict == LZ4_DICT_ID {
                    self.pack.lz4_keys += 1;
                } else {
                    self.pack.zstd_keys += 1;
                    let usage = self.dict_usage.entry(dict).or_insert((0, 0, 0));
                    usage.0 += 1;
                    usage.1 += original;
                    usage.2 += stored;
                    self.registry.inc_ref(dict, 1, original, stored);
                }
                self.pack.original_bytes += original;
                self.pack.stored_bytes += stored;
            } else {
                self.pack.keys -= 1;
                if dict == LZ4_DICT_ID {
                    self.pack.lz4_keys -= 1;
                } else {
                    self.pack.zstd_keys -= 1;
                    if let Some(usage) = self.dict_usage.get_mut(&dict) {
                        usage.0 = usage.0.saturating_sub(1);
                        usage.1 = usage.1.saturating_sub(original);
                        usage.2 = usage.2.saturating_sub(stored);
                        if usage.0 == 0 {
                            self.dict_usage.remove(&dict);
                        }
                    }
                    self.registry.dec_ref(dict, 1, original, stored);
                }
                self.pack.original_bytes -= original;
                self.pack.stored_bytes -= stored;
            }
        }
    }

    pub fn entries(&self) -> &Chunked<Entry> {
        &self.entries
    }

    pub fn entry(&self, i: usize) -> &Entry {
        &self.entries[i]
    }

    fn find(&self, hash: u64, key: &[u8]) -> Option<usize> {
        let entries = &self.entries;
        self.index
            .find(hash, |&i| entries[i as usize].key() == key)
            .map(|&i| i as usize)
    }

    /// Index of the live entry for `key`. An expired or prefix-invalidated entry is deleted and reported as missing.
    pub fn lookup(&mut self, hash: u64, key: &[u8], now_ms: u64) -> Option<usize> {
        let i = self.find(hash, key)?;
        if self.entries[i].is_expired(now_ms) {
            self.remove_at(i, hash);
            self.stats.expired += 1;
            return None;
        }
        if self.is_entry_invalidated(i) {
            self.remove_at(i, hash);
            return None;
        }
        Some(i)
    }

    /// Records a read access for hit/miss stats and eviction metadata.
    pub fn touch(&mut self, i: usize, policy: Policy, clock: Clock) {
        self.record_access(i, clock.secs);
        let meta = self.entries[i].meta;
        self.entries[i].meta = match policy {
            Policy::AllKeysLfu => {
                let r = self.next_f64();
                let counter = lfu_incr(lfu_decayed(meta, clock), r);
                (lfu_minutes(clock) << 8) | counter
            }
            _ => clock.secs,
        };
    }

    /// Inserts an entry whose key is known to be absent. Returns its index.
    pub fn insert(&mut self, hash: u64, entry: Entry, now_secs: u32) -> usize {
        self.bump_key_version(entry.key());
        self.insert_raw(hash, entry, now_secs)
    }

    fn insert_raw(&mut self, hash: u64, entry: Entry, now_secs: u32) -> usize {
        self.snap_observe(hash, None);
        if self.prefixes.any_invalidated() {
            self.enable_gen_tracking();
        }
        let gen_id = self.prefix_gen(entry.key());
        let i = self.entries.len();
        let expire_at = entry.expire_at();
        self.track_add(&entry, gen_id);
        self.entries.push(entry);
        if let Some(clocks) = &mut self.access_secs {
            clocks.push(now_secs);
        }
        if let Some(gens) = &mut self.entry_gen {
            gens.push(gen_id);
        }
        let (entries, hasher) = (&self.entries, &self.hasher);
        self.index.insert_unique(hash, i as u32, |&j| {
            hasher.hash_one(entries[j as usize].key())
        });
        if expire_at != 0 {
            self.ttl_keys += 1;
            self.push_expiry(expire_at, hash);
        }
        i
    }

    /// Replaces entry `i` (same key) with a prebuilt entry, so the allocation can happen outside the lock.
    pub fn replace(&mut self, i: usize, hash: u64, entry: Entry) -> Entry {
        self.bump_key_version(entry.key());
        self.replace_internal(i, hash, entry)
    }

    fn replace_internal(&mut self, i: usize, hash: u64, entry: Entry) -> Entry {
        self.snap_observe(hash, Some(i));
        self.forget_hot(i);
        if !self.swr_meta.is_empty() {
            self.swr_meta.remove(entry.key());
        }
        if self.prefixes.any_invalidated() {
            self.enable_gen_tracking();
        }
        let old_gen = self.entry_gen.as_ref().map_or(0, |g| g[i]);
        let new_gen = self.prefix_gen(entry.key());
        let (old_at, new_at) = (self.entries[i].expire_at(), entry.expire_at());
        match (old_at != 0, new_at != 0) {
            (false, true) => self.ttl_keys += 1,
            (true, false) => self.ttl_keys -= 1,
            _ => {}
        }
        let new_f = Footprint::of(&entry);
        let old = std::mem::replace(&mut self.entries[i], entry);
        let old_f = Footprint::of(&old);
        self.account(new_f, true);
        self.account(old_f, false);
        if let Some(gens) = &mut self.entry_gen {
            gens[i] = new_gen;
        }
        if old_gen == new_gen {
            if old_f.mem != new_f.mem {
                let mut pbuf = [0u8; 32];
                let plen = {
                    let p = prefix_of(old.key());
                    let n = p.len().min(32);
                    pbuf[..n].copy_from_slice(&p[..n]);
                    n
                };
                self.prefix_on_adjust(&pbuf[..plen], new_gen, old_f.mem, new_f.mem);
            }
        } else {
            self.prefix_on_add(old.key(), new_gen, new_f.mem);
            self.prefix_on_sub(old.key(), old_gen, old_f.mem);
        }
        if new_at != 0 && new_at != old_at {
            self.push_expiry(new_at, hash);
        }
        old
    }

    pub fn set_value(&mut self, i: usize, value: &[u8], now_secs: u32) {
        Self::bump_version_fields(
            &self.watch_state,
            &mut self.seen_watch_epoch,
            &mut self.key_versions,
            self.entries[i].key(),
        );
        self.set_value_internal(i, value, now_secs);
    }

    fn set_value_internal(&mut self, i: usize, value: &[u8], now_secs: u32) {
        let hash = self.hasher.hash_one(self.entries[i].key());
        self.snap_observe(hash, Some(i));
        self.forget_hot(i);
        if !self.swr_meta.is_empty() {
            self.swr_meta.remove(self.entries[i].key());
        }
        self.record_access(i, now_secs);
        let before_mem = self.entries[i].mem_usage();
        let before = Footprint::of(&self.entries[i]);
        self.entries[i].set_value(value);
        let after = Footprint::of(&self.entries[i]);
        let after_mem = self.entries[i].mem_usage();
        self.account(before, false);
        self.account(after, true);
        let gen_id = self.entry_gen.as_ref().map_or(0, |g| g[i]);
        let key_prefix: [u8; 32];
        let plen;
        {
            let p = prefix_of(self.entries[i].key());
            plen = p.len().min(32);
            let mut buf = [0u8; 32];
            buf[..plen].copy_from_slice(&p[..plen]);
            key_prefix = buf;
        }
        self.prefix_on_adjust(&key_prefix[..plen], gen_id, before_mem, after_mem);
    }

    /// Sets (`at > 0`) or clears (`at == 0`) the expiry of entry `i`.
    pub fn set_expire(&mut self, i: usize, hash: u64, at: u64) {
        Self::bump_version_fields(
            &self.watch_state,
            &mut self.seen_watch_epoch,
            &mut self.key_versions,
            self.entries[i].key(),
        );
        self.snap_observe(hash, Some(i));
        let old = self.entries[i].expire_at();
        match (old != 0, at != 0) {
            (false, true) => self.ttl_keys += 1,
            (true, false) => self.ttl_keys -= 1,
            _ => {}
        }
        // Adding or removing an expiry changes the allocation size.
        // Account `after` before `before` so a packed entry never transiently drops its dictionary refcount to 0.
        let before = Footprint::of(&self.entries[i]);
        self.entries[i].set_expire_at(at);
        let after = Footprint::of(&self.entries[i]);
        self.account(after, true);
        self.account(before, false);
        let gen_id = self.entry_gen.as_ref().map_or(0, |g| g[i]);
        let mut pbuf = [0u8; 32];
        let plen = {
            let p = prefix_of(self.entries[i].key());
            pbuf[..p.len()].copy_from_slice(p);
            p.len()
        };
        self.prefix_on_adjust(&pbuf[..plen], gen_id, before.mem, after.mem);
        if let Some((_, bytes)) = self.hot_promoted.iter_mut().find(|(index, _)| *index == i) {
            *bytes = after.mem;
        }
        if at != 0 && at != old {
            self.push_expiry(at, hash);
        }
    }

    pub fn remove_at(&mut self, i: usize, hash: u64) -> Entry {
        self.snap_observe(hash, Some(i));
        let last = self.entries.len() - 1;
        self.forget_hot(i);
        for (index, _) in &mut self.hot_promoted {
            if *index == last {
                *index = i;
            }
        }
        match self.index.find_entry(hash, |&j| j as usize == i) {
            Ok(slot) => {
                slot.remove();
            }
            Err(_) => unreachable!("entry {i} missing from index"),
        }
        if i != last {
            let moved = self.hasher.hash_one(self.entries[last].key());
            if let Some(slot) = self.index.find_mut(moved, |&j| j as usize == last) {
                *slot = i as u32;
            }
        }
        let e = self.entries.swap_remove(i);
        self.bump_key_version(e.key());
        if !self.swr_meta.is_empty() {
            self.swr_meta.remove(e.key());
        }
        if let Some(clocks) = &mut self.access_secs {
            clocks.swap_remove(i);
        }
        let gen_id = self
            .entry_gen
            .as_mut()
            .map_or(0, |gens| gens.swap_remove(i));
        self.track_sub(&e, gen_id);
        if e.expire_at() != 0 {
            self.ttl_keys -= 1;
        }
        if let Some(track) = self.snap.as_mut()
            && i < track.cursor
        {
            track.cursor = i;
        }
        if i < self.sweep_cursor {
            self.sweep_cursor = i;
        }
        e
    }

    pub fn hash_of(&self, key: &[u8]) -> u64 {
        self.hasher.hash_one(key)
    }

    pub fn clear(&mut self) {
        drop(self.clear_deferred());
    }

    /// Empties the shard under the caller's lock and hands back the big allocations (entries, objects and the
    /// index tables) instead of freeing them here, so the caller can free them after unlocking, or on another thread.
    /// Every counter is reset before returning.
    pub fn clear_deferred(&mut self) -> ShardGarbage {
        if self.snap.is_some() {
            let n = self.entries.len();
            for i in 0..n {
                let hash = self.hasher.hash_one(self.entries[i].key());
                self.snap_observe(hash, Some(i));
            }
            let n = self.objects.len();
            for i in 0..n {
                let hash = self.hasher.hash_one(self.objects[i].key());
                self.snap_observe_object(hash, Some(i));
            }
        }
        for st in self.prefix_stats.values_mut() {
            st.keys = 0;
            st.used_memory_bytes = 0;
        }
        for (dict, (keys, orig, stored)) in self.dict_usage.drain() {
            self.registry.dec_ref(dict, keys, orig, stored);
        }
        for (_key, loc) in self.spilled.drain() {
            if let Some(spill) = &self.spill {
                spill.on_remove(loc.segment_id, loc.stored_len, loc.frame_bytes);
            }
        }
        for (dict, (keys, orig, stored)) in self.spilled_dict_usage.drain() {
            self.registry.dec_ref(dict, keys, orig, stored);
        }
        self.swr_meta.clear();
        self.spilled_expiries = BinaryHeap::new();
        self.hot_promoted = Vec::new();
        let garbage = ShardGarbage {
            entries: std::mem::take(&mut self.entries),
            objects: std::mem::take(&mut self.objects),
            index: std::mem::take(&mut self.index),
            object_index: std::mem::take(&mut self.object_index),
            expiries: std::mem::take(&mut self.expiries),
        };
        if let Some(clocks) = &mut self.access_secs {
            clocks.clear();
        }
        if let Some(gens) = &mut self.entry_gen {
            gens.clear();
        }
        self.ttl_keys = 0;
        self.used = 0;
        self.sweep_cursor = 0;
        self.sweep_obj_cursor = 0;
        self.pack = PackStats::default();
        self.version_epoch = self.version_epoch.wrapping_add(1);
        self.key_versions.clear();
        garbage
    }

    /// Replaces entry `i` with its compressed form if it still holds `key` with the expected value/packed state.
    /// The compressor works outside the lock, so the entry may have changed or moved; the
    /// current expiry and eviction metadata are kept.
    pub fn pack_at(
        &mut self,
        candidate: &PackCandidate,
        compressed: &[u8],
        clock: Clock,
        min_idle: u32,
    ) -> bool {
        let i = candidate.index;
        let Some(e) = self.entries.get(i) else {
            return false;
        };
        // Accesses and identical writes are relevant even when the contents match.
        let last_access = self.last_access_secs(i);
        if last_access != candidate.access_secs
            || clock.secs < last_access
            || clock.secs - last_access < min_idle
            || e.is_expired(clock.ms)
            || e.key() != candidate.key
            || e.packed() != candidate.source_packed
            || e.stored() != candidate.value.as_slice()
        {
            return false;
        }
        let original_len = candidate
            .source_packed
            .map_or(candidate.value.len() as u32, |p| p.original_len);
        let packed = Entry::new_packed(
            &candidate.key,
            compressed,
            e.expire_at(),
            e.meta,
            Packed {
                dict: candidate.dict,
                original_len,
            },
        );
        let hash = self.hash_of(&candidate.key);
        self.replace_internal(i, hash, packed);
        true
    }

    /// Defers background packer evaluation of `candidate` until `until_secs` if the entry is unchanged.
    pub fn defer_pack_at(&mut self, candidate: &PackCandidate, until_secs: u32) {
        let i = candidate.index;
        let Some(e) = self.entries.get(i) else {
            return;
        };
        if self.last_access_secs(i) == candidate.access_secs
            && e.key() == candidate.key
            && e.packed() == candidate.source_packed
            && e.stored() == candidate.value.as_slice()
        {
            self.record_access(i, until_secs);
        }
    }

    /// Restores a retired-dictionary entry to plain form when recompression is no longer profitable,
    /// allowing the retired dictionary slot to be reclaimed once all its references drain.
    pub fn unpack_retired_at(
        &mut self,
        candidate: &PackCandidate,
        plain: &[u8],
        clock: Clock,
    ) -> bool {
        let i = candidate.index;
        let Some(e) = self.entries.get(i) else {
            return false;
        };
        if candidate.source_packed.is_none()
            || self.last_access_secs(i) != candidate.access_secs
            || e.is_expired(clock.ms)
            || e.key() != candidate.key
            || e.packed() != candidate.source_packed
            || e.stored() != candidate.value.as_slice()
        {
            return false;
        }
        let unpacked = Entry::new(&candidate.key, plain, e.expire_at(), e.meta);
        let hash = self.hash_of(&candidate.key);
        self.replace_internal(i, hash, unpacked);
        self.record_access(i, clock.secs.saturating_add(60));
        true
    }

    pub fn random_index(&mut self) -> Option<usize> {
        if self.entries.is_empty() {
            None
        } else {
            Some((self.next_u64() % self.entries.len() as u64) as usize)
        }
    }

    /// Deletes up to `budget` keys whose deadline has passed. Returns the number of heap items processed.
    pub fn active_expire(&mut self, now_ms: u64, budget: usize) -> usize {
        let mut processed = 0;
        while processed < budget {
            match self.expiries.peek() {
                Some(Reverse((t, _))) if *t <= now_ms => {}
                _ => break,
            }
            let Reverse((t, h)) = self.expiries.pop().unwrap();
            let entries = &self.entries;
            if let Some(&i) = self
                .index
                .find(h, |&j| entries[j as usize].expire_at() == t)
            {
                self.remove_at(i as usize, h);
                self.stats.expired += 1;
            } else {
                let objects = &self.objects;
                if let Some(&i) = self
                    .object_index
                    .find(h, |&j| objects[j as usize].expire_at == t)
                {
                    self.remove_object_at(i as usize, h);
                    self.stats.expired += 1;
                }
            }
            processed += 1;
        }
        while processed < budget {
            match self.spilled_expiries.peek() {
                Some(Reverse((t, _))) if *t <= now_ms => {}
                _ => break,
            }
            let Reverse((t, key)) = self.spilled_expiries.pop().unwrap();
            if self.spilled.get(&key).is_some_and(|l| l.expire_at == t) {
                self.remove_spilled(&key);
                self.stats.expired += 1;
            }
            processed += 1;
        }
        processed
    }

    /// Cooperatively removes entries, objects, and spilled entries whose prefix generation is behind
    /// the current one. Returns true if at least one stale entry was removed.
    pub fn sweep_invalidated(&mut self, budget: usize) -> bool {
        if !self.prefixes.any_invalidated() {
            return false;
        }
        let mut scanned = 0;
        let mut removed = 0;
        while scanned < budget {
            if self.sweep_cursor < self.entries.len() {
                scanned += 1;
                if self.is_entry_invalidated(self.sweep_cursor) {
                    let h = self.hash_of(self.entries[self.sweep_cursor].key());
                    self.remove_at(self.sweep_cursor, h);
                    removed += 1;
                } else {
                    self.sweep_cursor += 1;
                }
            } else if self.sweep_obj_cursor < self.objects.len() {
                scanned += 1;
                if self.is_object_invalidated(self.sweep_obj_cursor) {
                    let h = self.hash_of(self.objects[self.sweep_obj_cursor].key());
                    self.remove_object_at(self.sweep_obj_cursor, h);
                    removed += 1;
                } else {
                    self.sweep_obj_cursor += 1;
                }
            } else {
                self.sweep_cursor = 0;
                self.sweep_obj_cursor = 0;
                break;
            }
        }
        if !self.spilled.is_empty() && scanned < budget {
            let candidates: Vec<Box<[u8]>> = self
                .spilled
                .keys()
                .take(budget - scanned)
                .cloned()
                .collect();
            for key in candidates {
                if self.is_spilled_key_invalidated(&key) {
                    self.remove_spilled(&key);
                    removed += 1;
                }
            }
        }
        removed > 0
    }

    /// Evicts one entry chosen among `samples` random candidates. Returns false if the shard is empty.
    pub fn evict_one(&mut self, policy: Policy, samples: usize, clock: Clock) -> bool {
        let n_strings = self.entries.len();
        let n_objects = self.objects.len();
        let total = n_strings + n_objects;
        if total == 0 {
            return false;
        }
        let mut victim = 0;
        let mut victim_object = false;
        let mut best = u64::MAX;
        for _ in 0..samples.max(1) {
            let pick = (self.next_u64() % total as u64) as usize;
            let (object, i, meta) = if pick < n_strings {
                (false, pick, self.entries[pick].meta)
            } else {
                let i = pick - n_strings;
                (true, i, self.objects[i].meta)
            };
            let score = match policy {
                Policy::AllKeysLfu => lfu_decayed(meta, clock) as u64,
                Policy::AllKeysLru => meta as u64,
                _ => 0,
            };
            if score < best {
                best = score;
                victim = i;
                victim_object = object;
            }
        }
        let mut pbuf = [0u8; 32];
        let plen = {
            let k = if victim_object {
                self.objects[victim].key()
            } else {
                self.entries[victim].key()
            };
            let p = prefix_of(k);
            pbuf[..p.len()].copy_from_slice(p);
            p.len()
        };
        let was_live = if victim_object {
            !self.is_object_invalidated(victim)
        } else {
            !self.is_entry_invalidated(victim)
        };
        if victim_object {
            let h = self.hash_of(self.objects[victim].key());
            self.remove_object_at(victim, h);
        } else {
            let h = self.hash_of(self.entries[victim].key());
            if let Some(spill) = self.spill.clone()
                && !self.entries[victim].is_expired(clock.ms)
                && !self.is_entry_invalidated(victim)
                && let Ok(Some(written)) = spill.write_record(
                    self.entries[victim].key(),
                    self.entries[victim].stored(),
                    self.entries[victim].expire_at(),
                    self.entries[victim].packed(),
                )
            {
                self.spill_entry_at(victim, h, written);
                return true;
            }
            self.remove_at(victim, h);
        }
        if was_live {
            self.record_prefix_evicted(&pbuf[..plen]);
        }
        self.stats.evicted += 1;
        true
    }

    /// Evicts one live key belonging strictly to `prefix`, leaving all other prefixes untouched.
    pub fn evict_one_prefix(
        &mut self,
        prefix: &[u8],
        policy: Policy,
        samples: usize,
        clock: Clock,
    ) -> bool {
        let n_strings = self.entries.len();
        let n_objects = self.objects.len();
        let total = n_strings + n_objects;
        if total == 0 {
            return false;
        }
        let target = samples.max(1);
        let mut victim: Option<(bool, usize, u64)> = None;
        let mut found = 0usize;
        for _ in 0..target * 4 {
            let pick = (self.next_u64() % total as u64) as usize;
            let (object, i, meta, key_match) = if pick < n_strings {
                let matches = prefix_of(self.entries[pick].key()) == prefix;
                (false, pick, self.entries[pick].meta, matches)
            } else {
                let i = pick - n_strings;
                let matches = prefix_of(self.objects[i].key()) == prefix;
                (true, i, self.objects[i].meta, matches)
            };
            if !key_match {
                continue;
            }
            let score = match policy {
                Policy::AllKeysLfu => lfu_decayed(meta, clock) as u64,
                Policy::AllKeysLru => meta as u64,
                _ => 0,
            };
            if victim.is_none_or(|(_, _, best)| score < best) {
                victim = Some((object, i, score));
            }
            found += 1;
            if found >= target {
                break;
            }
        }
        if victim.is_none() {
            let start = (self.next_u64() % total as u64) as usize;
            for step in 0..total {
                let pick = (start + step) % total;
                let (object, i, meta, key_match) = if pick < n_strings {
                    let matches = prefix_of(self.entries[pick].key()) == prefix;
                    (false, pick, self.entries[pick].meta, matches)
                } else {
                    let i = pick - n_strings;
                    let matches = prefix_of(self.objects[i].key()) == prefix;
                    (true, i, self.objects[i].meta, matches)
                };
                if !key_match {
                    continue;
                }
                let score = match policy {
                    Policy::AllKeysLfu => lfu_decayed(meta, clock) as u64,
                    Policy::AllKeysLru => meta as u64,
                    _ => 0,
                };
                if victim.is_none_or(|(_, _, best)| score < best) {
                    victim = Some((object, i, score));
                }
                found += 1;
                if found >= target {
                    break;
                }
            }
        }
        let Some((victim_object, idx, _)) = victim else {
            return false;
        };
        let was_live = if victim_object {
            !self.is_object_invalidated(idx)
        } else {
            !self.is_entry_invalidated(idx)
        };
        let mut pbuf = [0u8; 32];
        let plen = {
            let p = prefix_of(self.key_at(victim_object, idx));
            pbuf[..p.len()].copy_from_slice(p);
            p.len()
        };
        if victim_object {
            let h = self.hash_of(self.objects[idx].key());
            self.remove_object_at(idx, h);
        } else {
            let h = self.hash_of(self.entries[idx].key());
            self.remove_at(idx, h);
        }
        if was_live {
            self.record_prefix_evicted(&pbuf[..plen]);
        }
        self.stats.evicted += 1;
        true
    }

    fn key_at(&self, object: bool, i: usize) -> &[u8] {
        if object {
            self.objects[i].key()
        } else {
            self.entries[i].key()
        }
    }

    /// Returns memory to the allocator after large deletions.
    pub fn maintain(&mut self) {
        if !self.key_versions.is_empty() && (self.watch_state.load(Relaxed) & 0xFFFF_FFFF) == 0 {
            self.key_versions = HashMap::with_hasher(self.hasher.clone());
        }
        // Entry chunks are freed as the array shrinks; only the hash index keeps its peak capacity.
        let len = self.entries.len();
        if self.index.capacity() > 4 * len + 1024 {
            let (entries, hasher) = (&self.entries, &self.hasher);
            self.index
                .shrink_to(2 * len, |&j| hasher.hash_one(entries[j as usize].key()));
        }
    }

    fn push_expiry(&mut self, at: u64, hash: u64) {
        self.expiries.push(Reverse((at, hash)));
        if self.expiries.len() > 2 * self.ttl_keys + 1024 {
            let hasher = &self.hasher;
            let mut heap: BinaryHeap<_> = self
                .entries
                .iter()
                .filter(|e| e.expire_at() != 0)
                .map(|e| Reverse((e.expire_at(), hasher.hash_one(e.key()))))
                .collect();
            for o in &self.objects {
                if o.expire_at != 0 {
                    heap.push(Reverse((o.expire_at, hasher.hash_one(o.key()))));
                }
            }
            self.expiries = heap;
        }
    }

    pub fn discard_object(&mut self, hash: u64, key: &[u8]) {
        if let Some(i) = self.find_object(hash, key) {
            self.remove_object_at(i, hash);
        }
    }

    pub fn lookup_object(&mut self, hash: u64, key: &[u8], now_ms: u64) -> Option<usize> {
        let i = self.find_object(hash, key)?;
        if self.objects[i].expire_at != 0 && self.objects[i].expire_at <= now_ms {
            self.remove_object_at(i, hash);
            self.stats.expired += 1;
            return None;
        }
        if self.is_object_invalidated(i) {
            self.remove_object_at(i, hash);
            return None;
        }
        Some(i)
    }

    fn find_object(&self, hash: u64, key: &[u8]) -> Option<usize> {
        let objects = &self.objects;
        self.object_index
            .find(hash, |&i| objects[i as usize].key() == key)
            .map(|&i| i as usize)
    }

    pub fn value_kind(&mut self, hash: u64, key: &[u8], now_ms: u64) -> Option<&'static str> {
        if self.lookup(hash, key, now_ms).is_some() || self.lookup_spilled(key, now_ms) {
            return Some("string");
        }
        let i = self.lookup_object(hash, key, now_ms)?;
        Some(match self.objects[i].kind() {
            ObjKind::Hash => "hash",
            ObjKind::ZSet => "zset",
            ObjKind::List => "list",
            ObjKind::Set => "set",
            ObjKind::Stream => "stream",
        })
    }

    pub fn object_mem(&self, i: usize) -> usize {
        self.objects[i].mem()
    }

    pub fn object_expire_at(&self, i: usize) -> u64 {
        self.objects[i].expire_at
    }

    pub fn object_key(&self, i: usize) -> &[u8] {
        self.objects[i].key()
    }

    pub fn object_kind(&self, i: usize) -> ObjKind {
        self.objects[i].kind()
    }

    pub fn object_len(&self) -> usize {
        self.objects.len()
    }

    pub fn for_objects(&self, mut f: impl FnMut(&[u8], ObjKind, u64)) {
        for o in &self.objects {
            f(o.key(), o.kind(), o.expire_at);
        }
    }

    pub fn random_object_index(&mut self) -> Option<usize> {
        if self.objects.is_empty() {
            None
        } else {
            Some((self.next_u64() % self.objects.len() as u64) as usize)
        }
    }

    pub fn set_object_expire(&mut self, i: usize, hash: u64, at: u64) {
        Self::bump_version_fields(
            &self.watch_state,
            &mut self.seen_watch_epoch,
            &mut self.key_versions,
            self.objects[i].key(),
        );
        self.snap_observe_object(hash, Some(i));
        let old = self.objects[i].expire_at;
        match (old != 0, at != 0) {
            (false, true) => self.ttl_keys += 1,
            (true, false) => self.ttl_keys -= 1,
            _ => {}
        }
        self.objects[i].expire_at = at;
        if at != 0 && at != old {
            self.push_expiry(at, hash);
        }
    }

    pub fn take_key(&mut self, hash: u64, key: &[u8], now_ms: u64) -> Option<Held> {
        if let Some(i) = self.lookup(hash, key, now_ms) {
            return Some(Held::Str(self.remove_at(i, hash)));
        }
        if self.lookup_spilled(key, now_ms) {
            let loc = self.spilled.get(key)?.clone();
            if let Ok(rec) = self.read_spilled_loc(&loc, key) {
                let entry = match loc.packed {
                    Some(p) => Entry::new_packed(key, &rec.stored, loc.expire_at, loc.meta, p),
                    None => Entry::new(key, &rec.stored, loc.expire_at, loc.meta),
                };
                self.remove_spilled(key);
                return Some(Held::Str(entry));
            }
            return None;
        }
        let i = self.lookup_object(hash, key, now_ms)?;
        Some(Held::Obj(self.remove_object_at(i, hash)))
    }

    pub fn put_held(&mut self, hash: u64, held: Held, now_secs: u32) {
        match held {
            Held::Str(entry) => {
                self.insert(hash, entry, now_secs);
            }
            Held::Obj(object) => self.insert_object(hash, object),
        }
    }

    pub fn with_hash<T>(
        &mut self,
        hash: u64,
        key: &[u8],
        access: ObjAccess,
        f: impl FnOnce(&mut Object) -> T,
    ) -> Result<Option<T>, TypeMismatch> {
        self.with_kind(hash, key, access, ObjKind::Hash, f)
    }

    pub fn with_zset<T>(
        &mut self,
        hash: u64,
        key: &[u8],
        access: ObjAccess,
        f: impl FnOnce(&mut Object) -> T,
    ) -> Result<Option<T>, TypeMismatch> {
        self.with_kind(hash, key, access, ObjKind::ZSet, f)
    }

    pub fn with_list<T>(
        &mut self,
        hash: u64,
        key: &[u8],
        access: ObjAccess,
        f: impl FnOnce(&mut Object) -> T,
    ) -> Result<Option<T>, TypeMismatch> {
        self.with_kind(hash, key, access, ObjKind::List, f)
    }

    pub fn with_set<T>(
        &mut self,
        hash: u64,
        key: &[u8],
        access: ObjAccess,
        f: impl FnOnce(&mut Object) -> T,
    ) -> Result<Option<T>, TypeMismatch> {
        self.with_kind(hash, key, access, ObjKind::Set, f)
    }

    pub fn with_stream<T>(
        &mut self,
        hash: u64,
        key: &[u8],
        access: ObjAccess,
        f: impl FnOnce(&mut Object) -> T,
    ) -> Result<Option<T>, TypeMismatch> {
        self.with_kind(hash, key, access, ObjKind::Stream, f)
    }

    fn with_kind<T>(
        &mut self,
        hash: u64,
        key: &[u8],
        access: ObjAccess,
        kind: ObjKind,
        f: impl FnOnce(&mut Object) -> T,
    ) -> Result<Option<T>, TypeMismatch> {
        if self.lookup(hash, key, access.now_ms).is_some()
            || self.lookup_spilled(key, access.now_ms)
        {
            return Err(TypeMismatch);
        }
        if let Some(i) = self.find_object(hash, key) {
            let expired =
                self.objects[i].expire_at != 0 && self.objects[i].expire_at <= access.now_ms;
            let invalidated = self.is_object_invalidated(i);
            if expired || invalidated {
                self.remove_object_at(i, hash);
            } else if self.objects[i].kind() != kind {
                return Err(TypeMismatch);
            } else {
                self.snap_observe_object(hash, Some(i));
                self.bump_object(i, access.policy, access.clock);
                let before = self.objects[i].mem();
                let out = f(&mut self.objects[i]);
                let after = self.objects[i].mem();
                self.note_mem(before, after);
                let obj_gen = self.objects[i].generation;
                if before != after {
                    let mut pbuf = [0u8; 32];
                    let plen = {
                        let p = prefix_of(self.objects[i].key());
                        pbuf[..p.len()].copy_from_slice(p);
                        p.len()
                    };
                    self.prefix_on_adjust(&pbuf[..plen], obj_gen, before, after);
                }
                if self.objects[i].is_empty() {
                    self.remove_object_at(i, hash);
                }
                return Ok(Some(out));
            }
        }
        if !access.create {
            return Ok(None);
        }
        let mut obj = match kind {
            ObjKind::Hash => Object::new_hash(key, access.meta),
            ObjKind::ZSet => Object::new_zset(key, access.meta),
            ObjKind::List => Object::new_list(key, access.meta),
            ObjKind::Set => Object::new_set(key, access.meta),
            ObjKind::Stream => Object::new_stream(key, access.meta),
        };
        let out = f(&mut obj);
        if !obj.is_empty() {
            self.insert_object(hash, obj);
        }
        Ok(Some(out))
    }

    pub fn touch_object(&mut self, i: usize, policy: Policy, clock: Clock) {
        self.bump_object(i, policy, clock);
    }

    fn bump_object(&mut self, i: usize, policy: Policy, clock: Clock) {
        let meta = self.objects[i].meta;
        self.objects[i].meta = match policy {
            Policy::AllKeysLfu => {
                let r = self.next_f64();
                let counter = lfu_incr(lfu_decayed(meta, clock), r);
                (lfu_minutes(clock) << 8) | counter
            }
            _ => clock.secs,
        };
    }

    fn note_mem(&mut self, before: usize, after: usize) {
        if after >= before {
            self.used += after - before;
        } else {
            self.used -= before - after;
        }
    }

    fn insert_object(&mut self, hash: u64, mut obj: Object) {
        self.bump_key_version(obj.key());
        self.snap_observe_object(hash, None);
        let gen_id = self.prefix_gen(obj.key());
        obj.generation = gen_id;
        let expire_at = obj.expire_at;
        let mem = obj.mem();
        self.used += mem;
        let mut pbuf = [0u8; 32];
        let plen = {
            let p = prefix_of(obj.key());
            pbuf[..p.len()].copy_from_slice(p);
            p.len()
        };
        self.prefix_on_add(&pbuf[..plen], gen_id, mem);
        let i = self.objects.len();
        self.objects.push(obj);
        let (objects, hasher) = (&self.objects, &self.hasher);
        self.object_index.insert_unique(hash, i as u32, |&j| {
            hasher.hash_one(objects[j as usize].key())
        });
        if expire_at != 0 {
            self.ttl_keys += 1;
            self.push_expiry(expire_at, hash);
        }
    }

    pub fn remove_object_at(&mut self, i: usize, hash: u64) -> Object {
        self.snap_observe_object(hash, Some(i));
        let last = self.objects.len() - 1;
        match self.object_index.find_entry(hash, |&j| j as usize == i) {
            Ok(slot) => {
                slot.remove();
            }
            Err(_) => unreachable!("object {i} missing from index"),
        }
        if i != last {
            let moved = self.hasher.hash_one(self.objects[last].key());
            if let Some(slot) = self.object_index.find_mut(moved, |&j| j as usize == last) {
                *slot = i as u32;
            }
        }
        let obj = self.objects.swap_remove(i);
        self.bump_key_version(obj.key());
        self.used -= obj.mem();
        self.prefix_on_sub(obj.key(), obj.generation, obj.mem());
        if obj.expire_at != 0 {
            self.ttl_keys -= 1;
        }
        if let Some(track) = self.snap.as_mut()
            && i < track.obj_cursor
        {
            track.obj_cursor = i;
        }
        if i < self.sweep_obj_cursor {
            self.sweep_obj_cursor = i;
        }
        obj
    }

    fn next_u64(&mut self) -> u64 {
        // xorshift64*
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

impl Policy {
    /// Eviction metadata for a newly written entry.
    pub fn initial_meta(self, clock: Clock) -> u32 {
        match self {
            Policy::AllKeysLfu => (lfu_minutes(clock) << 8) | LFU_INIT_VAL,
            _ => clock.secs,
        }
    }
}

/// What an entry contributes to a shard's memory and compression counters.
#[derive(Clone, Copy)]
struct Footprint {
    mem: usize,
    /// `(dict_id, original_len, stored_len)` for packed entries.
    packed: Option<(u32, u64, u64)>,
}

impl Footprint {
    fn of(e: &Entry) -> Self {
        Self {
            mem: e.mem_usage(),
            packed: e
                .packed()
                .map(|p| (p.dict, p.original_len as u64, e.stored().len() as u64)),
        }
    }
}

fn lfu_minutes(clock: Clock) -> u32 {
    (clock.secs / 60) & 0xFFFF
}

/// LFU counter after applying time decay (Redis `LFUDecrAndReturn`).
fn lfu_decayed(meta: u32, clock: Clock) -> u32 {
    let ldt = meta >> 8;
    let counter = meta & 0xFF;
    let now = lfu_minutes(clock);
    let elapsed = if now >= ldt {
        now - ldt
    } else {
        65535 - ldt + now
    };
    counter.saturating_sub(elapsed / LFU_DECAY_MINUTES)
}

/// Logarithmic counter increment (Redis `LFULogIncr`).
fn lfu_incr(counter: u32, r: f64) -> u32 {
    if counter >= 255 {
        return 255;
    }
    let base = counter.saturating_sub(LFU_INIT_VAL) as f64;
    if r < 1.0 / (base * LFU_LOG_FACTOR + 1.0) {
        counter + 1
    } else {
        counter
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shard() -> Shard {
        Shard::new(RandomState::with_seeds(1, 2, 3, 4), 42)
    }

    fn clock(ms: u64) -> Clock {
        Clock {
            ms,
            secs: (ms / 1000) as u32,
        }
    }

    fn put(s: &mut Shard, k: &str, v: &str, exp: u64) {
        let h = s.hash_of(k.as_bytes());
        match s.lookup(h, k.as_bytes(), 0) {
            Some(i) => {
                s.set_value(i, v.as_bytes(), 0);
                s.set_expire(i, h, exp);
            }
            None => {
                s.insert(h, Entry::new(k.as_bytes(), v.as_bytes(), exp, 0), 0);
            }
        }
    }

    fn get(s: &mut Shard, k: &str, now: u64) -> Option<String> {
        let h = s.hash_of(k.as_bytes());
        s.lookup(h, k.as_bytes(), now)
            .map(|i| String::from_utf8(s.entry(i).plain().unwrap().to_vec()).unwrap())
    }

    #[test]
    fn insert_overwrite_remove_keep_index_consistent() {
        let mut s = shard();
        for i in 0..1000 {
            put(&mut s, &format!("k{i}"), &format!("v{i}"), 0);
        }
        put(&mut s, "k5", "new", 0);
        assert_eq!(get(&mut s, "k5", 0).as_deref(), Some("new"));
        // Remove every third key; swap_remove must keep the moved entries reachable.
        for i in (0..1000).step_by(3) {
            let k = format!("k{i}");
            let h = s.hash_of(k.as_bytes());
            let idx = s.lookup(h, k.as_bytes(), 0).unwrap();
            s.remove_at(idx, h);
        }
        for i in 0..1000 {
            let got = get(&mut s, &format!("k{i}"), 0);
            if i % 3 == 0 {
                assert_eq!(got, None);
            } else if i == 5 {
                assert_eq!(got.as_deref(), Some("new"));
            } else {
                assert_eq!(got, Some(format!("v{i}")));
            }
        }
        assert_eq!(s.len(), 666);
        let expected: usize = s.entries().iter().map(|e| e.mem_usage()).sum();
        assert_eq!(s.used(), expected);
    }

    #[test]
    fn lazy_and_active_expiry() {
        let mut s = shard();
        put(&mut s, "a", "1", 1000);
        put(&mut s, "b", "2", 2000);
        put(&mut s, "c", "3", 0);
        assert_eq!(s.ttl_keys(), 2);
        assert_eq!(get(&mut s, "a", 999).as_deref(), Some("1"));
        assert_eq!(get(&mut s, "a", 1000), None, "lazy expiry");
        assert_eq!(
            s.active_expire(1500, 100),
            1,
            "stale heap item for 'a' is skipped"
        );
        assert_eq!(s.len(), 2);
        s.active_expire(2000, 100);
        assert_eq!(s.len(), 1);
        assert_eq!(s.ttl_keys(), 0);
        assert_eq!(s.stats.expired, 2);
    }

    #[test]
    fn persist_leaves_stale_deadline_harmless() {
        let mut s = shard();
        put(&mut s, "a", "1", 1000);
        let h = s.hash_of(b"a");
        let i = s.lookup(h, b"a", 0).unwrap();
        s.set_expire(i, h, 0);
        s.active_expire(5000, 100);
        assert_eq!(get(&mut s, "a", 5000).as_deref(), Some("1"));
    }

    #[test]
    fn expiry_heap_is_compacted() {
        let mut s = shard();
        put(&mut s, "a", "1", 10);
        let h = s.hash_of(b"a");
        for t in 11..10_000 {
            let i = s.lookup(h, b"a", 0).unwrap();
            s.set_expire(i, h, t);
        }
        assert!(s.expiries.len() <= 2 * s.ttl_keys() + 1025);
    }

    #[test]
    fn lru_eviction_prefers_old_entries() {
        let mut s = shard();
        for i in 0..100 {
            let k = format!("k{i}");
            let h = s.hash_of(k.as_bytes());
            // Older keys get older clocks.
            s.insert(h, Entry::new(k.as_bytes(), b"v", 0, i), i);
        }
        let c = clock(1_000_000);
        let mut evicted_ages = 0u64;
        for _ in 0..50 {
            let before: Vec<u32> = s.entries().iter().map(|e| e.meta).collect();
            assert!(s.evict_one(Policy::AllKeysLru, 10, c));
            let after: std::collections::HashSet<u32> =
                s.entries().iter().map(|e| e.meta).collect();
            evicted_ages += before.iter().find(|m| !after.contains(m)).copied().unwrap() as u64;
        }
        // Sampling 10 should evict mostly from the older half (meta < 50); average well below 50.
        assert!(
            evicted_ages / 50 < 40,
            "avg evicted age {}",
            evicted_ages / 50
        );
        assert_eq!(s.stats.evicted, 50);
    }

    #[test]
    fn lfu_counter_grows_logarithmically_and_decays() {
        // Reference values from redis.conf for lfu-log-factor 10: 1K hits -> 18, 100K hits -> 142.
        let c = clock(0);
        let mut counter = LFU_INIT_VAL;
        let mut s = shard();
        for n in 1..=100_000 {
            counter = lfu_incr(counter, s.next_f64());
            if n == 1_000 {
                assert!((12..=24).contains(&counter), "1K hits: counter {counter}");
            }
        }
        assert!(
            (120..=165).contains(&counter),
            "100K hits: counter {counter}"
        );
        let meta = (lfu_minutes(c) << 8) | counter;
        assert_eq!(lfu_decayed(meta, clock(10 * 60_000)), counter - 10);
    }
    fn candidate(s: &Shard, index: usize) -> PackCandidate {
        let e = s.entry(index);
        PackCandidate {
            index,
            key: e.key().to_vec(),
            value: e.plain().unwrap().to_vec(),
            access_secs: s.last_access_secs(index),
            dict: 0,
            lfu: 5,
            source_packed: None,
        }
    }

    #[test]
    fn lfu_compression_idle_clock_has_second_precision_across_minute_boundary() {
        let mut s = shard();
        s.enable_access_tracking(58);
        let c = clock(58_000);
        let i = s.insert(
            s.hash_of(b"k"),
            Entry::new(b"k", &[b'x'; 100], 0, Policy::AllKeysLfu.initial_meta(c)),
            c.secs,
        );
        let old = candidate(&s, i);
        for secs in [59, 60, 62] {
            assert!(
                !s.pack_at(&old, b"packed", clock(secs * 1000), 5),
                "packed too early at {secs}"
            );
        }
        let lfu_meta = s.entry(i).meta;
        assert!(s.pack_at(&old, b"packed", clock(63_000), 5));
        assert_eq!(
            s.entry(i).meta,
            lfu_meta,
            "compression must preserve LFU counters"
        );
    }

    #[test]
    fn access_or_identical_write_after_snapshot_prevents_packing() {
        for read in [true, false] {
            let mut s = shard();
            s.enable_access_tracking(0);
            let i = s.insert(s.hash_of(b"k"), Entry::new(b"k", &[b'x'; 100], 0, 0), 0);
            let old = candidate(&s, i);
            if read {
                s.touch(i, Policy::AllKeysLfu, clock(10_000));
            } else {
                s.set_value(i, &[b'x'; 100], 10);
            }
            assert!(!s.pack_at(&old, b"packed", clock(10_000), 5));
            assert!(s.entry(i).plain().is_some());
        }
    }

    #[test]
    fn packing_revalidates_expiry_and_preserves_updated_ttl() {
        let mut s = shard();
        s.enable_access_tracking(0);
        let h = s.hash_of(b"k");
        let i = s.insert(h, Entry::new(b"k", &[b'x'; 100], 1001, 7), 0);
        let old = candidate(&s, i);
        assert!(!s.pack_at(&old, b"packed", clock(1001), 0));
        s.set_expire(i, h, 20_000);
        assert!(s.pack_at(&old, b"packed", clock(10_000), 5));
        assert_eq!((s.entry(i).expire_at(), s.entry(i).meta), (20_000, 7));
    }

    #[test]
    fn access_clocks_follow_swap_remove_and_clear_without_enlarging_entries() {
        let mut s = shard();
        s.enable_access_tracking(0);
        for i in 0..600 {
            let key = format!("k{i}");
            s.insert(
                s.hash_of(key.as_bytes()),
                Entry::new(key.as_bytes(), b"v", 0, 0),
                i,
            );
        }
        s.remove_at(0, s.hash_of(b"k0"));
        assert_eq!(s.last_access_secs(0), 599);
        assert_eq!(s.access_clock_bytes(), 599 * 4);
        assert_eq!(std::mem::size_of::<Entry>(), 16);
        s.clear();
        assert_eq!(s.access_clock_bytes(), 0);
        assert_eq!(s.used(), 0);
    }
}
