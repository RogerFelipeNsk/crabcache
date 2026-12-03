//! Redis Stream data structure (`StreamObj`), consumer groups, and Pending Entry List (PEL).

use std::collections::{BTreeMap, HashMap};
use std::ops::Bound;

pub type StreamId = (u64, u64);
pub type FieldBox = (Box<[u8]>, Box<[u8]>);
pub type FieldOut = (Vec<u8>, Vec<u8>);
pub type StreamFields = Vec<FieldBox>;
pub type StreamEntryOut = (StreamId, Vec<FieldOut>);
pub type StreamHistoryOut = (StreamId, Option<Vec<FieldOut>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoGroup;

const STREAM_ENTRY_OVERHEAD: usize = 48;
const STREAM_FIELD_OVERHEAD: usize = 16;
const STREAM_GROUP_OVERHEAD: usize = 64;
const STREAM_CONSUMER_OVERHEAD: usize = 48;
const STREAM_PEL_OVERHEAD: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XAddId {
    Auto,
    AutoSeq(u64),
    Exact(StreamId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupStartId {
    Last,
    Id(StreamId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupReadId {
    New,
    After(StreamId),
}

#[derive(Clone, Debug)]
pub struct PelEntry {
    pub consumer: Box<[u8]>,
    pub delivery_time_ms: u64,
    pub delivery_count: u64,
}

#[derive(Clone, Debug)]
pub struct StreamConsumer {
    pub seen_time_ms: u64,
    pub active_time_ms: u64,
    pub pel_count: usize,
}

#[derive(Clone, Debug)]
pub struct StreamGroup {
    pub last_delivered_id: StreamId,
    pub entries_read: u64,
    pub pel: BTreeMap<StreamId, PelEntry>,
    pub consumers: HashMap<Box<[u8]>, StreamConsumer>,
}

#[derive(Clone, Debug)]
pub struct StreamGroupSnap {
    pub name: Vec<u8>,
    pub last_delivered_id: StreamId,
    pub entries_read: u64,
    pub consumers: Vec<(Vec<u8>, u64, u64)>,
    pub pel: Vec<(StreamId, Vec<u8>, u64, u64)>,
}

#[derive(Clone, Debug)]
pub struct StreamSnap {
    pub last_generated_id: StreamId,
    pub max_deleted_entry_id: StreamId,
    pub recorded_first_entry_id: StreamId,
    pub entries_added: u64,
    pub entries: Vec<StreamEntryOut>,
    pub groups: Vec<StreamGroupSnap>,
}

pub struct PendingSummary {
    pub count: usize,
    pub min_id: Option<StreamId>,
    pub max_id: Option<StreamId>,
    pub consumers: Vec<(Vec<u8>, usize)>,
}

pub struct PendingDetail {
    pub id: StreamId,
    pub consumer: Vec<u8>,
    pub idle_ms: u64,
    pub delivery_count: u64,
}

#[derive(Clone, Copy, Default)]
pub struct XClaimOpts {
    pub idle_ms: Option<u64>,
    pub time_ms: Option<u64>,
    pub retrycount: Option<u64>,
    pub force: bool,
    pub justid: bool,
}

impl XClaimOpts {
    fn delivery_time(&self, now_ms: u64) -> u64 {
        if let Some(t) = self.time_ms {
            t
        } else if let Some(idle) = self.idle_ms {
            now_ms.saturating_sub(idle)
        } else {
            now_ms
        }
    }
}

pub struct XClaimResult {
    pub claimed: Vec<StreamEntryOut>,
    pub wal_updates: Vec<(StreamId, u64, u64)>,
    pub wal_deletes: Vec<StreamId>,
}

pub struct StreamInfo {
    pub length: usize,
    pub last_generated_id: StreamId,
    pub max_deleted_entry_id: StreamId,
    pub entries_added: u64,
    pub recorded_first_entry_id: StreamId,
    pub groups: usize,
    pub first_entry: Option<StreamEntryOut>,
    pub last_entry: Option<StreamEntryOut>,
}

pub struct StreamGroupInfo {
    pub name: Vec<u8>,
    pub consumers: usize,
    pub pending: usize,
    pub last_delivered_id: StreamId,
    pub entries_read: u64,
    pub lag: u64,
}

pub struct StreamConsumerInfo {
    pub name: Vec<u8>,
    pub pending: usize,
    pub idle_ms: u64,
    pub inactive_ms: u64,
}

pub struct StreamObj {
    pub initialized: bool,
    pub entries: BTreeMap<StreamId, StreamFields>,
    pub last_generated_id: StreamId,
    pub max_deleted_entry_id: StreamId,
    pub recorded_first_entry_id: StreamId,
    pub entries_added: u64,
    pub groups: HashMap<Box<[u8]>, StreamGroup>,
    data_mem: usize,
}

fn entry_mem(fields: &[FieldBox]) -> usize {
    STREAM_ENTRY_OVERHEAD
        + fields
            .iter()
            .map(|(f, v)| STREAM_FIELD_OVERHEAD + f.len() + v.len())
            .sum::<usize>()
}

fn group_mem(name: &[u8]) -> usize {
    STREAM_GROUP_OVERHEAD + name.len()
}

fn consumer_mem(name: &[u8]) -> usize {
    STREAM_CONSUMER_OVERHEAD + name.len()
}

fn pel_mem(consumer: &[u8]) -> usize {
    STREAM_PEL_OVERHEAD + consumer.len()
}

fn parse_u64_strict(raw: &[u8]) -> Option<u64> {
    if raw.is_empty() || !raw.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(raw).ok()?.parse::<u64>().ok()
}

/// Parses an explicit stream ID `<ms>-<seq>` or `<ms>` (seq defaults to 0).
pub fn parse_stream_id(raw: &[u8]) -> Option<StreamId> {
    if let Some(pos) = raw.iter().position(|&b| b == b'-') {
        let ms = parse_u64_strict(&raw[..pos])?;
        let seq = parse_u64_strict(&raw[pos + 1..])?;
        Some((ms, seq))
    } else {
        let ms = parse_u64_strict(raw)?;
        Some((ms, 0))
    }
}

pub fn parse_xadd_id(raw: &[u8]) -> Result<XAddId, &'static str> {
    if raw == b"*" {
        return Ok(XAddId::Auto);
    }
    if let Some(pos) = raw.iter().position(|&b| b == b'-') {
        let ms_bytes = &raw[..pos];
        let seq_bytes = &raw[pos + 1..];
        let Some(ms) = parse_u64_strict(ms_bytes) else {
            return Err("ERR Invalid stream ID specified as stream command argument");
        };
        if seq_bytes == b"*" {
            return Ok(XAddId::AutoSeq(ms));
        }
        let Some(seq) = parse_u64_strict(seq_bytes) else {
            return Err("ERR Invalid stream ID specified as stream command argument");
        };
        if ms == 0 && seq == 0 {
            return Err("ERR The ID specified in XADD must be greater than 0-0");
        }
        return Ok(XAddId::Exact((ms, seq)));
    }
    let Some(ms) = parse_u64_strict(raw) else {
        return Err("ERR Invalid stream ID specified as stream command argument");
    };
    if ms == 0 {
        return Err("ERR The ID specified in XADD must be greater than 0-0");
    }
    Ok(XAddId::Exact((ms, 0)))
}

pub fn parse_range_bound(raw: &[u8], is_end: bool) -> Result<(StreamId, bool), &'static str> {
    if raw == b"-" {
        return Ok(((0, 0), false));
    }
    if raw == b"+" {
        return Ok(((u64::MAX, u64::MAX), false));
    }
    let (exclusive, rest) = if let Some(rest) = raw.strip_prefix(b"(") {
        (true, rest)
    } else {
        (false, raw)
    };
    if rest.is_empty() {
        return Err("ERR Invalid stream ID specified as stream command argument");
    }
    let id = if let Some(pos) = rest.iter().position(|&b| b == b'-') {
        let ms = parse_u64_strict(&rest[..pos])
            .ok_or("ERR Invalid stream ID specified as stream command argument")?;
        let seq = parse_u64_strict(&rest[pos + 1..])
            .ok_or("ERR Invalid stream ID specified as stream command argument")?;
        (ms, seq)
    } else {
        let ms = parse_u64_strict(rest)
            .ok_or("ERR Invalid stream ID specified as stream command argument")?;
        if is_end { (ms, u64::MAX) } else { (ms, 0) }
    };
    Ok((id, exclusive))
}

pub fn parse_group_start_id(raw: &[u8]) -> Result<GroupStartId, &'static str> {
    if raw == b"$" {
        return Ok(GroupStartId::Last);
    }
    parse_stream_id(raw)
        .map(GroupStartId::Id)
        .ok_or("ERR Invalid stream ID specified as stream command argument")
}

pub fn format_stream_id(id: StreamId) -> String {
    format!("{}-{}", id.0, id.1)
}

fn clone_fields(fields: &[FieldBox]) -> Vec<FieldOut> {
    fields
        .iter()
        .map(|(f, v)| (f.to_vec(), v.to_vec()))
        .collect()
}

impl Default for StreamObj {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamObj {
    pub fn new() -> Self {
        Self {
            initialized: false,
            entries: BTreeMap::new(),
            last_generated_id: (0, 0),
            max_deleted_entry_id: (0, 0),
            recorded_first_entry_id: (0, 0),
            entries_added: 0,
            groups: HashMap::new(),
            data_mem: 0,
        }
    }

    pub fn data_mem(&self) -> usize {
        self.data_mem
    }

    pub fn xlen(&self) -> usize {
        self.entries.len()
    }

    fn refresh_first_id(&mut self) {
        self.recorded_first_entry_id = self.entries.keys().next().copied().unwrap_or((0, 0));
    }

    pub fn xadd(
        &mut self,
        id_spec: XAddId,
        fields: &[(&[u8], &[u8])],
        maxlen: Option<usize>,
        now_ms: u64,
    ) -> Result<StreamId, &'static str> {
        let id = match id_spec {
            XAddId::Auto => {
                if now_ms > self.last_generated_id.0 {
                    (now_ms, 0)
                } else {
                    let next_seq = self
                        .last_generated_id
                        .1
                        .checked_add(1)
                        .ok_or("ERR The stream has exhausted the last possible ID, unable to add more items")?;
                    (self.last_generated_id.0, next_seq)
                }
            }
            XAddId::AutoSeq(ms) => {
                if ms < self.last_generated_id.0 {
                    return Err(
                        "ERR The ID specified in XADD is equal or smaller than the target stream top item",
                    );
                } else if ms == self.last_generated_id.0 {
                    let next_seq = self
                        .last_generated_id
                        .1
                        .checked_add(1)
                        .ok_or("ERR The stream has exhausted the last possible ID, unable to add more items")?;
                    (ms, next_seq)
                } else {
                    (ms, 0)
                }
            }
            XAddId::Exact(id) => {
                if id == (0, 0) {
                    return Err("ERR The ID specified in XADD must be greater than 0-0");
                }
                if id <= self.last_generated_id {
                    return Err(
                        "ERR The ID specified in XADD is equal or smaller than the target stream top item",
                    );
                }
                id
            }
        };

        let boxed: StreamFields = fields
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        self.xadd_exact(id, boxed, maxlen);
        Ok(id)
    }

    pub fn xadd_exact(&mut self, id: StreamId, fields: StreamFields, maxlen: Option<usize>) {
        self.initialized = true;
        if id > self.last_generated_id {
            self.last_generated_id = id;
        }
        self.entries_added += 1;
        let mem = entry_mem(&fields);
        if let Some(old) = self.entries.insert(id, fields) {
            self.data_mem -= entry_mem(&old);
        }
        self.data_mem += mem;
        if let Some(limit) = maxlen {
            self.xtrim_maxlen(limit);
        } else if self.recorded_first_entry_id == (0, 0) {
            self.refresh_first_id();
        }
    }

    pub fn xtrim_maxlen(&mut self, maxlen: usize) -> usize {
        let mut deleted = 0;
        while self.entries.len() > maxlen {
            if let Some((id, fields)) = self.entries.pop_first() {
                self.data_mem -= entry_mem(&fields);
                if id > self.max_deleted_entry_id {
                    self.max_deleted_entry_id = id;
                }
                deleted += 1;
            }
        }
        if deleted > 0 || self.recorded_first_entry_id == (0, 0) {
            self.refresh_first_id();
        }
        deleted
    }

    pub fn xdel(&mut self, ids: &[StreamId]) -> usize {
        let mut deleted = 0;
        for &id in ids {
            if let Some(fields) = self.entries.remove(&id) {
                self.data_mem -= entry_mem(&fields);
                if id > self.max_deleted_entry_id {
                    self.max_deleted_entry_id = id;
                }
                deleted += 1;
            }
        }
        if deleted > 0 {
            self.refresh_first_id();
        }
        deleted
    }

    pub fn xrange(
        &self,
        start: StreamId,
        start_excl: bool,
        end: StreamId,
        end_excl: bool,
        count: Option<usize>,
    ) -> Vec<StreamEntryOut> {
        if start > end || (start == end && (start_excl || end_excl)) || count == Some(0) {
            return Vec::new();
        }
        let lower = if start_excl {
            Bound::Excluded(start)
        } else {
            Bound::Included(start)
        };
        let upper = if end_excl {
            Bound::Excluded(end)
        } else {
            Bound::Included(end)
        };
        let iter = self.entries.range((lower, upper));
        let limit = count.unwrap_or(usize::MAX);
        iter.take(limit)
            .map(|(&id, fields)| (id, clone_fields(fields)))
            .collect()
    }

    pub fn xrevrange(
        &self,
        end: StreamId,
        end_excl: bool,
        start: StreamId,
        start_excl: bool,
        count: Option<usize>,
    ) -> Vec<StreamEntryOut> {
        if start > end || (start == end && (start_excl || end_excl)) || count == Some(0) {
            return Vec::new();
        }
        let lower = if start_excl {
            Bound::Excluded(start)
        } else {
            Bound::Included(start)
        };
        let upper = if end_excl {
            Bound::Excluded(end)
        } else {
            Bound::Included(end)
        };
        let iter = self.entries.range((lower, upper)).rev();
        let limit = count.unwrap_or(usize::MAX);
        iter.take(limit)
            .map(|(&id, fields)| (id, clone_fields(fields)))
            .collect()
    }

    pub fn xread_after(&self, after_id: StreamId, count: Option<usize>) -> Vec<StreamEntryOut> {
        if count == Some(0) {
            return Vec::new();
        }
        let limit = count.unwrap_or(usize::MAX);
        self.entries
            .range((Bound::Excluded(after_id), Bound::Unbounded))
            .take(limit)
            .map(|(&id, fields)| (id, clone_fields(fields)))
            .collect()
    }

    pub fn xgroup_create(
        &mut self,
        group: &[u8],
        id_spec: GroupStartId,
    ) -> Result<StreamId, &'static str> {
        if self.groups.contains_key(group) {
            return Err("BUSYGROUP Consumer Group name already exists");
        }
        let last_delivered_id = match id_spec {
            GroupStartId::Last => self.last_generated_id,
            GroupStartId::Id(id) => id,
        };
        let entries_read = if last_delivered_id == (0, 0) {
            0
        } else if last_delivered_id >= self.last_generated_id {
            self.entries_added
        } else {
            self.entries
                .range((Bound::Unbounded, Bound::Included(last_delivered_id)))
                .count() as u64
        };
        self.initialized = true;
        self.data_mem += group_mem(group);
        self.groups.insert(
            group.into(),
            StreamGroup {
                last_delivered_id,
                entries_read,
                pel: BTreeMap::new(),
                consumers: HashMap::new(),
            },
        );
        Ok(last_delivered_id)
    }

    pub fn xgroup_setid(
        &mut self,
        group: &[u8],
        id_spec: GroupStartId,
    ) -> Result<StreamId, String> {
        let last_gen = self.last_generated_id;
        let entries_added = self.entries_added;
        let new_id = match id_spec {
            GroupStartId::Last => last_gen,
            GroupStartId::Id(id) => id,
        };
        let count_read = if new_id == (0, 0) {
            0
        } else if new_id >= last_gen {
            entries_added
        } else {
            self.entries
                .range((Bound::Unbounded, Bound::Included(new_id)))
                .count() as u64
        };
        let Some(g) = self.groups.get_mut(group) else {
            return Err(format!(
                "NOGROUP No such consumer group '{}' for key",
                String::from_utf8_lossy(group)
            ));
        };
        g.last_delivered_id = new_id;
        g.entries_read = count_read;
        Ok(new_id)
    }

    pub fn xgroup_destroy(&mut self, group: &[u8]) -> usize {
        let Some(g) = self.groups.remove(group) else {
            return 0;
        };
        self.data_mem -= group_mem(group);
        for name in g.consumers.keys() {
            self.data_mem -= consumer_mem(name);
        }
        for pel in g.pel.values() {
            self.data_mem -= pel_mem(&pel.consumer);
        }
        1
    }

    pub fn xgroup_createconsumer(
        &mut self,
        group: &[u8],
        consumer: &[u8],
        now_ms: u64,
    ) -> Result<usize, NoGroup> {
        let Some(g) = self.groups.get_mut(group) else {
            return Err(NoGroup);
        };
        if g.consumers.contains_key(consumer) {
            return Ok(0);
        }
        self.data_mem += consumer_mem(consumer);
        g.consumers.insert(
            consumer.into(),
            StreamConsumer {
                seen_time_ms: now_ms,
                active_time_ms: now_ms,
                pel_count: 0,
            },
        );
        Ok(1)
    }

    pub fn xgroup_delconsumer(&mut self, group: &[u8], consumer: &[u8]) -> Result<usize, NoGroup> {
        let Some(g) = self.groups.get_mut(group) else {
            return Err(NoGroup);
        };
        if g.consumers.remove(consumer).is_none() {
            return Ok(0);
        }
        self.data_mem -= consumer_mem(consumer);
        let mut removed = 0usize;
        g.pel.retain(|_, pel| {
            if pel.consumer.as_ref() == consumer {
                removed += 1;
                false
            } else {
                true
            }
        });
        self.data_mem -= removed * pel_mem(consumer);
        Ok(removed)
    }

    fn ensure_consumer<'a>(
        g: &'a mut StreamGroup,
        data_mem: &mut usize,
        consumer: &[u8],
        now_ms: u64,
    ) -> &'a mut StreamConsumer {
        if !g.consumers.contains_key(consumer) {
            *data_mem += consumer_mem(consumer);
            g.consumers.insert(
                consumer.into(),
                StreamConsumer {
                    seen_time_ms: now_ms,
                    active_time_ms: now_ms,
                    pel_count: 0,
                },
            );
        }
        let c = g.consumers.get_mut(consumer).unwrap();
        c.seen_time_ms = now_ms;
        c.active_time_ms = now_ms;
        c
    }

    /// Reads new entries (`>`) for a consumer group. Returns `Err(NoGroup)` if group does not exist.
    pub fn xreadgroup_new(
        &mut self,
        group: &[u8],
        consumer: &[u8],
        count: Option<usize>,
        noack: bool,
        now_ms: u64,
    ) -> Result<(Vec<StreamEntryOut>, StreamId), NoGroup> {
        let Some(g) = self.groups.get_mut(group) else {
            return Err(NoGroup);
        };
        let after = g.last_delivered_id;
        let limit = count.unwrap_or(usize::MAX);
        let out: Vec<StreamEntryOut> = if limit == 0 {
            Vec::new()
        } else {
            self.entries
                .range((Bound::Excluded(after), Bound::Unbounded))
                .take(limit)
                .map(|(&id, fields)| (id, clone_fields(fields)))
                .collect()
        };
        if out.is_empty() {
            return Ok((out, g.last_delivered_id));
        }
        let c = Self::ensure_consumer(g, &mut self.data_mem, consumer, now_ms);
        if !noack {
            c.pel_count += out.len();
            self.data_mem += out.len() * pel_mem(consumer);
        }
        let mut last_id = g.last_delivered_id;
        for (id, _) in &out {
            last_id = *id;
            if !noack {
                g.pel.insert(
                    *id,
                    PelEntry {
                        consumer: consumer.into(),
                        delivery_time_ms: now_ms,
                        delivery_count: 1,
                    },
                );
            }
        }
        g.last_delivered_id = last_id;
        g.entries_read += out.len() as u64;
        Ok((out, last_id))
    }

    /// Reads pending entries (`id > after_id`) owned by `consumer`. Returns `Err(NoGroup)` if group missing.
    pub fn xreadgroup_history(
        &mut self,
        group: &[u8],
        consumer: &[u8],
        after_id: StreamId,
        count: Option<usize>,
        now_ms: u64,
    ) -> Result<Vec<StreamHistoryOut>, NoGroup> {
        let Some(g) = self.groups.get_mut(group) else {
            return Err(NoGroup);
        };
        Self::ensure_consumer(g, &mut self.data_mem, consumer, now_ms);
        let limit = count.unwrap_or(usize::MAX);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for (&id, pel) in g.pel.range((Bound::Excluded(after_id), Bound::Unbounded)) {
            if pel.consumer.as_ref() != consumer {
                continue;
            }
            let fields = self.entries.get(&id).map(|f| clone_fields(f));
            out.push((id, fields));
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    /// Replays a `WalOp::StreamGroupRead` deterministically.
    pub fn replay_group_read(
        &mut self,
        group: &[u8],
        consumer: &[u8],
        ids: &[StreamId],
        last_delivered_id: StreamId,
        noack: bool,
        now_ms: u64,
    ) {
        let Some(g) = self.groups.get_mut(group) else {
            return;
        };
        Self::ensure_consumer(g, &mut self.data_mem, consumer, now_ms);
        if !noack {
            for &id in ids {
                if !g.pel.contains_key(&id) {
                    if let Some(c) = g.consumers.get_mut(consumer) {
                        c.pel_count += 1;
                    }
                    self.data_mem += pel_mem(consumer);
                    g.pel.insert(
                        id,
                        PelEntry {
                            consumer: consumer.into(),
                            delivery_time_ms: now_ms,
                            delivery_count: 1,
                        },
                    );
                }
            }
        }
        if last_delivered_id > g.last_delivered_id {
            g.last_delivered_id = last_delivered_id;
        }
        g.entries_read += ids.len() as u64;
    }

    pub fn xack(&mut self, group: &[u8], ids: &[StreamId]) -> usize {
        let Some(g) = self.groups.get_mut(group) else {
            return 0;
        };
        let mut acked = 0usize;
        for &id in ids {
            if let Some(pel) = g.pel.remove(&id) {
                if let Some(c) = g.consumers.get_mut(pel.consumer.as_ref()) {
                    c.pel_count = c.pel_count.saturating_sub(1);
                }
                self.data_mem -= pel_mem(&pel.consumer);
                acked += 1;
            }
        }
        acked
    }

    pub fn xpending_summary(&self, group: &[u8]) -> Result<PendingSummary, NoGroup> {
        let Some(g) = self.groups.get(group) else {
            return Err(NoGroup);
        };
        if g.pel.is_empty() {
            return Ok(PendingSummary {
                count: 0,
                min_id: None,
                max_id: None,
                consumers: Vec::new(),
            });
        }
        let min_id = g.pel.keys().next().copied();
        let max_id = g.pel.keys().next_back().copied();
        let mut consumers: Vec<(Vec<u8>, usize)> = g
            .consumers
            .iter()
            .filter(|(_, c)| c.pel_count > 0)
            .map(|(name, c)| (name.to_vec(), c.pel_count))
            .collect();
        consumers.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(PendingSummary {
            count: g.pel.len(),
            min_id,
            max_id,
            consumers,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn xpending_range(
        &self,
        group: &[u8],
        start: StreamId,
        start_excl: bool,
        end: StreamId,
        end_excl: bool,
        count: usize,
        consumer: Option<&[u8]>,
        min_idle_ms: Option<u64>,
        now_ms: u64,
    ) -> Result<Vec<PendingDetail>, NoGroup> {
        let Some(g) = self.groups.get(group) else {
            return Err(NoGroup);
        };
        if count == 0 || start > end || (start == end && (start_excl || end_excl)) {
            return Ok(Vec::new());
        }
        let lower = if start_excl {
            Bound::Excluded(start)
        } else {
            Bound::Included(start)
        };
        let upper = if end_excl {
            Bound::Excluded(end)
        } else {
            Bound::Included(end)
        };
        let mut out = Vec::new();
        for (&id, pel) in g.pel.range((lower, upper)) {
            if consumer.is_some_and(|c| pel.consumer.as_ref() != c) {
                continue;
            }
            let idle_ms = now_ms.saturating_sub(pel.delivery_time_ms);
            if min_idle_ms.is_some_and(|min| idle_ms < min) {
                continue;
            }
            out.push(PendingDetail {
                id,
                consumer: pel.consumer.to_vec(),
                idle_ms,
                delivery_count: pel.delivery_count,
            });
            if out.len() >= count {
                break;
            }
        }
        Ok(out)
    }

    pub fn xclaim(
        &mut self,
        group: &[u8],
        consumer: &[u8],
        min_idle_ms: u64,
        ids: &[StreamId],
        opts: XClaimOpts,
        now_ms: u64,
    ) -> Result<XClaimResult, NoGroup> {
        let Some(g) = self.groups.get_mut(group) else {
            return Err(NoGroup);
        };
        let mut claimed = Vec::new();
        let mut wal_updates = Vec::new();
        let mut wal_deletes = Vec::new();
        let delivery_time = opts.delivery_time(now_ms);

        for &id in ids {
            if let Some(pel) = g.pel.get(&id) {
                let idle = now_ms.saturating_sub(pel.delivery_time_ms);
                if idle < min_idle_ms {
                    continue;
                }
                let entry_fields = self.entries.get(&id).map(|f| clone_fields(f));
                if entry_fields.is_none() && !opts.justid {
                    let removed = g.pel.remove(&id).unwrap();
                    if let Some(old_c) = g.consumers.get_mut(removed.consumer.as_ref()) {
                        old_c.pel_count = old_c.pel_count.saturating_sub(1);
                    }
                    self.data_mem -= pel_mem(&removed.consumer);
                    wal_deletes.push(id);
                    continue;
                }
                Self::ensure_consumer(g, &mut self.data_mem, consumer, now_ms);
                let pel_mut = g.pel.get_mut(&id).unwrap();
                let old_consumer = std::mem::replace(&mut pel_mut.consumer, consumer.into());
                if old_consumer.as_ref() != consumer {
                    self.data_mem = self.data_mem - pel_mem(&old_consumer) + pel_mem(consumer);
                    if let Some(old_c) = g.consumers.get_mut(old_consumer.as_ref()) {
                        old_c.pel_count = old_c.pel_count.saturating_sub(1);
                    }
                    if let Some(new_c) = g.consumers.get_mut(consumer) {
                        new_c.pel_count += 1;
                    }
                }
                pel_mut.delivery_time_ms = delivery_time;
                pel_mut.delivery_count = opts.retrycount.unwrap_or(pel_mut.delivery_count + 1);
                wal_updates.push((id, pel_mut.delivery_time_ms, pel_mut.delivery_count));
                claimed.push((id, entry_fields.unwrap_or_default()));
            } else if opts.force {
                let Some(fields) = self.entries.get(&id).map(|f| clone_fields(f)) else {
                    continue;
                };
                let c = Self::ensure_consumer(g, &mut self.data_mem, consumer, now_ms);
                c.pel_count += 1;
                let delivery_count = opts.retrycount.unwrap_or(1);
                self.data_mem += pel_mem(consumer);
                g.pel.insert(
                    id,
                    PelEntry {
                        consumer: consumer.into(),
                        delivery_time_ms: delivery_time,
                        delivery_count,
                    },
                );
                wal_updates.push((id, delivery_time, delivery_count));
                claimed.push((id, fields));
            }
        }
        Ok(XClaimResult {
            claimed,
            wal_updates,
            wal_deletes,
        })
    }

    pub fn replay_claim(
        &mut self,
        group: &[u8],
        consumer: &[u8],
        updates: &[(StreamId, u64, u64)],
        deletes: &[StreamId],
        now_ms: u64,
    ) {
        let Some(g) = self.groups.get_mut(group) else {
            return;
        };
        for &id in deletes {
            if let Some(removed) = g.pel.remove(&id) {
                if let Some(old_c) = g.consumers.get_mut(removed.consumer.as_ref()) {
                    old_c.pel_count = old_c.pel_count.saturating_sub(1);
                }
                self.data_mem -= pel_mem(&removed.consumer);
            }
        }
        if updates.is_empty() {
            return;
        }
        Self::ensure_consumer(g, &mut self.data_mem, consumer, now_ms);
        for &(id, delivery_time_ms, delivery_count) in updates {
            if let Some(pel) = g.pel.get_mut(&id) {
                let old_consumer = std::mem::replace(&mut pel.consumer, consumer.into());
                if old_consumer.as_ref() != consumer {
                    self.data_mem = self.data_mem - pel_mem(&old_consumer) + pel_mem(consumer);
                    if let Some(old_c) = g.consumers.get_mut(old_consumer.as_ref()) {
                        old_c.pel_count = old_c.pel_count.saturating_sub(1);
                    }
                    if let Some(new_c) = g.consumers.get_mut(consumer) {
                        new_c.pel_count += 1;
                    }
                }
                pel.delivery_time_ms = delivery_time_ms;
                pel.delivery_count = delivery_count;
            } else {
                if let Some(c) = g.consumers.get_mut(consumer) {
                    c.pel_count += 1;
                }
                self.data_mem += pel_mem(consumer);
                g.pel.insert(
                    id,
                    PelEntry {
                        consumer: consumer.into(),
                        delivery_time_ms,
                        delivery_count,
                    },
                );
            }
        }
    }

    pub fn xinfo_stream(&self) -> StreamInfo {
        let first_entry = self
            .entries
            .first_key_value()
            .map(|(&id, f)| (id, clone_fields(f)));
        let last_entry = self
            .entries
            .last_key_value()
            .map(|(&id, f)| (id, clone_fields(f)));
        StreamInfo {
            length: self.entries.len(),
            last_generated_id: self.last_generated_id,
            max_deleted_entry_id: self.max_deleted_entry_id,
            entries_added: self.entries_added,
            recorded_first_entry_id: self.recorded_first_entry_id,
            groups: self.groups.len(),
            first_entry,
            last_entry,
        }
    }

    pub fn xinfo_groups(&self) -> Vec<StreamGroupInfo> {
        let mut out: Vec<StreamGroupInfo> = self
            .groups
            .iter()
            .map(|(name, g)| {
                let lag = if g.last_delivered_id >= self.last_generated_id {
                    0
                } else {
                    self.entries_added.saturating_sub(g.entries_read)
                };
                StreamGroupInfo {
                    name: name.to_vec(),
                    consumers: g.consumers.len(),
                    pending: g.pel.len(),
                    last_delivered_id: g.last_delivered_id,
                    entries_read: g.entries_read,
                    lag,
                }
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn xinfo_consumers(
        &self,
        group: &[u8],
        now_ms: u64,
    ) -> Result<Vec<StreamConsumerInfo>, NoGroup> {
        let Some(g) = self.groups.get(group) else {
            return Err(NoGroup);
        };
        let mut out: Vec<StreamConsumerInfo> = g
            .consumers
            .iter()
            .map(|(name, c)| StreamConsumerInfo {
                name: name.to_vec(),
                pending: c.pel_count,
                idle_ms: now_ms.saturating_sub(c.seen_time_ms),
                inactive_ms: now_ms.saturating_sub(c.active_time_ms),
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    pub fn snapshot(&self) -> StreamSnap {
        let entries = self
            .entries
            .iter()
            .map(|(&id, f)| (id, clone_fields(f)))
            .collect();
        let mut groups: Vec<StreamGroupSnap> = self
            .groups
            .iter()
            .map(|(name, g)| {
                let consumers = g
                    .consumers
                    .iter()
                    .map(|(cname, c)| (cname.to_vec(), c.seen_time_ms, c.active_time_ms))
                    .collect();
                let pel = g
                    .pel
                    .iter()
                    .map(|(&id, p)| {
                        (
                            id,
                            p.consumer.to_vec(),
                            p.delivery_time_ms,
                            p.delivery_count,
                        )
                    })
                    .collect();
                StreamGroupSnap {
                    name: name.to_vec(),
                    last_delivered_id: g.last_delivered_id,
                    entries_read: g.entries_read,
                    consumers,
                    pel,
                }
            })
            .collect();
        groups.sort_by(|a, b| a.name.cmp(&b.name));
        StreamSnap {
            last_generated_id: self.last_generated_id,
            max_deleted_entry_id: self.max_deleted_entry_id,
            recorded_first_entry_id: self.recorded_first_entry_id,
            entries_added: self.entries_added,
            entries,
            groups,
        }
    }

    pub fn restore(&mut self, snap: &StreamSnap) {
        self.initialized = true;
        self.entries.clear();
        self.groups.clear();
        self.data_mem = 0;
        self.last_generated_id = snap.last_generated_id;
        self.max_deleted_entry_id = snap.max_deleted_entry_id;
        self.recorded_first_entry_id = snap.recorded_first_entry_id;
        self.entries_added = snap.entries_added;
        for (id, fields) in &snap.entries {
            let boxed: StreamFields = fields
                .iter()
                .map(|(f, v)| (f.as_slice().into(), v.as_slice().into()))
                .collect();
            self.data_mem += entry_mem(&boxed);
            self.entries.insert(*id, boxed);
        }
        for gs in &snap.groups {
            let mut consumers = HashMap::new();
            for (cname, seen, active) in &gs.consumers {
                self.data_mem += consumer_mem(cname);
                consumers.insert(
                    cname.as_slice().into(),
                    StreamConsumer {
                        seen_time_ms: *seen,
                        active_time_ms: *active,
                        pel_count: 0,
                    },
                );
            }
            let mut pel = BTreeMap::new();
            for (id, cname, delivery_time_ms, delivery_count) in &gs.pel {
                if !consumers.contains_key(cname.as_slice()) {
                    self.data_mem += consumer_mem(cname);
                    consumers.insert(
                        cname.as_slice().into(),
                        StreamConsumer {
                            seen_time_ms: *delivery_time_ms,
                            active_time_ms: *delivery_time_ms,
                            pel_count: 0,
                        },
                    );
                }
                if let Some(c) = consumers.get_mut(cname.as_slice()) {
                    c.pel_count += 1;
                }
                self.data_mem += pel_mem(cname);
                pel.insert(
                    *id,
                    PelEntry {
                        consumer: cname.as_slice().into(),
                        delivery_time_ms: *delivery_time_ms,
                        delivery_count: *delivery_count,
                    },
                );
            }
            self.data_mem += group_mem(&gs.name);
            self.groups.insert(
                gs.name.as_slice().into(),
                StreamGroup {
                    last_delivered_id: gs.last_delivered_id,
                    entries_read: gs.entries_read,
                    pel,
                    consumers,
                },
            );
        }
    }
}
