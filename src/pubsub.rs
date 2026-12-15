//! In-memory PUB/SUB broker with exact channels, glob patterns, and bounded per-client delivery.

use ahash::RandomState;
use bytes::Bytes;
use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{
    AtomicBool, AtomicUsize,
    Ordering::{Relaxed, Release},
};
use tokio::sync::mpsc;

/// Bounded per-subscriber queue capacity before a slow consumer is disconnected.
pub const PUBSUB_CHANNEL_CAP: usize = 1024;
/// Maximum byte length of a PUB/SUB channel name or pattern.
pub const MAX_CHANNEL_NAME_LEN: usize = 4096;
/// Maximum active channel + pattern subscriptions per client.
pub const MAX_SUBS_PER_CLIENT: usize = 1024;
/// Maximum total active subscriptions across all clients.
pub const MAX_GLOBAL_SUBS: usize = 100_000;
/// Maximum total unique channel/pattern name bytes held across global pub/sub maps.
pub const MAX_GLOBAL_SUB_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug)]
pub enum PubSubMsg {
    Message {
        channel: Bytes,
        payload: Bytes,
    },
    PMessage {
        pattern: Bytes,
        channel: Bytes,
        payload: Bytes,
    },
}

/// Result returned by [`PubSub::subscribe`] and [`PubSub::psubscribe`].
pub type SubResult = Result<(Option<SubHandle>, Vec<(Vec<u8>, usize)>), &'static str>;

/// Receiver half and slow-consumer flag handed to a connection loop upon its first subscription.
pub struct SubHandle {
    pub rx: mpsc::Receiver<PubSubMsg>,
    pub evicted: Arc<AtomicBool>,
}

#[derive(Clone)]
struct SubTarget {
    tx: mpsc::Sender<PubSubMsg>,
    evicted: Arc<AtomicBool>,
}

struct ClientSubs {
    username: String,
    tx: mpsc::Sender<PubSubMsg>,
    evicted: Arc<AtomicBool>,
    channels: HashSet<Arc<[u8]>, RandomState>,
    patterns: HashSet<Arc<[u8]>, RandomState>,
}

struct PubSubInner {
    channels: HashMap<Arc<[u8]>, HashMap<u64, SubTarget, RandomState>, RandomState>,
    patterns: HashMap<Arc<[u8]>, HashMap<u64, SubTarget, RandomState>, RandomState>,
    clients: HashMap<u64, ClientSubs, RandomState>,
    total_patterns: usize,
    total_subs: usize,
    total_name_bytes: usize,
    hasher: RandomState,
}

impl PubSubInner {
    fn new() -> Self {
        let hasher = RandomState::new();
        Self {
            channels: HashMap::with_hasher(hasher.clone()),
            patterns: HashMap::with_hasher(hasher.clone()),
            clients: HashMap::with_hasher(hasher.clone()),
            total_patterns: 0,
            total_subs: 0,
            total_name_bytes: 0,
            hasher,
        }
    }

    fn validate_addition(
        &self,
        client_id: u64,
        items: &[&[u8]],
        is_pattern: bool,
    ) -> Result<(), &'static str> {
        let existing = self.clients.get(&client_id);
        let existing_total = existing.map_or(0, |c| c.channels.len() + c.patterns.len());
        let mut seen: HashSet<&[u8], RandomState> = HashSet::with_hasher(self.hasher.clone());
        let mut new_count = 0usize;
        let mut new_bytes = 0usize;
        for &item in items {
            let already = existing.is_some_and(|c| {
                if is_pattern {
                    c.patterns.contains(item)
                } else {
                    c.channels.contains(item)
                }
            });
            if !already && seen.insert(item) {
                new_count += 1;
                let global_exists = if is_pattern {
                    self.patterns.contains_key(item)
                } else {
                    self.channels.contains_key(item)
                };
                if !global_exists {
                    new_bytes = new_bytes.saturating_add(item.len());
                }
            }
        }
        if existing_total.saturating_add(new_count) > MAX_SUBS_PER_CLIENT {
            return Err("ERR max number of subscriptions per client reached");
        }
        if self.total_subs.saturating_add(new_count) > MAX_GLOBAL_SUBS {
            return Err("ERR max number of global subscriptions reached");
        }
        if self.total_name_bytes.saturating_add(new_bytes) > MAX_GLOBAL_SUB_BYTES {
            return Err("ERR max global subscription memory reached");
        }
        Ok(())
    }

    fn ensure_client(&mut self, client_id: u64, username: &str) -> Option<SubHandle> {
        if let Some(c) = self.clients.get_mut(&client_id) {
            if c.username != username {
                c.username = username.to_string();
            }
            return None;
        }
        let (tx, rx) = mpsc::channel(PUBSUB_CHANNEL_CAP);
        let evicted = Arc::new(AtomicBool::new(false));
        self.clients.insert(
            client_id,
            ClientSubs {
                username: username.to_string(),
                tx,
                evicted: Arc::clone(&evicted),
                channels: HashSet::with_hasher(self.hasher.clone()),
                patterns: HashSet::with_hasher(self.hasher.clone()),
            },
        );
        Some(SubHandle { rx, evicted })
    }

    fn remove_client(&mut self, client_id: u64) {
        let Some(client) = self.clients.remove(&client_id) else {
            return;
        };
        for ch in client.channels {
            if let Some(subs) = self.channels.get_mut(&ch)
                && subs.remove(&client_id).is_some()
            {
                self.total_subs = self.total_subs.saturating_sub(1);
                if subs.is_empty() && self.channels.remove(&ch).is_some() {
                    self.total_name_bytes = self.total_name_bytes.saturating_sub(ch.len());
                }
            }
        }
        for pat in client.patterns {
            if let Some(subs) = self.patterns.get_mut(&pat)
                && subs.remove(&client_id).is_some()
            {
                self.total_patterns = self.total_patterns.saturating_sub(1);
                self.total_subs = self.total_subs.saturating_sub(1);
                if subs.is_empty() && self.patterns.remove(&pat).is_some() {
                    self.total_name_bytes = self.total_name_bytes.saturating_sub(pat.len());
                }
            }
        }
    }
}

pub struct PubSub {
    inner: RwLock<PubSubInner>,
    active_clients: AtomicUsize,
}

impl Default for PubSub {
    fn default() -> Self {
        Self::new()
    }
}

impl PubSub {
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(PubSubInner::new()),
            active_clients: AtomicUsize::new(0),
        }
    }

    pub fn subscribe(&self, client_id: u64, channels: &[&[u8]]) -> SubResult {
        self.subscribe_user(client_id, "default", channels)
    }

    pub fn subscribe_user(&self, client_id: u64, username: &str, channels: &[&[u8]]) -> SubResult {
        for &ch in channels {
            if ch.len() > MAX_CHANNEL_NAME_LEN {
                return Err("ERR channel name exceeds maximum length");
            }
        }
        let mut inner = self.inner.write();
        inner.validate_addition(client_id, channels, false)?;
        let hasher = inner.hasher.clone();
        let handle = inner.ensure_client(client_id, username);
        let (tx, evicted) = {
            let c = inner.clients.get(&client_id).unwrap();
            (c.tx.clone(), Arc::clone(&c.evicted))
        };
        let mut out = Vec::with_capacity(channels.len());
        for &ch in channels {
            let ch_arc: Arc<[u8]> = inner
                .channels
                .get_key_value(ch)
                .map(|(k, _)| Arc::clone(k))
                .unwrap_or_else(|| Arc::from(ch));
            let (inserted, total) = {
                let c = inner.clients.get_mut(&client_id).unwrap();
                let inserted = c.channels.insert(Arc::clone(&ch_arc));
                (inserted, c.channels.len() + c.patterns.len())
            };
            if inserted {
                inner.total_subs += 1;
                let mut added_new_key = false;
                let subs = inner
                    .channels
                    .entry(Arc::clone(&ch_arc))
                    .or_insert_with(|| {
                        added_new_key = true;
                        HashMap::with_hasher(hasher.clone())
                    });
                subs.insert(
                    client_id,
                    SubTarget {
                        tx: tx.clone(),
                        evicted: Arc::clone(&evicted),
                    },
                );
                if added_new_key {
                    inner.total_name_bytes = inner.total_name_bytes.saturating_add(ch_arc.len());
                }
            }
            out.push((ch_arc.to_vec(), total));
        }
        self.active_clients.store(inner.clients.len(), Relaxed);
        Ok((handle, out))
    }

    pub fn psubscribe(&self, client_id: u64, patterns: &[&[u8]]) -> SubResult {
        self.psubscribe_user(client_id, "default", patterns)
    }

    pub fn psubscribe_user(&self, client_id: u64, username: &str, patterns: &[&[u8]]) -> SubResult {
        for &pat in patterns {
            if pat.len() > MAX_CHANNEL_NAME_LEN {
                return Err("ERR pattern exceeds maximum length");
            }
        }
        let mut inner = self.inner.write();
        inner.validate_addition(client_id, patterns, true)?;
        let hasher = inner.hasher.clone();
        let handle = inner.ensure_client(client_id, username);
        let (tx, evicted) = {
            let c = inner.clients.get(&client_id).unwrap();
            (c.tx.clone(), Arc::clone(&c.evicted))
        };
        let mut out = Vec::with_capacity(patterns.len());
        for &pat in patterns {
            let pat_arc: Arc<[u8]> = inner
                .patterns
                .get_key_value(pat)
                .map(|(k, _)| Arc::clone(k))
                .unwrap_or_else(|| Arc::from(pat));
            let (inserted, total) = {
                let c = inner.clients.get_mut(&client_id).unwrap();
                let inserted = c.patterns.insert(Arc::clone(&pat_arc));
                (inserted, c.channels.len() + c.patterns.len())
            };
            if inserted {
                inner.total_patterns += 1;
                inner.total_subs += 1;
                let mut added_new_key = false;
                let subs = inner
                    .patterns
                    .entry(Arc::clone(&pat_arc))
                    .or_insert_with(|| {
                        added_new_key = true;
                        HashMap::with_hasher(hasher.clone())
                    });
                subs.insert(
                    client_id,
                    SubTarget {
                        tx: tx.clone(),
                        evicted: Arc::clone(&evicted),
                    },
                );
                if added_new_key {
                    inner.total_name_bytes = inner.total_name_bytes.saturating_add(pat_arc.len());
                }
            }
            out.push((pat_arc.to_vec(), total));
        }
        self.active_clients.store(inner.clients.len(), Relaxed);
        Ok((handle, out))
    }

    pub fn unsubscribe(&self, client_id: u64, channels: &[&[u8]]) -> Vec<(Option<Vec<u8>>, usize)> {
        let mut inner = self.inner.write();
        if !inner.clients.contains_key(&client_id) {
            return if channels.is_empty() {
                vec![(None, 0)]
            } else {
                channels.iter().map(|c| (Some(c.to_vec()), 0)).collect()
            };
        }

        let mut out = Vec::new();
        if channels.is_empty() {
            let drained: Vec<Arc<[u8]>> = {
                let c = inner.clients.get_mut(&client_id).unwrap();
                c.channels.drain().collect()
            };
            if drained.is_empty() {
                let total = inner.clients.get(&client_id).unwrap().patterns.len();
                out.push((None, total));
            } else {
                let pat_count = inner.clients.get(&client_id).unwrap().patterns.len();
                let mut rem = drained.len() + pat_count;
                for ch in drained {
                    let removed_sub = if let Some(subs) = inner.channels.get_mut(&ch)
                        && subs.remove(&client_id).is_some()
                    {
                        if subs.is_empty() && inner.channels.remove(&ch).is_some() {
                            inner.total_name_bytes =
                                inner.total_name_bytes.saturating_sub(ch.len());
                        }
                        true
                    } else {
                        false
                    };
                    if removed_sub {
                        inner.total_subs = inner.total_subs.saturating_sub(1);
                    }
                    rem -= 1;
                    out.push((Some(ch.to_vec()), rem));
                }
            }
        } else {
            for &ch in channels {
                let removed = inner
                    .clients
                    .get_mut(&client_id)
                    .unwrap()
                    .channels
                    .remove(ch);
                let removed_sub = if removed
                    && let Some(subs) = inner.channels.get_mut(ch)
                    && subs.remove(&client_id).is_some()
                {
                    if subs.is_empty() && inner.channels.remove(ch).is_some() {
                        inner.total_name_bytes = inner.total_name_bytes.saturating_sub(ch.len());
                    }
                    true
                } else {
                    false
                };
                if removed_sub {
                    inner.total_subs = inner.total_subs.saturating_sub(1);
                }
                let total = {
                    let c = inner.clients.get(&client_id).unwrap();
                    c.channels.len() + c.patterns.len()
                };
                out.push((Some(ch.to_vec()), total));
            }
        }

        if let Some(c) = inner.clients.get(&client_id)
            && c.channels.is_empty()
            && c.patterns.is_empty()
        {
            inner.clients.remove(&client_id);
        }
        self.active_clients.store(inner.clients.len(), Relaxed);
        out
    }

    pub fn punsubscribe(
        &self,
        client_id: u64,
        patterns: &[&[u8]],
    ) -> Vec<(Option<Vec<u8>>, usize)> {
        let mut inner = self.inner.write();
        if !inner.clients.contains_key(&client_id) {
            return if patterns.is_empty() {
                vec![(None, 0)]
            } else {
                patterns.iter().map(|p| (Some(p.to_vec()), 0)).collect()
            };
        }

        let mut out = Vec::new();
        if patterns.is_empty() {
            let drained: Vec<Arc<[u8]>> = {
                let c = inner.clients.get_mut(&client_id).unwrap();
                c.patterns.drain().collect()
            };
            if drained.is_empty() {
                let total = inner.clients.get(&client_id).unwrap().channels.len();
                out.push((None, total));
            } else {
                let ch_count = inner.clients.get(&client_id).unwrap().channels.len();
                let mut rem = drained.len() + ch_count;
                for pat in drained {
                    let removed_sub = if let Some(subs) = inner.patterns.get_mut(&pat)
                        && subs.remove(&client_id).is_some()
                    {
                        if subs.is_empty() && inner.patterns.remove(&pat).is_some() {
                            inner.total_name_bytes =
                                inner.total_name_bytes.saturating_sub(pat.len());
                        }
                        true
                    } else {
                        false
                    };
                    if removed_sub {
                        inner.total_patterns = inner.total_patterns.saturating_sub(1);
                        inner.total_subs = inner.total_subs.saturating_sub(1);
                    }
                    rem -= 1;
                    out.push((Some(pat.to_vec()), rem));
                }
            }
        } else {
            for &pat in patterns {
                let removed = inner
                    .clients
                    .get_mut(&client_id)
                    .unwrap()
                    .patterns
                    .remove(pat);
                let removed_sub = if removed
                    && let Some(subs) = inner.patterns.get_mut(pat)
                    && subs.remove(&client_id).is_some()
                {
                    if subs.is_empty() && inner.patterns.remove(pat).is_some() {
                        inner.total_name_bytes = inner.total_name_bytes.saturating_sub(pat.len());
                    }
                    true
                } else {
                    false
                };
                if removed_sub {
                    inner.total_patterns = inner.total_patterns.saturating_sub(1);
                    inner.total_subs = inner.total_subs.saturating_sub(1);
                }
                let total = {
                    let c = inner.clients.get(&client_id).unwrap();
                    c.channels.len() + c.patterns.len()
                };
                out.push((Some(pat.to_vec()), total));
            }
        }

        if let Some(c) = inner.clients.get(&client_id)
            && c.channels.is_empty()
            && c.patterns.is_empty()
        {
            inner.clients.remove(&client_id);
        }
        self.active_clients.store(inner.clients.len(), Relaxed);
        out
    }

    pub fn unsubscribe_all(&self, client_id: u64) {
        if self.active_clients.load(Relaxed) == 0 {
            return;
        }
        let mut inner = self.inner.write();
        inner.remove_client(client_id);
        self.active_clients.store(inner.clients.len(), Relaxed);
    }

    /// Disconnects and unsubscribes all live pub/sub sessions authenticated as `username`.
    pub fn disconnect_user(&self, username: &str) {
        if self.active_clients.load(Relaxed) == 0 {
            return;
        }
        let mut inner = self.inner.write();
        let matching: Vec<u64> = inner
            .clients
            .iter()
            .filter(|(_, c)| c.username == username)
            .map(|(&cid, _)| cid)
            .collect();
        for cid in matching {
            if let Some(c) = inner.clients.get(&cid) {
                c.evicted.store(true, Release);
            }
            inner.remove_client(cid);
        }
        self.active_clients.store(inner.clients.len(), Relaxed);
    }

    pub fn publish(&self, channel: &[u8], payload: &[u8]) -> usize {
        if self.active_clients.load(Relaxed) == 0 {
            return 0;
        }
        let ch_bytes = Bytes::copy_from_slice(channel);
        let pl_bytes = Bytes::copy_from_slice(payload);
        let mut delivered = 0usize;
        let mut slow_clients: Vec<u64> = Vec::new();
        {
            let inner = self.inner.read();
            if let Some(subs) = inner.channels.get(channel) {
                for (&cid, target) in subs {
                    if target.evicted.load(Relaxed) {
                        slow_clients.push(cid);
                        continue;
                    }
                    let msg = PubSubMsg::Message {
                        channel: ch_bytes.clone(),
                        payload: pl_bytes.clone(),
                    };
                    match target.tx.try_send(msg) {
                        Ok(()) => delivered += 1,
                        Err(_) => {
                            target.evicted.store(true, Release);
                            slow_clients.push(cid);
                        }
                    }
                }
            }
            for (pat, subs) in &inner.patterns {
                if !crate::util::glob_match(pat, channel, false) {
                    continue;
                }
                let pat_bytes = Bytes::copy_from_slice(pat);
                for (&cid, target) in subs {
                    if target.evicted.load(Relaxed) {
                        slow_clients.push(cid);
                        continue;
                    }
                    let msg = PubSubMsg::PMessage {
                        pattern: pat_bytes.clone(),
                        channel: ch_bytes.clone(),
                        payload: pl_bytes.clone(),
                    };
                    match target.tx.try_send(msg) {
                        Ok(()) => delivered += 1,
                        Err(_) => {
                            target.evicted.store(true, Release);
                            slow_clients.push(cid);
                        }
                    }
                }
            }
        }
        if !slow_clients.is_empty() {
            slow_clients.sort_unstable();
            slow_clients.dedup();
            let mut inner = self.inner.write();
            for cid in slow_clients {
                if let Some(c) = inner.clients.get(&cid) {
                    c.evicted.store(true, Release);
                }
                inner.remove_client(cid);
            }
            self.active_clients.store(inner.clients.len(), Relaxed);
        }
        delivered
    }

    pub fn channels(&self, pattern: Option<&[u8]>) -> Vec<Vec<u8>> {
        if self.active_clients.load(Relaxed) == 0 {
            return Vec::new();
        }
        let inner = self.inner.read();
        inner
            .channels
            .keys()
            .filter(|ch| pattern.is_none_or(|pat| crate::util::glob_match(pat, ch, false)))
            .map(|ch| ch.to_vec())
            .collect()
    }

    pub fn numsub(&self, channels: &[&[u8]]) -> Vec<(Vec<u8>, usize)> {
        if self.active_clients.load(Relaxed) == 0 {
            return channels.iter().map(|c| (c.to_vec(), 0)).collect();
        }
        let inner = self.inner.read();
        channels
            .iter()
            .map(|&ch| (ch.to_vec(), inner.channels.get(ch).map_or(0, HashMap::len)))
            .collect()
    }

    pub fn numpat(&self) -> usize {
        if self.active_clients.load(Relaxed) == 0 {
            return 0;
        }
        self.inner.read().total_patterns
    }

    /// Counts pattern subscriptions matching `allow(pattern)`.
    pub fn numpat_filtered(&self, mut allow: impl FnMut(&[u8]) -> bool) -> usize {
        if self.active_clients.load(Relaxed) == 0 {
            return 0;
        }
        let inner = self.inner.read();
        inner
            .patterns
            .iter()
            .filter(|(pat, _)| allow(pat))
            .map(|(_, subs)| subs.len())
            .sum()
    }
}

/// Encodes a delivered pub/sub message into a RESP2 array (`*`) or RESP3 push (`>`) frame.
pub fn write_msg(out: &mut Vec<u8>, msg: &PubSubMsg, resp3: bool) {
    match msg {
        PubSubMsg::Message { channel, payload } => {
            crate::protocol::reply::push(out, 3, resp3);
            crate::protocol::reply::bulk(out, b"message");
            crate::protocol::reply::bulk(out, channel);
            crate::protocol::reply::bulk(out, payload);
        }
        PubSubMsg::PMessage {
            pattern,
            channel,
            payload,
        } => {
            crate::protocol::reply::push(out, 4, resp3);
            crate::protocol::reply::bulk(out, b"pmessage");
            crate::protocol::reply::bulk(out, pattern);
            crate::protocol::reply::bulk(out, channel);
            crate::protocol::reply::bulk(out, payload);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_limits_reject_atomically_without_partial_state() {
        let ps = PubSub::new();
        let oversized = vec![b'c'; MAX_CHANNEL_NAME_LEN + 1];
        assert!(ps.subscribe(1, &[b"ok", oversized.as_slice()]).is_err());
        assert!(ps.channels(None).is_empty());

        let mut too_many = Vec::new();
        for i in 0..=MAX_SUBS_PER_CLIENT {
            too_many.push(format!("ch:{i}").into_bytes());
        }
        let refs: Vec<&[u8]> = too_many.iter().map(Vec::as_slice).collect();
        assert!(ps.subscribe(1, &refs).is_err());
        assert!(ps.channels(None).is_empty());

        let first_batch: Vec<Vec<u8>> = (0..100).map(|i| format!("ok:{i}").into_bytes()).collect();
        let first_refs: Vec<&[u8]> = first_batch.iter().map(Vec::as_slice).collect();
        assert!(ps.subscribe(1, &first_refs).is_ok());
        assert_eq!(ps.channels(None).len(), 100);

        // Exceeding per-client limit on second call keeps only the first 100.
        let overflow_batch: Vec<Vec<u8>> = (0..MAX_SUBS_PER_CLIENT)
            .map(|i| format!("over:{i}").into_bytes())
            .collect();
        let over_refs: Vec<&[u8]> = overflow_batch.iter().map(Vec::as_slice).collect();
        assert!(ps.psubscribe(1, &over_refs).is_err());
        assert_eq!(ps.numpat(), 0);
        assert_eq!(ps.channels(None).len(), 100);
    }

    #[test]
    fn global_sub_bytes_cap_tracks_insert_and_unsubscribe_and_numpat_filtered() {
        let ps = PubSub::new();
        // 5 clients * 1024 channels * 4096 bytes = 20 MiB > 16 MiB MAX_GLOBAL_SUB_BYTES.
        for client_id in 1..=4u64 {
            let batch: Vec<Vec<u8>> = (0..1024)
                .map(|i| {
                    let mut name = format!("c{client_id}:{i}:").into_bytes();
                    name.resize(MAX_CHANNEL_NAME_LEN, b'x');
                    name
                })
                .collect();
            let refs: Vec<&[u8]> = batch.iter().map(Vec::as_slice).collect();
            assert!(ps.subscribe(client_id, &refs).is_ok());
        }
        // 5th client with a single new 4KiB channel would push total_name_bytes past 16 MiB.
        let mut extra = b"c5:0:".to_vec();
        extra.resize(MAX_CHANNEL_NAME_LEN, b'y');
        assert!(ps.subscribe(5, &[extra.as_slice()]).is_err());

        // Unsubscribing client 1 frees 4 MiB, allowing client 5 to subscribe.
        ps.unsubscribe_all(1);
        assert!(ps.subscribe(5, &[extra.as_slice()]).is_ok());

        // Shared channel allocation does not add global bytes when already subscribed by another client.
        assert!(ps.subscribe(6, &[extra.as_slice()]).is_ok());

        // numpat_filtered filters active pattern subscriptions.
        assert!(ps.psubscribe(10, &[b"events:*", b"secret:*"]).is_ok());
        assert!(ps.psubscribe(11, &[b"events:*"]).is_ok());
        assert_eq!(ps.numpat_filtered(|pat| pat.starts_with(b"events:")), 2);
        assert_eq!(ps.numpat_filtered(|pat| pat.starts_with(b"secret:")), 1);
    }
}
