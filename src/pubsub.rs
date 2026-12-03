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
    tx: mpsc::Sender<PubSubMsg>,
    evicted: Arc<AtomicBool>,
    channels: HashSet<Vec<u8>, RandomState>,
    patterns: HashSet<Vec<u8>, RandomState>,
}

struct PubSubInner {
    channels: HashMap<Vec<u8>, HashMap<u64, SubTarget, RandomState>, RandomState>,
    patterns: HashMap<Vec<u8>, HashMap<u64, SubTarget, RandomState>, RandomState>,
    clients: HashMap<u64, ClientSubs, RandomState>,
    total_patterns: usize,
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
            hasher,
        }
    }

    fn ensure_client(&mut self, client_id: u64) -> Option<SubHandle> {
        if self.clients.contains_key(&client_id) {
            return None;
        }
        let (tx, rx) = mpsc::channel(PUBSUB_CHANNEL_CAP);
        let evicted = Arc::new(AtomicBool::new(false));
        self.clients.insert(
            client_id,
            ClientSubs {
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
            if let Some(subs) = self.channels.get_mut(&ch) {
                subs.remove(&client_id);
                if subs.is_empty() {
                    self.channels.remove(&ch);
                }
            }
        }
        for pat in client.patterns {
            if let Some(subs) = self.patterns.get_mut(&pat)
                && subs.remove(&client_id).is_some()
            {
                self.total_patterns = self.total_patterns.saturating_sub(1);
                if subs.is_empty() {
                    self.patterns.remove(&pat);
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

    pub fn subscribe(
        &self,
        client_id: u64,
        channels: &[&[u8]],
    ) -> (Option<SubHandle>, Vec<(Vec<u8>, usize)>) {
        let mut inner = self.inner.write();
        let hasher = inner.hasher.clone();
        let handle = inner.ensure_client(client_id);
        let (tx, evicted) = {
            let c = inner.clients.get(&client_id).unwrap();
            (c.tx.clone(), Arc::clone(&c.evicted))
        };
        let mut out = Vec::with_capacity(channels.len());
        for &ch in channels {
            let ch_vec = ch.to_vec();
            let total = {
                let c = inner.clients.get_mut(&client_id).unwrap();
                c.channels.insert(ch_vec.clone());
                c.channels.len() + c.patterns.len()
            };
            inner
                .channels
                .entry(ch_vec.clone())
                .or_insert_with(|| HashMap::with_hasher(hasher.clone()))
                .insert(
                    client_id,
                    SubTarget {
                        tx: tx.clone(),
                        evicted: Arc::clone(&evicted),
                    },
                );
            out.push((ch_vec, total));
        }
        self.active_clients.store(inner.clients.len(), Relaxed);
        (handle, out)
    }

    pub fn psubscribe(
        &self,
        client_id: u64,
        patterns: &[&[u8]],
    ) -> (Option<SubHandle>, Vec<(Vec<u8>, usize)>) {
        let mut inner = self.inner.write();
        let hasher = inner.hasher.clone();
        let handle = inner.ensure_client(client_id);
        let (tx, evicted) = {
            let c = inner.clients.get(&client_id).unwrap();
            (c.tx.clone(), Arc::clone(&c.evicted))
        };
        let mut out = Vec::with_capacity(patterns.len());
        for &pat in patterns {
            let pat_vec = pat.to_vec();
            let (inserted, total) = {
                let c = inner.clients.get_mut(&client_id).unwrap();
                let inserted = c.patterns.insert(pat_vec.clone());
                (inserted, c.channels.len() + c.patterns.len())
            };
            if inserted {
                inner.total_patterns += 1;
                inner
                    .patterns
                    .entry(pat_vec.clone())
                    .or_insert_with(|| HashMap::with_hasher(hasher.clone()))
                    .insert(
                        client_id,
                        SubTarget {
                            tx: tx.clone(),
                            evicted: Arc::clone(&evicted),
                        },
                    );
            }
            out.push((pat_vec, total));
        }
        self.active_clients.store(inner.clients.len(), Relaxed);
        (handle, out)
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
            let drained: Vec<Vec<u8>> = {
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
                    if let Some(subs) = inner.channels.get_mut(&ch) {
                        subs.remove(&client_id);
                        if subs.is_empty() {
                            inner.channels.remove(&ch);
                        }
                    }
                    rem -= 1;
                    out.push((Some(ch), rem));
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
                if removed && let Some(subs) = inner.channels.get_mut(ch) {
                    subs.remove(&client_id);
                    if subs.is_empty() {
                        inner.channels.remove(ch);
                    }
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
            let drained: Vec<Vec<u8>> = {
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
                        if subs.is_empty() {
                            inner.patterns.remove(&pat);
                        }
                        true
                    } else {
                        false
                    };
                    if removed_sub {
                        inner.total_patterns = inner.total_patterns.saturating_sub(1);
                    }
                    rem -= 1;
                    out.push((Some(pat), rem));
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
                    if subs.is_empty() {
                        inner.patterns.remove(pat);
                    }
                    true
                } else {
                    false
                };
                if removed_sub {
                    inner.total_patterns = inner.total_patterns.saturating_sub(1);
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
            .cloned()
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
