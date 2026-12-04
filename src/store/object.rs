//! Hash, sorted-set, list, and set values. They live beside the 16-byte string `Entry` array so
//! the string fast path keeps its layout. Each object owns its key, key-level deadline, eviction
//! metadata, and a logical byte count that the shard adds to `used`.

use super::stream::{StreamObj, StreamSnap};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

const OBJ_BASE: usize = 64;
const FIELD_OVERHEAD: usize = 48;
const MEMBER_OVERHEAD: usize = 48;
const LIST_ELEM_OVERHEAD: usize = 24;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ObjKind {
    Hash,
    ZSet,
    List,
    Set,
    Stream,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NumErr {
    NotInteger,
    Overflow,
    Nan,
}

#[derive(Clone, Copy)]
pub struct FieldExpire {
    /// Absolute unix-ms deadline. `0` deletes the field.
    pub deadline: u64,
    pub nx: bool,
    pub xx: bool,
    pub gt: bool,
    pub lt: bool,
}

#[derive(Clone, Copy)]
pub struct ZAddOpts {
    pub nx: bool,
    pub xx: bool,
    pub gt: bool,
    pub lt: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ZAddEffect {
    Added,
    Updated,
    Ignored,
}

#[derive(Clone, Copy)]
pub struct ScoreBound {
    pub score: f64,
    pub exclusive: bool,
}

pub type FieldPair = (Vec<u8>, Vec<u8>);

struct Field {
    value: Box<[u8]>,
    expire_at: u64,
    order_idx: usize,
}

struct HashObj {
    /// Insertion order (`None` tombstones mark deleted fields for O(1) HDEL until compacted).
    order: Vec<Option<Box<[u8]>>>,
    fields: HashMap<Box<[u8]>, Field>,
    ttl_fields: usize,
    dirty_order: usize,
}

#[derive(Clone, Copy)]
struct OrderedF64(f64);

impl PartialEq for OrderedF64 {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for OrderedF64 {}
impl PartialOrd for OrderedF64 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for OrderedF64 {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

struct ZSetObj {
    scores: HashMap<Box<[u8]>, f64>,
    order: BTreeSet<(OrderedF64, Box<[u8]>)>,
}

struct ListObj {
    items: VecDeque<Box<[u8]>>,
}

struct SetObj {
    members: HashSet<Box<[u8]>>,
}

enum Body {
    Hash(HashObj),
    ZSet(ZSetObj),
    List(ListObj),
    Set(SetObj),
    Stream(StreamObj),
}

pub struct Object {
    key: Box<[u8]>,
    pub expire_at: u64,
    pub meta: u32,
    pub generation: u64,
    mem: usize,
    body: Body,
}

fn field_mem(name: &[u8], value: &[u8]) -> usize {
    FIELD_OVERHEAD + name.len() + value.len()
}

fn value_delta(old: usize, new: usize) -> isize {
    new as isize - old as isize
}

fn member_mem(member: &[u8]) -> usize {
    MEMBER_OVERHEAD + member.len()
}

fn list_elem_mem(elem: &[u8]) -> usize {
    LIST_ELEM_OVERHEAD + elem.len()
}

impl Object {
    pub fn new_hash(key: &[u8], meta: u32) -> Self {
        Self {
            mem: OBJ_BASE + key.len(),
            key: key.into(),
            expire_at: 0,
            meta,
            generation: 0,
            body: Body::Hash(HashObj {
                order: Vec::new(),
                fields: HashMap::new(),
                ttl_fields: 0,
                dirty_order: 0,
            }),
        }
    }

    pub fn new_zset(key: &[u8], meta: u32) -> Self {
        Self {
            mem: OBJ_BASE + key.len(),
            key: key.into(),
            expire_at: 0,
            meta,
            generation: 0,
            body: Body::ZSet(ZSetObj {
                scores: HashMap::new(),
                order: BTreeSet::new(),
            }),
        }
    }

    pub fn new_list(key: &[u8], meta: u32) -> Self {
        Self {
            mem: OBJ_BASE + key.len(),
            key: key.into(),
            expire_at: 0,
            meta,
            generation: 0,
            body: Body::List(ListObj {
                items: VecDeque::new(),
            }),
        }
    }

    pub fn new_set(key: &[u8], meta: u32) -> Self {
        Self {
            mem: OBJ_BASE + key.len(),
            key: key.into(),
            expire_at: 0,
            meta,
            generation: 0,
            body: Body::Set(SetObj {
                members: HashSet::new(),
            }),
        }
    }

    pub fn new_stream(key: &[u8], meta: u32) -> Self {
        Self {
            mem: OBJ_BASE + key.len(),
            key: key.into(),
            expire_at: 0,
            meta,
            generation: 0,
            body: Body::Stream(StreamObj::new()),
        }
    }

    pub fn kind(&self) -> ObjKind {
        match self.body {
            Body::Hash(_) => ObjKind::Hash,
            Body::ZSet(_) => ObjKind::ZSet,
            Body::List(_) => ObjKind::List,
            Body::Set(_) => ObjKind::Set,
            Body::Stream(_) => ObjKind::Stream,
        }
    }

    pub fn key(&self) -> &[u8] {
        &self.key
    }

    pub fn mem(&self) -> usize {
        self.mem
    }

    pub fn with_key(mut self, key: &[u8]) -> Self {
        self.mem = self.mem - self.key.len() + key.len();
        self.key = key.into();
        self
    }

    pub fn is_empty(&self) -> bool {
        match &self.body {
            Body::Hash(h) => h.fields.is_empty(),
            Body::ZSet(z) => z.scores.is_empty(),
            Body::List(l) => l.items.is_empty(),
            Body::Set(s) => s.members.is_empty(),
            Body::Stream(s) => !s.initialized,
        }
    }

    /// Approximate number of heap-allocated elements owned by this object, used to decide
    /// whether `UNLINK` offloads destruction to the background `crab-lazyfree` worker.
    pub fn element_count(&self) -> usize {
        match &self.body {
            Body::Hash(h) => h.fields.len().max(h.order.len()),
            Body::ZSet(z) => z.scores.len(),
            Body::List(l) => l.items.len(),
            Body::Set(s) => s.members.len(),
            Body::Stream(s) => {
                s.xlen()
                    + s.groups
                        .values()
                        .map(|g| 1 + g.pel.len() + g.consumers.len())
                        .sum::<usize>()
            }
        }
    }

    fn add_mem(&mut self, delta: isize) {
        if delta >= 0 {
            self.mem += delta as usize;
        } else {
            self.mem -= (-delta) as usize;
        }
    }

    fn hash_mut(&mut self) -> &mut HashObj {
        match &mut self.body {
            Body::Hash(h) => h,
            _ => unreachable!("hash operation on non-hash object"),
        }
    }

    fn zset_mut(&mut self) -> &mut ZSetObj {
        match &mut self.body {
            Body::ZSet(z) => z,
            _ => unreachable!("sorted-set operation on non-zset object"),
        }
    }

    fn zset(&self) -> &ZSetObj {
        match &self.body {
            Body::ZSet(z) => z,
            _ => unreachable!("sorted-set operation on non-zset object"),
        }
    }

    fn list_mut(&mut self) -> &mut ListObj {
        match &mut self.body {
            Body::List(l) => l,
            _ => unreachable!("list operation on non-list object"),
        }
    }

    fn list(&self) -> &ListObj {
        match &self.body {
            Body::List(l) => l,
            _ => unreachable!("list operation on non-list object"),
        }
    }

    fn set_mut(&mut self) -> &mut SetObj {
        match &mut self.body {
            Body::Set(s) => s,
            _ => unreachable!("set operation on non-set object"),
        }
    }

    fn set(&self) -> &SetObj {
        match &self.body {
            Body::Set(s) => s,
            _ => unreachable!("set operation on non-set object"),
        }
    }

    pub fn stream(&self) -> &StreamObj {
        match &self.body {
            Body::Stream(s) => s,
            _ => unreachable!("stream operation on non-stream object"),
        }
    }

    pub fn with_stream_mut<T>(&mut self, f: impl FnOnce(&mut StreamObj) -> T) -> T {
        let out = match &mut self.body {
            Body::Stream(s) => f(s),
            _ => unreachable!("stream operation on non-stream object"),
        };
        let data_mem = match &self.body {
            Body::Stream(s) => s.data_mem(),
            _ => 0,
        };
        self.mem = OBJ_BASE + self.key.len() + data_mem;
        out
    }

    pub fn stream_snapshot(&self) -> StreamSnap {
        let Body::Stream(s) = &self.body else {
            return StreamObj::new().snapshot();
        };
        s.snapshot()
    }

    pub fn restore_stream(&mut self, snap: &StreamSnap) {
        self.with_stream_mut(|s| s.restore(snap));
    }

    fn remove_field_raw(&mut self, field: &[u8]) -> Option<Field> {
        let existing = match &mut self.body {
            Body::Hash(h) => {
                let existing = h.fields.remove(field)?;
                if existing.expire_at != 0 {
                    h.ttl_fields = h.ttl_fields.saturating_sub(1);
                }
                if let Some(slot) = h.order.get_mut(existing.order_idx) {
                    *slot = None;
                    h.dirty_order += 1;
                }
                if h.dirty_order * 2 >= h.order.len() && h.order.len() > 64 {
                    Self::compact_hash_order(h);
                }
                existing
            }
            _ => return None,
        };
        self.mem -= field_mem(field, &existing.value);
        Some(existing)
    }

    fn compact_hash_order(h: &mut HashObj) {
        if h.dirty_order == 0 {
            return;
        }
        let mut write = 0usize;
        for read in 0..h.order.len() {
            if let Some(name) = h.order[read].take() {
                if let Some(entry) = h.fields.get_mut(name.as_ref()) {
                    entry.order_idx = write;
                }
                h.order[write] = Some(name);
                write += 1;
            }
        }
        h.order.truncate(write);
        h.dirty_order = 0;
    }

    fn compact_order(&mut self) {
        if let Body::Hash(h) = &mut self.body {
            Self::compact_hash_order(h);
        }
    }

    /// Expires a single targeted field in O(1) if its deadline has passed. Returns true if expired.
    pub fn expire_single_field(&mut self, field: &[u8], now_ms: u64) -> bool {
        if now_ms == 0 {
            return false;
        }
        let expired = match &self.body {
            Body::Hash(h) => {
                h.ttl_fields != 0
                    && h.fields
                        .get(field)
                        .is_some_and(|f| f.expire_at != 0 && f.expire_at <= now_ms)
            }
            _ => return false,
        };
        if expired {
            self.remove_field_raw(field);
        }
        expired
    }

    /// Drops fields whose deadline has passed. Returns true when the hash is now empty.
    pub fn purge_fields(&mut self, now_ms: u64) -> bool {
        let dead: Vec<Box<[u8]>> = match &self.body {
            Body::Hash(h) => {
                if h.ttl_fields == 0 || now_ms == 0 {
                    return h.fields.is_empty();
                }
                h.fields
                    .iter()
                    .filter(|(_, f)| f.expire_at != 0 && f.expire_at <= now_ms)
                    .map(|(k, _)| k.clone())
                    .collect()
            }
            _ => return false,
        };
        for name in dead {
            self.remove_field_raw(&name);
        }
        matches!(&self.body, Body::Hash(h) if h.fields.is_empty())
    }

    pub fn hget(&mut self, field: &[u8], now_ms: u64) -> Option<Vec<u8>> {
        self.expire_single_field(field, now_ms);
        self.hash_mut().fields.get(field).map(|f| f.value.to_vec())
    }

    pub fn hset(&mut self, field: &[u8], value: &[u8], now_ms: u64) -> bool {
        self.expire_single_field(field, now_ms);
        let old_len = match &self.body {
            Body::Hash(h) => h.fields.get(field).map(|existing| existing.value.len()),
            _ => unreachable!("hash operation on non-hash object"),
        };
        if let Some(old) = old_len {
            let new_len = value.len();
            if let Body::Hash(h) = &mut self.body
                && let Some(existing) = h.fields.get_mut(field)
            {
                existing.value = value.into();
            }
            self.add_mem(value_delta(old, new_len));
            return false;
        }
        let cost = field_mem(field, value) as isize;
        let owned: Box<[u8]> = field.into();
        if let Body::Hash(h) = &mut self.body {
            let order_idx = h.order.len();
            h.order.push(Some(owned.clone()));
            h.fields.insert(
                owned,
                Field {
                    value: value.into(),
                    expire_at: 0,
                    order_idx,
                },
            );
        }
        self.add_mem(cost);
        true
    }

    pub fn hdel(&mut self, field: &[u8], now_ms: u64) -> bool {
        if self.expire_single_field(field, now_ms) {
            return false;
        }
        self.remove_field_raw(field).is_some()
    }

    pub fn hexists(&mut self, field: &[u8], now_ms: u64) -> bool {
        self.expire_single_field(field, now_ms);
        self.hash_mut().fields.contains_key(field)
    }

    pub fn hlen(&mut self, now_ms: u64) -> usize {
        self.purge_fields(now_ms);
        self.hash_mut().fields.len()
    }

    pub fn hpairs(&mut self, now_ms: u64) -> Vec<(Vec<u8>, Vec<u8>)> {
        self.purge_fields(now_ms);
        self.compact_order();
        let h = self.hash_mut();
        h.order
            .iter()
            .flatten()
            .filter_map(|name| {
                h.fields
                    .get(name)
                    .map(|f| (name.to_vec(), f.value.to_vec()))
            })
            .collect()
    }

    pub fn hkeys(&mut self, now_ms: u64) -> Vec<Vec<u8>> {
        self.purge_fields(now_ms);
        self.compact_order();
        self.hash_mut()
            .order
            .iter()
            .flatten()
            .map(|n| n.to_vec())
            .collect()
    }

    pub fn hvals(&mut self, now_ms: u64) -> Vec<Vec<u8>> {
        self.purge_fields(now_ms);
        self.compact_order();
        let h = self.hash_mut();
        h.order
            .iter()
            .flatten()
            .filter_map(|name| h.fields.get(name).map(|f| f.value.to_vec()))
            .collect()
    }

    pub fn hincrby(&mut self, field: &[u8], delta: i64, now_ms: u64) -> Result<i64, NumErr> {
        self.expire_single_field(field, now_ms);
        let current = match self.hash_mut().fields.get(field) {
            Some(f) => crate::util::parse_i64(&f.value).ok_or(NumErr::NotInteger)?,
            None => 0,
        };
        let new = current.checked_add(delta).ok_or(NumErr::Overflow)?;
        let text = itoa::Buffer::new().format(new).to_owned();
        self.hset(field, text.as_bytes(), now_ms);
        Ok(new)
    }

    pub fn hscan(
        &mut self,
        cursor: u64,
        pattern: Option<&[u8]>,
        count: usize,
        now_ms: u64,
    ) -> (u64, Vec<FieldPair>) {
        self.purge_fields(now_ms);
        self.compact_order();
        let h = self.hash_mut();
        let start = cursor as usize;
        if start >= h.order.len() {
            return (0, Vec::new());
        }
        let mut pairs = Vec::new();
        let mut i = start;
        let mut seen = 0;
        while i < h.order.len() && seen < count {
            let Some(name) = h.order[i].as_ref() else {
                i += 1;
                continue;
            };
            i += 1;
            seen += 1;
            if pattern.is_some_and(|p| !crate::util::glob_match(p, name, false)) {
                continue;
            }
            if let Some(field) = h.fields.get(name) {
                pairs.push((name.to_vec(), field.value.to_vec()));
            }
        }
        let next = if i >= h.order.len() { 0 } else { i as u64 };
        (next, pairs)
    }

    /// Per-field codes: `1` set, `0` condition failed, `2` deleted, `-2` missing.
    pub fn hexpire(&mut self, fields: &[&[u8]], spec: FieldExpire, now_ms: u64) -> Vec<i64> {
        let mut codes = Vec::with_capacity(fields.len());
        for field in fields {
            self.expire_single_field(field, now_ms);
            let current = match &self.body {
                Body::Hash(h) => h.fields.get(*field).map(|f| f.expire_at),
                _ => None,
            };
            let Some(current) = current else {
                codes.push(-2);
                continue;
            };
            let has = current != 0;
            let blocked = (spec.nx && has)
                || (spec.xx && !has)
                || (spec.gt && (!has || spec.deadline <= current))
                || (spec.lt && has && spec.deadline >= current);
            if blocked {
                codes.push(0);
                continue;
            }
            if spec.deadline == 0 || spec.deadline <= now_ms {
                self.remove_field_raw(field);
                codes.push(2);
            } else if let Body::Hash(h) = &mut self.body
                && let Some(slot) = h.fields.get_mut(*field)
            {
                if slot.expire_at == 0 {
                    h.ttl_fields += 1;
                }
                slot.expire_at = spec.deadline;
                codes.push(1);
            }
        }
        codes
    }

    /// Per-field milliseconds: `-2` missing, `-1` no expiry, otherwise time left.
    pub fn hpttl(&mut self, fields: &[&[u8]], now_ms: u64) -> Vec<i64> {
        let mut out = Vec::with_capacity(fields.len());
        for field in fields {
            self.expire_single_field(field, now_ms);
            let ttl = match self.hash_mut().fields.get(*field) {
                None => -2,
                Some(f) if f.expire_at == 0 => -1,
                Some(f) => (f.expire_at as i64 - now_ms as i64).max(0),
            };
            out.push(ttl);
        }
        out
    }

    pub fn zadd_one(&mut self, opts: ZAddOpts, score: f64, member: &[u8]) -> ZAddEffect {
        let score = canon(score);
        let old = self.zset().scores.get(member).copied();
        if let Some(old) = old {
            if opts.nx || (opts.gt && score <= old) || (opts.lt && score >= old) || score == old {
                return ZAddEffect::Ignored;
            }
            let owned: Box<[u8]> = member.into();
            let z = self.zset_mut();
            z.order.remove(&(OrderedF64(old), owned.clone()));
            z.scores.insert(owned.clone(), score);
            z.order.insert((OrderedF64(score), owned));
            ZAddEffect::Updated
        } else {
            if opts.xx {
                return ZAddEffect::Ignored;
            }
            let owned: Box<[u8]> = member.into();
            let z = self.zset_mut();
            z.scores.insert(owned.clone(), score);
            z.order.insert((OrderedF64(score), owned));
            self.mem += member_mem(member);
            ZAddEffect::Added
        }
    }

    pub fn zrem(&mut self, member: &[u8]) -> bool {
        let Some(old) = self.zset().scores.get(member).copied() else {
            return false;
        };
        let z = self.zset_mut();
        z.scores.remove(member);
        z.order
            .remove(&(OrderedF64(old), member.to_vec().into_boxed_slice()));
        self.mem -= member_mem(member);
        true
    }

    pub fn zscore(&self, member: &[u8]) -> Option<f64> {
        self.zset().scores.get(member).copied()
    }

    pub fn zrank(&self, member: &[u8], rev: bool) -> Option<usize> {
        let z = self.zset();
        if !z.scores.contains_key(member) {
            return None;
        }
        let rank = z.order.iter().position(|(_, m)| m.as_ref() == member)?;
        Some(if rev { z.scores.len() - 1 - rank } else { rank })
    }

    pub fn zcard(&self) -> usize {
        self.zset().scores.len()
    }

    pub fn zrange(&self, start: i64, stop: i64, rev: bool) -> Vec<(Vec<u8>, f64)> {
        let z = self.zset();
        let len = z.scores.len();
        let Some((from, to)) = index_range(start, stop, len) else {
            return Vec::new();
        };
        let ranked: Vec<(Vec<u8>, f64)> = if rev {
            z.order
                .iter()
                .rev()
                .map(|(s, m)| (m.to_vec(), s.0))
                .collect()
        } else {
            z.order.iter().map(|(s, m)| (m.to_vec(), s.0)).collect()
        };
        ranked[from..=to].to_vec()
    }

    pub fn zrangebyscore(
        &self,
        min: ScoreBound,
        max: ScoreBound,
        offset: usize,
        count: Option<usize>,
    ) -> Vec<(Vec<u8>, f64)> {
        let matched = self
            .zset()
            .order
            .iter()
            .filter(|(s, _)| in_bound(s.0, min) && in_bound_max(s.0, max))
            .skip(offset);
        let mut out = Vec::new();
        let limit = count.unwrap_or(usize::MAX);
        for (s, m) in matched {
            if out.len() == limit {
                break;
            }
            out.push((m.to_vec(), s.0));
        }
        out
    }

    pub fn zremrangebyscore(&mut self, min: ScoreBound, max: ScoreBound) -> Vec<Vec<u8>> {
        let doomed: Vec<Box<[u8]>> = self
            .zset()
            .order
            .iter()
            .filter(|(s, _)| in_bound(s.0, min) && in_bound_max(s.0, max))
            .map(|(_, m)| m.clone())
            .collect();
        let mut names = Vec::with_capacity(doomed.len());
        for member in doomed {
            if self.zrem(&member) {
                names.push(member.to_vec());
            }
        }
        names
    }

    pub fn field_record(&self, field: &[u8]) -> Option<(Vec<u8>, u64)> {
        let Body::Hash(h) = &self.body else {
            return None;
        };
        h.fields.get(field).map(|f| (f.value.to_vec(), f.expire_at))
    }

    pub fn zincrby(&mut self, member: &[u8], delta: f64) -> Result<f64, NumErr> {
        let old = self.zset().scores.get(member).copied().unwrap_or(0.0);
        let new = canon(old + delta);
        if new.is_nan() {
            return Err(NumErr::Nan);
        }
        self.zadd_one(ZAddOpts::none(), new, member);
        Ok(new)
    }

    pub fn hash_fields(&self) -> Vec<(Vec<u8>, Vec<u8>, u64)> {
        let Body::Hash(h) = &self.body else {
            return Vec::new();
        };
        h.order
            .iter()
            .flatten()
            .filter_map(|name| {
                h.fields
                    .get(name)
                    .map(|f| (name.to_vec(), f.value.to_vec(), f.expire_at))
            })
            .collect()
    }

    pub fn zset_members(&self) -> Vec<(Vec<u8>, u64)> {
        let Body::ZSet(z) = &self.body else {
            return Vec::new();
        };
        z.order
            .iter()
            .map(|(s, m)| (m.to_vec(), s.0.to_bits()))
            .collect()
    }

    /// Restores fields without going through command flags. Used by snapshot load and WAL replay.
    pub fn restore_field(&mut self, name: &[u8], value: &[u8], expire_at: u64) {
        self.hset(name, value, 0);
        if expire_at != 0 {
            let h = self.hash_mut();
            if let Some(slot) = h.fields.get_mut(name) {
                if slot.expire_at == 0 {
                    h.ttl_fields += 1;
                }
                slot.expire_at = expire_at;
            }
        }
    }

    pub fn restore_member(&mut self, member: &[u8], score_bits: u64) {
        let score = f64::from_bits(score_bits);
        if self.zset().scores.contains_key(member) {
            self.zrem(member);
        }
        self.zadd_one(ZAddOpts::none(), score, member);
    }

    pub fn lpush(&mut self, elem: &[u8]) -> usize {
        self.list_mut().items.push_front(elem.into());
        self.mem += list_elem_mem(elem);
        self.list().items.len()
    }

    pub fn rpush(&mut self, elem: &[u8]) -> usize {
        self.list_mut().items.push_back(elem.into());
        self.mem += list_elem_mem(elem);
        self.list().items.len()
    }

    pub fn lpop_one(&mut self) -> Option<Vec<u8>> {
        let item = self.list_mut().items.pop_front()?;
        self.mem -= list_elem_mem(&item);
        Some(item.to_vec())
    }

    pub fn rpop_one(&mut self) -> Option<Vec<u8>> {
        let item = self.list_mut().items.pop_back()?;
        self.mem -= list_elem_mem(&item);
        Some(item.to_vec())
    }

    pub fn lpop_many(&mut self, count: usize) -> Vec<Vec<u8>> {
        let n = count.min(self.list().items.len());
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            if let Some(item) = self.lpop_one() {
                out.push(item);
            }
        }
        out
    }

    pub fn rpop_many(&mut self, count: usize) -> Vec<Vec<u8>> {
        let n = count.min(self.list().items.len());
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            if let Some(item) = self.rpop_one() {
                out.push(item);
            }
        }
        out
    }

    pub fn llen(&self) -> usize {
        self.list().items.len()
    }

    pub fn lrange(&self, start: i64, stop: i64) -> Vec<Vec<u8>> {
        let l = self.list();
        let Some((from, to)) = index_range(start, stop, l.items.len()) else {
            return Vec::new();
        };
        l.items
            .iter()
            .skip(from)
            .take(to - from + 1)
            .map(|e| e.to_vec())
            .collect()
    }

    pub fn lindex(&self, index: i64) -> Option<Vec<u8>> {
        let l = self.list();
        let len = l.items.len() as i64;
        let idx = if index < 0 { len + index } else { index };
        if idx < 0 || idx >= len {
            return None;
        }
        l.items.get(idx as usize).map(|e| e.to_vec())
    }

    pub fn lset(&mut self, index: i64, elem: &[u8]) -> bool {
        let len = self.list().items.len() as i64;
        let idx = if index < 0 { len + index } else { index };
        if idx < 0 || idx >= len {
            return false;
        }
        let old_len = self.list().items[idx as usize].len();
        self.list_mut().items[idx as usize] = elem.into();
        self.add_mem(value_delta(old_len, elem.len()));
        true
    }

    pub fn lrem(&mut self, count: i64, elem: &[u8]) -> usize {
        let l = self.list_mut();
        let len = l.items.len();
        if len == 0 {
            return 0;
        }
        let mut removed = 0usize;
        if count >= 0 {
            let limit = if count == 0 {
                usize::MAX
            } else {
                count as usize
            };
            let items = std::mem::take(&mut l.items);
            let mut kept = VecDeque::with_capacity(len);
            for item in items {
                if removed < limit && item.as_ref() == elem {
                    removed += 1;
                } else {
                    kept.push_back(item);
                }
            }
            l.items = kept;
        } else {
            let limit = count.unsigned_abs() as usize;
            let items = std::mem::take(&mut l.items);
            let mut kept = VecDeque::with_capacity(len);
            for item in items.into_iter().rev() {
                if removed < limit && item.as_ref() == elem {
                    removed += 1;
                } else {
                    kept.push_front(item);
                }
            }
            l.items = kept;
        }
        self.mem -= removed * list_elem_mem(elem);
        removed
    }

    pub fn ltrim(&mut self, start: i64, stop: i64) {
        let len = self.list().items.len();
        let Some((from, to)) = index_range(start, stop, len) else {
            let drained: VecDeque<Box<[u8]>> = std::mem::take(&mut self.list_mut().items);
            for item in drained {
                self.mem -= list_elem_mem(&item);
            }
            return;
        };
        for _ in 0..from {
            if let Some(item) = self.list_mut().items.pop_front() {
                self.mem -= list_elem_mem(&item);
            }
        }
        for _ in 0..(len - 1 - to) {
            if let Some(item) = self.list_mut().items.pop_back() {
                self.mem -= list_elem_mem(&item);
            }
        }
    }

    pub fn list_elements(&self) -> Vec<Vec<u8>> {
        let Body::List(l) = &self.body else {
            return Vec::new();
        };
        l.items.iter().map(|e| e.to_vec()).collect()
    }

    pub fn restore_list(&mut self, elements: &[Vec<u8>]) {
        for elem in elements {
            self.rpush(elem);
        }
    }

    pub fn sadd(&mut self, member: &[u8]) -> bool {
        if self.set().members.contains(member) {
            return false;
        }
        self.set_mut().members.insert(member.into());
        self.mem += member_mem(member);
        true
    }

    pub fn srem(&mut self, member: &[u8]) -> bool {
        if self.set_mut().members.remove(member) {
            self.mem -= member_mem(member);
            true
        } else {
            false
        }
    }

    pub fn sismember(&self, member: &[u8]) -> bool {
        self.set().members.contains(member)
    }

    pub fn scard(&self) -> usize {
        self.set().members.len()
    }

    pub fn set_members(&self) -> Vec<Vec<u8>> {
        let Body::Set(s) = &self.body else {
            return Vec::new();
        };
        s.members.iter().map(|m| m.to_vec()).collect()
    }

    pub fn spop_one(&mut self, rng: u64) -> Option<Vec<u8>> {
        let len = self.set().members.len();
        if len == 0 {
            return None;
        }
        let idx = (rng as usize) % len;
        let picked = self.set().members.iter().nth(idx)?.to_vec();
        self.srem(&picked);
        Some(picked)
    }

    pub fn spop_many(&mut self, count: usize, next_rand: &mut impl FnMut() -> u64) -> Vec<Vec<u8>> {
        let len = self.set().members.len();
        if count == 0 || len == 0 {
            return Vec::new();
        }
        if count >= len {
            let members: Vec<Vec<u8>> =
                self.set_mut().members.drain().map(|m| m.to_vec()).collect();
            for m in &members {
                self.mem -= member_mem(m);
            }
            return members;
        }
        let mut all: Vec<Vec<u8>> = self.set().members.iter().map(|m| m.to_vec()).collect();
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let j = i + ((next_rand() as usize) % (all.len() - i));
            all.swap(i, j);
            let picked = all[i].clone();
            self.srem(&picked);
            out.push(picked);
        }
        out
    }

    pub fn srand_one(&self, rng: u64) -> Option<Vec<u8>> {
        let len = self.set().members.len();
        if len == 0 {
            return None;
        }
        let idx = (rng as usize) % len;
        self.set().members.iter().nth(idx).map(|m| m.to_vec())
    }

    pub fn srand_many(&self, count: i64, next_rand: &mut impl FnMut() -> u64) -> Vec<Vec<u8>> {
        let len = self.set().members.len();
        if count == 0 || len == 0 {
            return Vec::new();
        }
        let mut all: Vec<&[u8]> = self.set().members.iter().map(|m| m.as_ref()).collect();
        if count > 0 {
            let n = (count as usize).min(len);
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                let j = i + ((next_rand() as usize) % (all.len() - i));
                all.swap(i, j);
                out.push(all[i].to_vec());
            }
            out
        } else {
            let n = count.unsigned_abs() as usize;
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                let idx = (next_rand() as usize) % len;
                out.push(all[idx].to_vec());
            }
            out
        }
    }

    pub fn sscan(&self, cursor: u64, pattern: Option<&[u8]>, count: usize) -> (u64, Vec<Vec<u8>>) {
        let s = self.set();
        let start = cursor as usize;
        let len = s.members.len();
        if start >= len {
            return (0, Vec::new());
        }
        let mut out = Vec::new();
        let mut seen = 0usize;
        for m in s.members.iter().skip(start).take(count) {
            seen += 1;
            if pattern.is_some_and(|p| !crate::util::glob_match(p, m, false)) {
                continue;
            }
            out.push(m.to_vec());
        }
        let next_pos = start + seen;
        let next = if next_pos >= len { 0 } else { next_pos as u64 };
        (next, out)
    }

    pub fn restore_set(&mut self, members: &[Vec<u8>]) {
        for m in members {
            self.sadd(m);
        }
    }
}

impl ZAddOpts {
    pub fn none() -> Self {
        Self {
            nx: false,
            xx: false,
            gt: false,
            lt: false,
        }
    }
}

fn canon(score: f64) -> f64 {
    if score == 0.0 { 0.0 } else { score }
}

fn index_range(start: i64, stop: i64, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return None;
    }
    let n = len as i64;
    let mut start = if start < 0 { n + start } else { start };
    let mut stop = if stop < 0 { n + stop } else { stop };
    if start < 0 {
        start = 0;
    }
    if stop < 0 || start >= n || start > stop {
        return None;
    }
    if stop >= n {
        stop = n - 1;
    }
    Some((start as usize, stop as usize))
}

fn in_bound(score: f64, min: ScoreBound) -> bool {
    if min.exclusive {
        score > min.score
    } else {
        score >= min.score
    }
}

fn in_bound_max(score: f64, max: ScoreBound) -> bool {
    if max.exclusive {
        score < max.score
    } else {
        score <= max.score
    }
}

/// Redis' human score text: integers without a decimal, infinities as `inf` / `-inf`.
pub fn format_score(score: f64) -> String {
    if score.is_infinite() {
        return if score.is_sign_negative() {
            "-inf".to_string()
        } else {
            "inf".to_string()
        };
    }
    let rounded = score.round();
    if score == rounded && rounded.abs() < 1e15 {
        return format!("{}", rounded as i64);
    }
    format!("{score}")
}

pub fn parse_score(raw: &[u8]) -> Option<f64> {
    let text = std::str::from_utf8(raw).ok()?;
    if text.is_empty() {
        return None;
    }
    let score: f64 = text.parse().ok()?;
    if score.is_nan() {
        None
    } else {
        Some(canon(score))
    }
}

pub fn parse_bound(raw: &[u8]) -> Option<ScoreBound> {
    let (exclusive, rest) = if raw.first() == Some(&b'(') {
        (true, &raw[1..])
    } else {
        (false, raw)
    };
    Some(ScoreBound {
        score: parse_score(rest)?,
        exclusive,
    })
}
