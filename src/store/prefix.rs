//! Global per-prefix metadata and sharded counter definitions.
//!
//! Hot-path counters (`keys`, `used_memory_bytes`, `hits`, `misses`, `evicted`) live inside each
//! `Shard` (`ShardPrefixEntry`) so concurrent I/O threads never contend on shared cache lines.
//! Global `PrefixRegistry` holds only control-plane metadata (`generation`, `invalidations`,
//! `maxmemory`, `policy`, and active quota byte totals).

use super::Policy;
use ahash::RandomState;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};

/// Maximum distinct key prefixes tracked automatically to prevent cardinality blowup.
pub const MAX_PREFIXES: usize = 4096;
/// Safety ceiling including explicitly configured or invalidated prefixes.
const EXPLICIT_CAP: usize = MAX_PREFIXES + 1024;
pub const OTHER_BUCKET: &[u8] = b"__other__";

fn sub_sat(atom: &AtomicU64, delta: u64) {
    let mut cur = atom.load(Relaxed);
    loop {
        let next = cur.saturating_sub(delta);
        match atom.compare_exchange_weak(cur, next, Relaxed, Relaxed) {
            Ok(_) => break,
            Err(actual) => cur = actual,
        }
    }
}

/// Shard-local prefix counters (protected by the shard's own mutex; zero cross-thread atomics).
#[derive(Default, Clone)]
pub struct ShardPrefixEntry {
    pub keys: u64,
    pub used_memory_bytes: u64,
    pub hits: u64,
    pub misses: u64,
    pub evicted: u64,
    pub generation: u64,
    pub checked_epoch: u64,
    pub global: Option<Arc<PrefixState>>,
}

pub struct PrefixState {
    pub name: Box<[u8]>,
    pub generation: AtomicU64,
    pub maxmemory: AtomicU64,
    pub policy: AtomicU8,
    pub keys: AtomicU64,
    pub used_memory_bytes: AtomicU64,
    pub hits: AtomicU64,
    pub misses: AtomicU64,
    pub evicted: AtomicU64,
    pub invalidations: AtomicU64,
    gen_lock: RwLock<()>,
}

impl PrefixState {
    fn new(name: &[u8]) -> Self {
        Self {
            name: name.into(),
            generation: AtomicU64::new(0),
            maxmemory: AtomicU64::new(0),
            policy: AtomicU8::new(Policy::AllKeysLru as u8),
            keys: AtomicU64::new(0),
            used_memory_bytes: AtomicU64::new(0),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            evicted: AtomicU64::new(0),
            invalidations: AtomicU64::new(0),
            gen_lock: RwLock::new(()),
        }
    }

    pub fn policy(&self) -> Policy {
        Policy::from_u8(self.policy.load(Relaxed))
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Acquire)
    }

    pub fn is_other(&self) -> bool {
        self.name.as_ref() == OTHER_BUCKET
    }

    pub fn reset_counts(&self) {
        self.keys.store(0, Relaxed);
        self.used_memory_bytes.store(0, Relaxed);
    }

    pub fn on_add(&self, gen_id: u64, mem: usize, any_invalidated: bool) {
        if !any_invalidated {
            self.keys.fetch_add(1, Relaxed);
            self.used_memory_bytes.fetch_add(mem as u64, Relaxed);
            return;
        }
        let _g = self.gen_lock.read();
        if self.generation.load(Acquire) == gen_id {
            self.keys.fetch_add(1, Relaxed);
            self.used_memory_bytes.fetch_add(mem as u64, Relaxed);
        }
    }

    pub fn on_sub(&self, gen_id: u64, mem: usize, any_invalidated: bool) {
        if !any_invalidated {
            sub_sat(&self.keys, 1);
            sub_sat(&self.used_memory_bytes, mem as u64);
            return;
        }
        let _g = self.gen_lock.read();
        if self.generation.load(Acquire) == gen_id {
            sub_sat(&self.keys, 1);
            sub_sat(&self.used_memory_bytes, mem as u64);
        }
    }

    pub fn on_adjust(&self, gen_id: u64, before: usize, after: usize, any_invalidated: bool) {
        if before == after {
            return;
        }
        if any_invalidated {
            let _g = self.gen_lock.read();
            if self.generation.load(Acquire) != gen_id {
                return;
            }
            self.apply_delta(before, after);
        } else {
            self.apply_delta(before, after);
        }
    }

    fn apply_delta(&self, before: usize, after: usize) {
        if after >= before {
            self.used_memory_bytes
                .fetch_add((after - before) as u64, Relaxed);
        } else {
            sub_sat(&self.used_memory_bytes, (before - after) as u64);
        }
    }

    fn bump_generation(&self, any_invalidated: &AtomicBool) -> u64 {
        let _g = self.gen_lock.write();
        let next = self.generation.fetch_add(1, AcqRel) + 1;
        self.keys.store(0, Relaxed);
        self.used_memory_bytes.store(0, Relaxed);
        self.invalidations.fetch_add(1, Relaxed);
        any_invalidated.store(true, Release);
        next
    }

    fn restore_generation(&self, gen_id: u64, any_invalidated: &AtomicBool) {
        if gen_id == 0 {
            return;
        }
        let _g = self.gen_lock.write();
        if gen_id > self.generation.load(Acquire) {
            self.generation.store(gen_id, Release);
            any_invalidated.store(true, Release);
        }
    }

    pub fn meta_snapshot(&self) -> PrefixSnapshot {
        PrefixSnapshot {
            name: self.name.to_vec(),
            keys: 0,
            used_memory_bytes: 0,
            hits: 0,
            misses: 0,
            evicted: 0,
            invalidations: self.invalidations.load(Relaxed),
            generation: self.generation.load(Acquire),
            maxmemory: self.maxmemory.load(Relaxed),
            policy: self.policy(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct PrefixSnapshot {
    pub name: Vec<u8>,
    pub keys: u64,
    pub used_memory_bytes: u64,
    pub hits: u64,
    pub misses: u64,
    pub evicted: u64,
    pub invalidations: u64,
    pub generation: u64,
    pub maxmemory: u64,
    pub policy: Policy,
}

pub struct PrefixRegistry {
    map: RwLock<HashMap<Box<[u8]>, Arc<PrefixState>, RandomState>>,
    other: Arc<PrefixState>,
    any_invalidated: AtomicBool,
    any_quota: AtomicBool,
    epoch: AtomicU64,
}

impl Default for PrefixRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PrefixRegistry {
    pub fn new() -> Self {
        Self {
            map: RwLock::new(HashMap::with_hasher(RandomState::new())),
            other: Arc::new(PrefixState::new(OTHER_BUCKET)),
            any_invalidated: AtomicBool::new(false),
            any_quota: AtomicBool::new(false),
            epoch: AtomicU64::new(0),
        }
    }

    #[inline]
    pub fn any_invalidated(&self) -> bool {
        self.any_invalidated.load(Acquire)
    }

    #[inline]
    pub fn any_quota(&self) -> bool {
        self.any_quota.load(Acquire)
    }

    #[inline]
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Acquire)
    }

    pub fn get(&self, prefix: &[u8]) -> Option<Arc<PrefixState>> {
        if prefix == OTHER_BUCKET {
            return Some(Arc::clone(&self.other));
        }
        self.map.read().get(prefix).cloned()
    }

    pub fn get_or_create_explicit(&self, prefix: &[u8]) -> Result<Arc<PrefixState>, &'static str> {
        if prefix == OTHER_BUCKET {
            return Err("ERR reserved prefix '__other__'");
        }
        if let Some(state) = self.map.read().get(prefix) {
            return Ok(Arc::clone(state));
        }
        let mut map = self.map.write();
        if let Some(state) = map.get(prefix) {
            return Ok(Arc::clone(state));
        }
        if map.len() >= EXPLICIT_CAP {
            return Err("ERR explicit prefix limit reached");
        }
        let state = Arc::new(PrefixState::new(prefix));
        map.insert(prefix.into(), Arc::clone(&state));
        Ok(state)
    }

    pub fn bump_generation(&self, prefix: &[u8]) -> Result<u64, &'static str> {
        let state = self.get_or_create_explicit(prefix)?;
        let gen_id = state.bump_generation(&self.any_invalidated);
        self.epoch.fetch_add(1, AcqRel);
        Ok(gen_id)
    }

    pub fn set_quota(
        &self,
        prefix: &[u8],
        maxmemory: u64,
        policy: Option<Policy>,
    ) -> Result<Arc<PrefixState>, &'static str> {
        let state = self.get_or_create_explicit(prefix)?;
        state.maxmemory.store(maxmemory, Relaxed);
        if let Some(p) = policy {
            state.policy.store(p as u8, Relaxed);
        }
        if maxmemory > 0 {
            self.any_quota.store(true, Release);
        } else {
            self.recompute_any_quota();
        }
        self.epoch.fetch_add(1, AcqRel);
        Ok(state)
    }

    pub fn clear_quota(&self, prefix: &[u8]) {
        if let Some(state) = self.get(prefix) {
            state.maxmemory.store(0, Relaxed);
            state.policy.store(Policy::AllKeysLru as u8, Relaxed);
            state.reset_counts();
            self.recompute_any_quota();
            self.epoch.fetch_add(1, AcqRel);
        }
    }

    pub fn reset_live_counts(&self) {
        let map = self.map.read();
        for s in map.values() {
            s.reset_counts();
        }
        self.other.reset_counts();
    }

    fn recompute_any_quota(&self) {
        let has = self
            .map
            .read()
            .values()
            .any(|s| s.maxmemory.load(Relaxed) > 0);
        self.any_quota.store(has, Release);
    }

    pub fn generation_snapshot(&self) -> Vec<(Vec<u8>, u64)> {
        let map = self.map.read();
        let mut out: Vec<(Vec<u8>, u64)> = map
            .values()
            .filter_map(|s| {
                let g = s.generation.load(Acquire);
                (g > 0).then(|| (s.name.to_vec(), g))
            })
            .collect();
        let other_g = self.other.generation.load(Acquire);
        if other_g > 0 {
            out.push((self.other.name.to_vec(), other_g));
        }
        out
    }

    pub fn restore_generations(&self, gens: &[(Vec<u8>, u64)]) {
        if gens.is_empty() {
            return;
        }
        for (name, gen_id) in gens {
            if name.as_slice() == OTHER_BUCKET {
                self.other
                    .restore_generation(*gen_id, &self.any_invalidated);
            } else if let Ok(state) = self.get_or_create_explicit(name) {
                state.restore_generation(*gen_id, &self.any_invalidated);
            }
        }
        self.epoch.fetch_add(1, AcqRel);
    }

    pub fn meta_snapshots(&self) -> Vec<PrefixSnapshot> {
        let map = self.map.read();
        let mut list: Vec<PrefixSnapshot> = map.values().map(|s| s.meta_snapshot()).collect();
        let other = self.other.meta_snapshot();
        if other.invalidations > 0 || other.generation > 0 || other.maxmemory > 0 {
            list.push(other);
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_prefix_table_rejects_other_bucket_and_overflow() {
        let reg = PrefixRegistry::new();
        assert!(reg.get_or_create_explicit(OTHER_BUCKET).is_err());
        assert!(reg.bump_generation(OTHER_BUCKET).is_err());
        assert!(reg.set_quota(OTHER_BUCKET, 1024, None).is_err());

        for i in 0..EXPLICIT_CAP {
            let p = format!("p{i}:");
            assert!(reg.get_or_create_explicit(p.as_bytes()).is_ok());
        }
        // Beyond EXPLICIT_CAP, must error rather than aliasing into `__other__`.
        assert!(reg.get_or_create_explicit(b"overflow:").is_err());
        assert!(reg.bump_generation(b"overflow:").is_err());
        assert!(reg.set_quota(b"overflow:", 1024, None).is_err());
        assert_eq!(reg.other.generation.load(Acquire), 0);
    }
}
