//! Distributed Redis Cluster mode: 16,384 hash slots, topology, gossip state, and failover.

pub mod bus;
pub mod slot;

use crate::commands::Shared;
use crate::config::Config;
use crate::replication::generate_repl_id;
use parking_lot::RwLock;
use slot::{BITMAP_WORDS, SLOTS, bitmap_to_ranges, ranges_to_bitmap};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::atomic::{
    AtomicBool, AtomicU16, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

pub const NO_OWNER: u16 = u16::MAX;
pub const MAX_CLUSTER_NODES: usize = 1024;
const MAX_GOSSIP_OTHERS: usize = 64;
const MAX_EPOCH_JUMP: u64 = 1_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NodeRole {
    Primary,
    Replica,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LinkState {
    Connected,
    Disconnected,
}

impl LinkState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::Disconnected => "disconnected",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FailoverMode {
    Graceful,
    Force,
    Takeover,
}

#[derive(Clone, Debug)]
pub struct ManualFailover {
    pub mode: FailoverMode,
    pub started_ms: u64,
    pub master_offset: Option<u64>,
    pub mf_ack_received: bool,
    pub auth_sent: bool,
}

#[derive(Clone, Debug)]
pub struct ClusterNode {
    pub id: String,
    pub ip: String,
    pub port: u16,
    pub bus_port: u16,
    pub is_self: bool,
    pub role: NodeRole,
    pub master_id: Option<String>,
    pub verified_replica: bool,
    pub slots: [u64; BITMAP_WORDS],
    pub config_epoch: u64,
    pub pfail: bool,
    pub fail: bool,
    pub fail_reports: HashMap<String, u64>,
    pub link_state: LinkState,
    pub first_unanswered_ping_ms: u64,
    pub last_ping_attempt_ms: u64,
    pub last_pong_rcvd_ms: u64,
    pub repl_offset: u64,
    /// Newest gossip version applied from this node's own (direct) frames.
    pub gossip_version: Option<GossipVersion>,
}

impl ClusterNode {
    fn slot_count(&self) -> usize {
        self.slots.iter().map(|w| w.count_ones() as usize).sum()
    }

    fn set_slot(&mut self, slot: u16) {
        let idx = slot as usize;
        self.slots[idx / 64] |= 1u64 << (idx % 64);
    }

    fn clear_slot(&mut self, slot: u16) {
        let idx = slot as usize;
        self.slots[idx / 64] &= !(1u64 << (idx % 64));
    }
}

#[derive(Clone, Debug)]
pub struct PendingMeet {
    pub ip: String,
    pub port: u16,
    pub bus_port: u16,
    pub last_sent_ms: u64,
}

#[derive(Clone, Debug)]
pub struct AuthRequest {
    pub epoch: u64,
    pub master_id: String,
    pub master_config_epoch: u64,
    pub repl_offset: u64,
    pub manual: bool,
}

/// `(slot_ranges, [primary, replicas...])` for `CLUSTER SHARDS`.
pub type ShardSnapshot = (Vec<(u16, u16)>, Vec<ClusterNode>);

/// Ordering stamp of a gossip snapshot, set by its sender.
///
/// Frames between two nodes are not delivered in build order: gossip frames are encoded when the
/// cron enqueues them (a new link sends a fresh handshake *before* older queued frames), and each
/// pair of nodes talks over two TCP links. `seq` grows with every snapshot of one process run;
/// `incarnation` is random per process run, so a restarted node is never mistaken for stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GossipVersion {
    pub incarnation: u64,
    pub seq: u64,
}

impl GossipVersion {
    /// Whether `self` was built before `latest` by the same process run.
    fn is_older_than(self, latest: GossipVersion) -> bool {
        self.incarnation == latest.incarnation && self.seq < latest.seq
    }
}

/// Snapshot of cluster node info exchanged over the cluster bus.
#[derive(Clone, Debug)]
pub struct GossipEntry {
    pub id: String,
    pub ip: String,
    pub port: u16,
    pub bus_port: u16,
    pub role: NodeRole,
    pub master_id: Option<String>,
    pub config_epoch: u64,
    pub pfail: bool,
    pub fail: bool,
    pub repl_offset: u64,
    pub slot_ranges: Vec<(u16, u16)>,
}

/// Decision returned by cluster routing for key-bearing commands.
#[derive(Debug, PartialEq, Eq)]
pub enum RouteDecision {
    Local,
    Moved {
        slot: u16,
        ip: String,
        port: u16,
    },
    CheckMigrating {
        slot: u16,
        ip: String,
        port: u16,
    },
    CheckImporting {
        slot: u16,
        owner_ip: String,
        owner_port: u16,
    },
    ClusterDown,
}

struct ClusterInner {
    /// `nodes[0]` is always `self`.
    nodes: Vec<ClusterNode>,
    id_to_idx: HashMap<String, u16>,
    slot_owners: Box<[u16; SLOTS]>,
    migrating: HashMap<u16, String>,
    importing: HashMap<u16, String>,
    pending_meets: Vec<PendingMeet>,
    slots_assigned: u16,
    cluster_ok: bool,
    last_voted_epoch: u64,
    failover_auth_epoch: u64,
    failover_auth_sent_ms: u64,
    failover_auth_votes: HashSet<String>,
    manual_failover: Option<ManualFailover>,
    needs_broadcast_update: bool,
    pending_fail_broadcasts: Vec<String>,
    pending_auth_req: Option<AuthRequest>,
    pending_mf_start: Option<(String, u16)>,
}

impl ClusterInner {
    fn new(self_node: ClusterNode) -> Self {
        let mut id_to_idx = HashMap::new();
        id_to_idx.insert(self_node.id.clone(), 0);
        Self {
            nodes: vec![self_node],
            id_to_idx,
            slot_owners: Box::new([NO_OWNER; SLOTS]),
            migrating: HashMap::new(),
            importing: HashMap::new(),
            pending_meets: Vec::new(),
            slots_assigned: 0,
            cluster_ok: false,
            last_voted_epoch: 0,
            failover_auth_epoch: 0,
            failover_auth_sent_ms: 0,
            failover_auth_votes: HashSet::new(),
            manual_failover: None,
            needs_broadcast_update: false,
            pending_fail_broadcasts: Vec::new(),
            pending_auth_req: None,
            pending_mf_start: None,
        }
    }

    fn recompute_health(&mut self, require_full_coverage: bool) {
        let mut assigned = 0u16;
        let mut failed_owned = false;
        for &owner_idx in self.slot_owners.iter() {
            if owner_idx != NO_OWNER {
                assigned += 1;
                if let Some(node) = self.nodes.get(owner_idx as usize)
                    && node.fail
                {
                    failed_owned = true;
                }
            }
        }
        self.slots_assigned = assigned;
        self.cluster_ok = if failed_owned {
            false
        } else if require_full_coverage {
            assigned as usize == SLOTS
        } else {
            assigned > 0
        };
    }

    fn assign_slot(&mut self, slot: u16, node_idx: u16) {
        let old = self.slot_owners[slot as usize];
        if old == node_idx {
            return;
        }
        if old != NO_OWNER
            && let Some(prev) = self.nodes.get_mut(old as usize)
        {
            prev.clear_slot(slot);
        }
        self.slot_owners[slot as usize] = node_idx;
        if node_idx != NO_OWNER
            && let Some(next) = self.nodes.get_mut(node_idx as usize)
        {
            next.set_slot(slot);
        }
    }

    fn add_or_get_node(&mut self, entry: &GossipEntry, now_ms: u64) -> Option<u16> {
        if let Some(&idx) = self.id_to_idx.get(&entry.id) {
            return Some(idx);
        }
        if self.nodes.len() >= MAX_CLUSTER_NODES {
            return None;
        }
        let idx = u16::try_from(self.nodes.len()).ok()?;
        self.nodes.push(ClusterNode {
            id: entry.id.clone(),
            ip: entry.ip.clone(),
            port: entry.port,
            bus_port: entry.bus_port,
            is_self: false,
            role: entry.role,
            master_id: entry.master_id.clone(),
            verified_replica: false,
            slots: [0u64; BITMAP_WORDS],
            config_epoch: entry.config_epoch,
            pfail: entry.pfail,
            fail: entry.fail,
            fail_reports: HashMap::new(),
            link_state: LinkState::Disconnected,
            first_unanswered_ping_ms: 0,
            last_ping_attempt_ms: 0,
            last_pong_rcvd_ms: now_ms,
            repl_offset: entry.repl_offset,
            gossip_version: None,
        });
        self.id_to_idx.insert(entry.id.clone(), idx);
        Some(idx)
    }

    fn to_gossip_entry(&self, idx: usize) -> GossipEntry {
        let n = &self.nodes[idx];
        GossipEntry {
            id: n.id.clone(),
            ip: n.ip.clone(),
            port: n.port,
            bus_port: n.bus_port,
            role: n.role,
            master_id: n.master_id.clone(),
            config_epoch: n.config_epoch,
            pfail: n.pfail,
            fail: n.fail,
            repl_offset: n.repl_offset,
            slot_ranges: bitmap_to_ranges(&n.slots),
        }
    }

    /// Address to MOVED/ASK toward for an IMPORTING slot: the current owner if
    /// known, otherwise the configured import source.
    fn importing_owner_addr(&self, slot: u16, owner_idx: u16) -> Option<(String, u16)> {
        if owner_idx != NO_OWNER && owner_idx != 0 {
            let n = &self.nodes[owner_idx as usize];
            return Some((n.ip.clone(), n.port));
        }
        let src_id = self.importing.get(&slot)?;
        let &idx = self.id_to_idx.get(src_id)?;
        let n = &self.nodes[idx as usize];
        Some((n.ip.clone(), n.port))
    }

    fn primary_count(&self) -> usize {
        // Only primaries owning slots participate in quorum (mirrors Redis cluster->size),
        // so failed former primaries that already lost their slots do not inflate quorum.
        let with_slots = self
            .nodes
            .iter()
            .filter(|n| n.role == NodeRole::Primary && n.slot_count() > 0)
            .count();
        if with_slots > 0 {
            with_slots
        } else {
            self.nodes
                .iter()
                .filter(|n| n.role == NodeRole::Primary)
                .count()
        }
    }
}

pub struct ClusterState {
    enabled: bool,
    node_id: String,
    announce_ip: String,
    bus_secret: Option<Vec<u8>>,
    client_port: AtomicU16,
    bus_port: AtomicU16,
    node_timeout_ms: AtomicU64,
    require_full_coverage: AtomicBool,
    current_epoch: AtomicU64,
    config_epoch: AtomicU64,
    gossip_cursor: AtomicUsize,
    gossip_incarnation: u64,
    gossip_seq: AtomicU64,
    pub stats_messages_sent: AtomicU64,
    pub stats_messages_received: AtomicU64,
    pub bus_notify: Notify,
    inner: RwLock<ClusterInner>,
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Validates that a cluster peer IP is a usable unicast address and not a dangerous special range.
pub(crate) fn is_valid_cluster_ip(ip: std::net::IpAddr, allow_loopback: bool) -> bool {
    if ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    if ip.is_loopback() && !allow_loopback {
        return false;
    }
    match ip {
        std::net::IpAddr::V4(v4) => !v4.is_broadcast() && !v4.is_link_local(),
        std::net::IpAddr::V6(v6) => {
            if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                return false;
            }
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_valid_cluster_ip(std::net::IpAddr::V4(mapped), allow_loopback);
            }
            true
        }
    }
}

impl ClusterState {
    pub fn from_config(config: &Config) -> Self {
        let node_id = generate_repl_id();
        let gossip_incarnation =
            ahash::RandomState::new().hash_one((now_unix_ms(), std::process::id(), &node_id));
        let announce_ip = config
            .cluster_announce_ip
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if config.bind == "0.0.0.0" || config.bind == "::" {
                    "127.0.0.1".to_string()
                } else {
                    config.bind.clone()
                }
            });
        let cfg_port = config.effective_port();
        let bus_port = config
            .cluster_bus_port
            .unwrap_or_else(|| cfg_port.saturating_add(10_000));
        let self_node = ClusterNode {
            id: node_id.clone(),
            ip: announce_ip.clone(),
            port: cfg_port,
            bus_port,
            is_self: true,
            role: NodeRole::Primary,
            master_id: None,
            verified_replica: false,
            slots: [0u64; BITMAP_WORDS],
            config_epoch: 0,
            pfail: false,
            fail: false,
            fail_reports: HashMap::new(),
            link_state: LinkState::Connected,
            first_unanswered_ping_ms: 0,
            last_ping_attempt_ms: 0,
            last_pong_rcvd_ms: 0,
            repl_offset: 0,
            gossip_version: None,
        };
        let bus_secret = config
            .cluster_secret
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| s.as_bytes().to_vec());
        Self {
            enabled: config.cluster_enabled,
            node_id,
            announce_ip,
            bus_secret,
            client_port: AtomicU16::new(cfg_port),
            bus_port: AtomicU16::new(bus_port),
            node_timeout_ms: AtomicU64::new(config.cluster_node_timeout),
            require_full_coverage: AtomicBool::new(true),
            current_epoch: AtomicU64::new(0),
            config_epoch: AtomicU64::new(0),
            gossip_cursor: AtomicUsize::new(0),
            gossip_incarnation,
            gossip_seq: AtomicU64::new(0),
            stats_messages_sent: AtomicU64::new(0),
            stats_messages_received: AtomicU64::new(0),
            bus_notify: Notify::new(),
            inner: RwLock::new(ClusterInner::new(self_node)),
        }
    }

    pub fn bus_secret(&self) -> Option<&[u8]> {
        self.bus_secret.as_deref()
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn my_id(&self) -> &str {
        &self.node_id
    }

    pub fn announce_ip(&self) -> &str {
        &self.announce_ip
    }

    pub fn client_port(&self) -> u16 {
        self.client_port.load(Relaxed)
    }

    pub fn bus_port(&self) -> u16 {
        self.bus_port.load(Relaxed)
    }

    pub fn node_timeout_ms(&self) -> u64 {
        self.node_timeout_ms.load(Relaxed)
    }

    pub fn set_node_timeout_ms(&self, ms: u64) {
        self.node_timeout_ms.store(ms.max(100), Relaxed);
    }

    pub fn require_full_coverage(&self) -> bool {
        self.require_full_coverage.load(Relaxed)
    }

    pub fn set_require_full_coverage(&self, on: bool) {
        self.require_full_coverage.store(on, Relaxed);
        self.inner.write().recompute_health(on);
    }

    pub fn set_ports(&self, client_port: u16, bus_port: u16) {
        self.client_port.store(client_port, Release);
        self.bus_port.store(bus_port, Release);
        let mut inner = self.inner.write();
        inner.nodes[0].port = client_port;
        inner.nodes[0].bus_port = bus_port;
    }

    pub fn current_epoch(&self) -> u64 {
        self.current_epoch.load(Acquire)
    }

    pub fn config_epoch(&self) -> u64 {
        self.config_epoch.load(Acquire)
    }

    /// Evaluates routing for a single slot under `cluster_enabled == true`.
    ///
    /// Mirrors Redis `getNodeByQuery`: an `IMPORTING` slot is served locally when
    /// the client sent `ASKING`, even if `cluster_state` is fail or the slot has
    /// no owner yet. Other commands still see `CLUSTERDOWN` until coverage is ok.
    #[inline]
    pub fn route_slot(
        &self,
        slot: u16,
        is_write: bool,
        replica_read_only_client: bool,
        asking: bool,
    ) -> RouteDecision {
        let inner = self.inner.read();
        let owner_idx = inner.slot_owners[slot as usize];
        if inner.importing.contains_key(&slot) {
            if asking {
                return RouteDecision::Local;
            }
            if inner.cluster_ok
                && let Some((ip, port)) = inner.importing_owner_addr(slot, owner_idx)
            {
                return RouteDecision::CheckImporting {
                    slot,
                    owner_ip: ip,
                    owner_port: port,
                };
            }
            return RouteDecision::ClusterDown;
        }
        if !inner.cluster_ok || owner_idx == NO_OWNER {
            return RouteDecision::ClusterDown;
        }
        if owner_idx == 0 {
            if let Some(target_id) = inner.migrating.get(&slot)
                && let Some(&t_idx) = inner.id_to_idx.get(target_id)
            {
                let target = &inner.nodes[t_idx as usize];
                return RouteDecision::CheckMigrating {
                    slot,
                    ip: target.ip.clone(),
                    port: target.port,
                };
            }
            return RouteDecision::Local;
        }
        let owner = &inner.nodes[owner_idx as usize];
        if replica_read_only_client
            && !is_write
            && inner.nodes[0].role == NodeRole::Replica
            && inner.nodes[0].master_id.as_deref() == Some(owner.id.as_str())
        {
            return RouteDecision::Local;
        }
        RouteDecision::Moved {
            slot,
            ip: owner.ip.clone(),
            port: owner.port,
        }
    }

    #[cfg(test)]
    fn insert_peer(&self, id: &str, ip: &str, port: u16) {
        let mut inner = self.inner.write();
        let _ = inner.add_or_get_node(
            &GossipEntry {
                id: id.to_string(),
                ip: ip.to_string(),
                port,
                bus_port: port.saturating_add(10_000),
                role: NodeRole::Primary,
                master_id: None,
                config_epoch: 0,
                pfail: false,
                fail: false,
                repl_offset: 0,
                slot_ranges: Vec::new(),
            },
            now_unix_ms(),
        );
    }

    pub fn add_slots(&self, slots: &[u16]) -> Result<(), String> {
        let mut inner = self.inner.write();
        if inner.nodes[0].role != NodeRole::Primary {
            return Err("ERR Replicas cannot be assigned slots directly".to_string());
        }
        let mut seen = HashSet::with_capacity(slots.len());
        for &slot in slots {
            if (slot as usize) >= SLOTS {
                return Err(format!("ERR Invalid or out of range slot {slot}"));
            }
            if !seen.insert(slot) {
                return Err(format!("ERR Slot {slot} specified multiple times"));
            }
            if inner.slot_owners[slot as usize] != NO_OWNER {
                return Err(format!("ERR Slot {slot} is already busy"));
            }
        }
        for &slot in slots {
            inner.assign_slot(slot, 0);
        }
        inner.recompute_health(self.require_full_coverage());
        inner.needs_broadcast_update = true;
        drop(inner);
        self.bus_notify.notify_one();
        Ok(())
    }

    pub fn add_slot_ranges(&self, ranges: &[(u16, u16)]) -> Result<(), String> {
        let mut inner = self.inner.write();
        if inner.nodes[0].role != NodeRole::Primary {
            return Err("ERR Replicas cannot be assigned slots directly".to_string());
        }
        let mut seen = HashSet::new();
        for &(start, end) in ranges {
            if start > end || (end as usize) >= SLOTS {
                return Err(format!("ERR Invalid or out of range slot {start}..{end}"));
            }
            for slot in start..=end {
                if !seen.insert(slot) {
                    return Err(format!("ERR Slot {slot} specified multiple times"));
                }
                if inner.slot_owners[slot as usize] != NO_OWNER {
                    return Err(format!("ERR Slot {slot} is already busy"));
                }
            }
        }
        for &(start, end) in ranges {
            for slot in start..=end {
                inner.assign_slot(slot, 0);
            }
        }
        inner.recompute_health(self.require_full_coverage());
        inner.needs_broadcast_update = true;
        drop(inner);
        self.bus_notify.notify_one();
        Ok(())
    }

    pub fn del_slots(&self, slots: &[u16]) -> Result<(), String> {
        let mut inner = self.inner.write();
        for &slot in slots {
            if (slot as usize) >= SLOTS {
                return Err(format!("ERR Invalid or out of range slot {slot}"));
            }
        }
        for &slot in slots {
            if inner.slot_owners[slot as usize] == 0 {
                inner.assign_slot(slot, NO_OWNER);
            }
            inner.migrating.remove(&slot);
            inner.importing.remove(&slot);
        }
        inner.recompute_health(self.require_full_coverage());
        inner.needs_broadcast_update = true;
        drop(inner);
        self.bus_notify.notify_one();
        Ok(())
    }

    pub(crate) fn allow_loopback_peers(&self) -> bool {
        self.announce_ip
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    }

    /// Marks a known replica node matching `(ip, port)` as verified by an active replication link.
    pub fn mark_verified_replica_by_addr(&self, ip: &str, port: u16) {
        let mut inner = self.inner.write();
        for node in inner.nodes.iter_mut().skip(1) {
            if node.port == port && node.ip == ip {
                node.verified_replica = true;
            }
        }
    }

    pub fn meet(&self, ip: String, port: u16, bus_port: u16) {
        let mut inner = self.inner.write();
        if let Some(existing) = inner
            .pending_meets
            .iter_mut()
            .find(|m| m.ip == ip && m.port == port)
        {
            existing.bus_port = bus_port;
            existing.last_sent_ms = 0;
        } else {
            inner.pending_meets.push(PendingMeet {
                ip,
                port,
                bus_port,
                last_sent_ms: 0,
            });
        }
        drop(inner);
        self.bus_notify.notify_one();
    }

    pub fn set_slot_importing(&self, slot: u16, source_id: &str) -> Result<(), String> {
        if (slot as usize) >= SLOTS {
            return Err("ERR Invalid or out of range slot".to_string());
        }
        let mut inner = self.inner.write();
        if source_id == self.node_id {
            return Err("ERR Can't import from myself".to_string());
        }
        if !inner.id_to_idx.contains_key(source_id) {
            return Err(format!("ERR Unknown node {source_id}"));
        }
        if inner.slot_owners[slot as usize] == 0 {
            return Err(format!("ERR This is my own hash slot {slot}"));
        }
        inner.migrating.remove(&slot);
        inner.importing.insert(slot, source_id.to_string());
        Ok(())
    }

    pub fn set_slot_migrating(&self, slot: u16, target_id: &str) -> Result<(), String> {
        if (slot as usize) >= SLOTS {
            return Err("ERR Invalid or out of range slot".to_string());
        }
        let mut inner = self.inner.write();
        if target_id == self.node_id {
            return Err("ERR Can't migrate to myself".to_string());
        }
        if !inner.id_to_idx.contains_key(target_id) {
            return Err(format!("ERR Unknown node {target_id}"));
        }
        if inner.slot_owners[slot as usize] != 0 {
            return Err(format!("ERR I'm not the owner of hash slot {slot}"));
        }
        inner.importing.remove(&slot);
        inner.migrating.insert(slot, target_id.to_string());
        Ok(())
    }

    pub fn set_slot_stable(&self, slot: u16) -> Result<(), String> {
        if (slot as usize) >= SLOTS {
            return Err("ERR Invalid or out of range slot".to_string());
        }
        let mut inner = self.inner.write();
        inner.migrating.remove(&slot);
        inner.importing.remove(&slot);
        Ok(())
    }

    pub fn set_slot_node(&self, slot: u16, owner_id: &str) -> Result<(), String> {
        if (slot as usize) >= SLOTS {
            return Err("ERR Invalid or out of range slot".to_string());
        }
        let mut inner = self.inner.write();
        let Some(&owner_idx) = inner.id_to_idx.get(owner_id) else {
            return Err(format!("ERR Unknown node {owner_id}"));
        };
        if inner.nodes[owner_idx as usize].role != NodeRole::Primary {
            return Err(format!("ERR Node {owner_id} is not a master"));
        }
        inner.migrating.remove(&slot);
        inner.importing.remove(&slot);
        if owner_idx == 0 {
            let new_epoch = self.next_epoch();
            self.config_epoch.store(new_epoch, Release);
            inner.nodes[0].config_epoch = new_epoch;
        }
        inner.assign_slot(slot, owner_idx);
        inner.recompute_health(self.require_full_coverage());
        inner.needs_broadcast_update = true;
        drop(inner);
        self.bus_notify.notify_one();
        Ok(())
    }

    pub fn replicate(&self, shared: &Shared, master_id: &str) -> Result<(), String> {
        let (ip, port) = {
            let mut inner = self.inner.write();
            if master_id == self.node_id {
                return Err("ERR Can't replicate myself".to_string());
            }
            if inner.nodes[0].slot_count() > 0 {
                return Err(
                    "ERR To set a master the node must be empty and without assigned slots."
                        .to_string(),
                );
            }
            let Some(&m_idx) = inner.id_to_idx.get(master_id) else {
                return Err(format!("ERR Unknown node {master_id}"));
            };
            if inner.nodes[m_idx as usize].role != NodeRole::Primary {
                return Err(format!("ERR Node {master_id} is not a master"));
            }
            let ip = inner.nodes[m_idx as usize].ip.clone();
            let port = inner.nodes[m_idx as usize].port;
            inner.nodes[0].role = NodeRole::Replica;
            inner.nodes[0].master_id = Some(master_id.to_string());
            inner.recompute_health(self.require_full_coverage());
            inner.needs_broadcast_update = true;
            (ip, port)
        };
        shared.repl.replicaof(ip, port);
        self.bus_notify.notify_one();
        Ok(())
    }

    pub fn start_manual_failover(&self, shared: &Shared, mode: FailoverMode) -> Result<(), String> {
        let now_ms = now_unix_ms();
        let mut inner = self.inner.write();
        if inner.nodes[0].role != NodeRole::Replica {
            return Err("ERR You should send CLUSTER FAILOVER to a replica".to_string());
        }
        let Some(master_id) = inner.nodes[0].master_id.clone() else {
            return Err("ERR Replica has no configured master".to_string());
        };
        let Some(&m_idx) = inner.id_to_idx.get(&master_id) else {
            return Err("ERR Master node not found in cluster table".to_string());
        };

        if mode == FailoverMode::Takeover {
            self.promote_self_locked(&mut inner, shared);
            drop(inner);
            self.bus_notify.notify_one();
            return Ok(());
        }

        if mode == FailoverMode::Graceful {
            let master_ip = inner.nodes[m_idx as usize].ip.clone();
            let master_bus = inner.nodes[m_idx as usize].bus_port;
            inner.manual_failover = Some(ManualFailover {
                mode,
                started_ms: now_ms,
                master_offset: None,
                mf_ack_received: false,
                auth_sent: false,
            });
            inner.pending_mf_start = Some((master_ip, master_bus));
        } else {
            // FORCE: skip master handshake and request election immediately.
            inner.manual_failover = Some(ManualFailover {
                mode,
                started_ms: now_ms,
                master_offset: None,
                mf_ack_received: true,
                auth_sent: true,
            });
            self.prepare_auth_request_locked(&mut inner, shared, now_ms, true);
        }
        drop(inner);
        self.bus_notify.notify_one();
        Ok(())
    }

    fn prepare_auth_request_locked(
        &self,
        inner: &mut ClusterInner,
        shared: &Shared,
        now_ms: u64,
        manual: bool,
    ) {
        let Some(master_id) = inner.nodes[0].master_id.clone() else {
            return;
        };
        let master_cfg_epoch = inner
            .id_to_idx
            .get(&master_id)
            .map_or(0, |&idx| inner.nodes[idx as usize].config_epoch);
        let req_epoch = self.next_epoch();
        inner.failover_auth_epoch = req_epoch;
        inner.failover_auth_sent_ms = now_ms;
        inner.failover_auth_votes.clear();
        inner.pending_auth_req = Some(AuthRequest {
            epoch: req_epoch,
            master_id,
            master_config_epoch: master_cfg_epoch,
            repl_offset: shared.repl.offset(),
            manual,
        });
    }

    fn promote_self_locked(&self, inner: &mut ClusterInner, shared: &Shared) {
        let Some(old_master_id) = inner.nodes[0].master_id.take() else {
            return;
        };
        shared.repl.replicaof_no_one();
        let new_epoch = self.next_epoch();
        self.config_epoch.store(new_epoch, Release);
        inner.nodes[0].role = NodeRole::Primary;
        inner.nodes[0].config_epoch = new_epoch;
        inner.nodes[0].fail = false;
        inner.nodes[0].pfail = false;
        inner.manual_failover = None;
        inner.pending_auth_req = None;
        inner.pending_mf_start = None;

        if let Some(&old_idx) = inner.id_to_idx.get(&old_master_id) {
            for slot in 0..SLOTS {
                if inner.slot_owners[slot] == old_idx {
                    inner.assign_slot(slot as u16, 0);
                }
            }
        }
        inner.recompute_health(self.require_full_coverage());
        inner.needs_broadcast_update = true;
    }

    pub fn bump_epoch(&self) -> (bool, u64) {
        let mut inner = self.inner.write();
        let next = self.next_epoch();
        if inner.nodes[0].role == NodeRole::Primary {
            self.config_epoch.store(next, Release);
            inner.nodes[0].config_epoch = next;
            inner.needs_broadcast_update = true;
            drop(inner);
            self.bus_notify.notify_one();
            (true, next)
        } else {
            (false, next)
        }
    }

    pub fn format_info(&self) -> String {
        let inner = self.inner.read();
        let mut ok_slots = 0usize;
        let mut pfail_slots = 0usize;
        let mut fail_slots = 0usize;
        for &owner_idx in inner.slot_owners.iter() {
            if owner_idx == NO_OWNER {
                continue;
            }
            let node = &inner.nodes[owner_idx as usize];
            if node.fail {
                fail_slots += 1;
            } else if node.pfail {
                pfail_slots += 1;
            } else {
                ok_slots += 1;
            }
        }
        let cluster_size = inner
            .nodes
            .iter()
            .filter(|n| n.role == NodeRole::Primary && n.slot_count() > 0)
            .count();
        let state = if inner.cluster_ok { "ok" } else { "fail" };
        format!(
            "cluster_state:{state}\r\ncluster_slots_assigned:{}\r\ncluster_slots_ok:{ok_slots}\r\ncluster_slots_pfail:{pfail_slots}\r\ncluster_slots_fail:{fail_slots}\r\ncluster_known_nodes:{}\r\ncluster_size:{cluster_size}\r\ncluster_current_epoch:{}\r\ncluster_my_epoch:{}\r\ncluster_stats_messages_sent:{}\r\ncluster_stats_messages_received:{}\r\n",
            inner.slots_assigned,
            inner.nodes.len(),
            self.current_epoch(),
            self.config_epoch(),
            self.stats_messages_sent.load(Relaxed),
            self.stats_messages_received.load(Relaxed),
        )
    }

    pub fn format_nodes(&self) -> String {
        let inner = self.inner.read();
        let mut out = String::new();
        for n in &inner.nodes {
            let mut flags = Vec::new();
            if n.is_self {
                flags.push("myself");
            }
            match n.role {
                NodeRole::Primary => flags.push("master"),
                NodeRole::Replica => flags.push("slave"),
            }
            if n.pfail && !n.fail {
                flags.push("fail?");
            }
            if n.fail {
                flags.push("fail");
            }
            if n.port == 0 {
                flags.push("noaddr");
            }
            let master = n.master_id.as_deref().unwrap_or("-");
            let _ = write!(
                out,
                "{} {}:{}@{} {} {} {} {} {} {}",
                n.id,
                n.ip,
                n.port,
                n.bus_port,
                flags.join(","),
                master,
                n.first_unanswered_ping_ms,
                n.last_pong_rcvd_ms,
                n.config_epoch,
                n.link_state.as_str(),
            );
            if n.role == NodeRole::Primary {
                for (s, e) in bitmap_to_ranges(&n.slots) {
                    if s == e {
                        let _ = write!(out, " {s}");
                    } else {
                        let _ = write!(out, " {s}-{e}");
                    }
                }
            }
            if n.is_self {
                let mut mig: Vec<_> = inner.migrating.iter().collect();
                mig.sort_by_key(|(s, _)| *s);
                for (s, dst) in mig {
                    let _ = write!(out, " [{s}->-{dst}]");
                }
                let mut imp: Vec<_> = inner.importing.iter().collect();
                imp.sort_by_key(|(s, _)| *s);
                for (s, src) in imp {
                    let _ = write!(out, " [{s}-<-{src}]");
                }
            }
            out.push('\n');
        }
        out
    }

    /// Snapshot of `(start_slot, end_slot, master, replicas)` for `CLUSTER SLOTS`.
    pub fn slots_snapshot(&self) -> Vec<(u16, u16, ClusterNode, Vec<ClusterNode>)> {
        let inner = self.inner.read();
        let mut replicas_by_master: HashMap<&str, Vec<ClusterNode>> = HashMap::new();
        for n in &inner.nodes {
            if n.role == NodeRole::Replica
                && !n.fail
                && let Some(mid) = n.master_id.as_deref()
            {
                replicas_by_master.entry(mid).or_default().push(n.clone());
            }
        }
        let mut out = Vec::new();
        let mut cur_start: Option<u16> = None;
        let mut cur_owner: u16 = NO_OWNER;
        for slot in 0..SLOTS {
            let owner = inner.slot_owners[slot];
            if owner != cur_owner {
                if let Some(s) = cur_start.take()
                    && cur_owner != NO_OWNER
                {
                    let master = inner.nodes[cur_owner as usize].clone();
                    let reps = replicas_by_master
                        .get(master.id.as_str())
                        .cloned()
                        .unwrap_or_default();
                    out.push((s, (slot - 1) as u16, master, reps));
                }
                cur_owner = owner;
                if owner != NO_OWNER {
                    cur_start = Some(slot as u16);
                }
            }
        }
        if let Some(s) = cur_start
            && cur_owner != NO_OWNER
        {
            let master = inner.nodes[cur_owner as usize].clone();
            let reps = replicas_by_master
                .get(master.id.as_str())
                .cloned()
                .unwrap_or_default();
            out.push((s, (SLOTS - 1) as u16, master, reps));
        }
        out
    }

    /// Snapshot of `(slot_ranges, shard_nodes)` for `CLUSTER SHARDS`.
    pub fn shards_snapshot(&self) -> Vec<ShardSnapshot> {
        let inner = self.inner.read();
        let mut shards: BTreeMap<String, ShardSnapshot> = BTreeMap::new();
        for n in &inner.nodes {
            if n.role == NodeRole::Primary {
                let ranges = bitmap_to_ranges(&n.slots);
                if !ranges.is_empty() {
                    shards.insert(n.id.clone(), (ranges, vec![n.clone()]));
                }
            }
        }
        for n in &inner.nodes {
            if n.role == NodeRole::Replica
                && let Some(mid) = n.master_id.as_deref()
                && let Some((_, nodes)) = shards.get_mut(mid)
            {
                nodes.push(n.clone());
            }
        }
        shards.into_values().collect()
    }

    /// Builds a gossip snapshot of `self` and up to `MAX_GOSSIP_OTHERS` known peers.
    pub fn gossip_snapshot(
        &self,
        shared: &Shared,
    ) -> (u64, GossipEntry, Vec<GossipEntry>, GossipVersion) {
        let repl_offset = shared.repl.offset();
        let mut inner = self.inner.write();
        // Stamped under the write lock: a higher `seq` always describes newer-or-equal state.
        let version = GossipVersion {
            incarnation: self.gossip_incarnation,
            seq: self.gossip_seq.fetch_add(1, Relaxed) + 1,
        };
        inner.nodes[0].repl_offset = repl_offset;
        inner.nodes[0].port = self.client_port();
        inner.nodes[0].bus_port = self.bus_port();
        let cur_epoch = self.current_epoch();
        let self_entry = inner.to_gossip_entry(0);
        let total_others = inner.nodes.len().saturating_sub(1);
        let take_n = total_others.min(MAX_GOSSIP_OTHERS);
        let mut others = Vec::with_capacity(take_n);
        if total_others > 0 {
            let start = self.gossip_cursor.fetch_add(take_n, Relaxed) % total_others;
            for offset in 0..take_n {
                let idx = 1 + ((start + offset) % total_others);
                others.push(inner.to_gossip_entry(idx));
            }
        }
        (cur_epoch, self_entry, others, version)
    }

    /// Applies an incoming gossip packet (`MEET`, `PING`, `PONG`, or `UPDATE`) from `sender`.
    pub fn apply_gossip(
        &self,
        shared: &Shared,
        sender_epoch: u64,
        sender: &GossipEntry,
        others: &[GossipEntry],
        is_direct_ping_or_pong_or_update: bool,
    ) {
        self.apply_gossip_versioned(
            shared,
            sender_epoch,
            sender,
            others,
            is_direct_ping_or_pong_or_update,
            None,
        );
    }

    /// Like [`apply_gossip`](Self::apply_gossip), with the sender's snapshot `version`.
    ///
    /// A direct frame older than one already applied from the same sender only refreshes
    /// liveness: its slot, role and failure claims describe a superseded state (e.g. a frame
    /// built before the sender's `ADDSLOTS`), and applying them would clear valid slots.
    pub fn apply_gossip_versioned(
        &self,
        shared: &Shared,
        sender_epoch: u64,
        sender: &GossipEntry,
        others: &[GossipEntry],
        is_direct_ping_or_pong_or_update: bool,
        version: Option<GossipVersion>,
    ) {
        let allow_loopback = self.allow_loopback_peers();
        if !sender
            .ip
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| is_valid_cluster_ip(ip, allow_loopback))
        {
            return;
        }
        let now_ms = now_unix_ms();
        self.bump_current_epoch_if_higher(sender_epoch);

        let mut new_master_to_follow: Option<(String, u16)> = None;
        let mut notify_bus = false;

        {
            let mut inner = self.inner.write();
            if sender.id == self.node_id {
                return;
            }
            // Remove any matching pending meet once we hear directly from the peer.
            inner
                .pending_meets
                .retain(|m| !(m.ip == sender.ip && m.bus_port == sender.bus_port));

            let Some(s_idx) = inner.add_or_get_node(sender, now_ms) else {
                return;
            };
            {
                let node = &mut inner.nodes[s_idx as usize];
                node.ip = sender.ip.clone();
                node.port = sender.port;
                node.bus_port = sender.bus_port;
                node.repl_offset = sender.repl_offset;
                if is_direct_ping_or_pong_or_update {
                    node.link_state = LinkState::Connected;
                    node.first_unanswered_ping_ms = 0;
                    node.last_pong_rcvd_ms = now_ms;
                    if node.pfail || node.fail {
                        node.pfail = false;
                        node.fail = false;
                        node.fail_reports.clear();
                    }
                }
                if let Some(v) = version {
                    if node
                        .gossip_version
                        .is_some_and(|latest| v.is_older_than(latest))
                    {
                        // Liveness above may have cleared PFAIL/FAIL; keep health consistent.
                        inner.recompute_health(self.require_full_coverage());
                        return;
                    }
                    node.gossip_version = Some(v);
                }
            }
            self.reconcile_node_state_locked(
                &mut inner,
                s_idx,
                sender,
                true,
                &mut new_master_to_follow,
            );

            for g in others {
                if g.id == self.node_id
                    || g.id == sender.id
                    || !g
                        .ip
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| is_valid_cluster_ip(ip, allow_loopback))
                {
                    continue;
                }
                let Some(idx) = inner.add_or_get_node(g, now_ms) else {
                    continue;
                };
                if g.pfail || g.fail {
                    inner.nodes[idx as usize]
                        .fail_reports
                        .insert(sender.id.clone(), now_ms);
                } else {
                    inner.nodes[idx as usize].fail_reports.remove(&sender.id);
                }
                if g.fail && !inner.nodes[idx as usize].fail {
                    // Check if quorum of primaries considers `idx` failed.
                    let quorum = inner.primary_count() / 2 + 1;
                    let reports =
                        count_fresh_fail_reports(&inner, idx, now_ms, self.node_timeout_ms());
                    if reports >= quorum {
                        inner.nodes[idx as usize].fail = true;
                        inner.nodes[idx as usize].pfail = true;
                        notify_bus = true;
                    }
                }
                self.reconcile_node_state_locked(
                    &mut inner,
                    idx,
                    g,
                    false,
                    &mut new_master_to_follow,
                );
            }

            inner.recompute_health(self.require_full_coverage());
        }

        if let Some((ip, port)) = new_master_to_follow {
            shared.repl.replicaof(ip, port);
            notify_bus = true;
        }
        if notify_bus {
            self.bus_notify.notify_one();
        }
    }

    fn reconcile_node_state_locked(
        &self,
        inner: &mut ClusterInner,
        idx: u16,
        entry: &GossipEntry,
        is_direct_sender: bool,
        new_master_to_follow: &mut Option<(String, u16)>,
    ) {
        let old_epoch = inner.nodes[idx as usize].config_epoch;
        let old_role = inner.nodes[idx as usize].role;
        let old_master_id = inner.nodes[idx as usize].master_id.clone();
        let old_verified_replica = inner.nodes[idx as usize].verified_replica;
        let incoming_higher = entry.config_epoch > old_epoch;

        inner.nodes[idx as usize].role = entry.role;
        inner.nodes[idx as usize].master_id = entry.master_id.clone();
        // Never grant `verified_replica` via gossip; only clear it if the peer is no longer our replica.
        if entry.role != NodeRole::Replica
            || entry.master_id.as_deref() != Some(self.node_id.as_str())
        {
            inner.nodes[idx as usize].verified_replica = false;
        }
        let epoch_limit = self.current_epoch().saturating_add(MAX_EPOCH_JUMP);
        if incoming_higher && entry.config_epoch <= epoch_limit {
            inner.nodes[idx as usize].config_epoch = entry.config_epoch;
        }

        // If node transitioned to Replica, release any slots it previously held.
        if entry.role == NodeRole::Replica {
            for slot in 0..SLOTS {
                if inner.slot_owners[slot] == idx {
                    inner.assign_slot(slot as u16, NO_OWNER);
                }
            }
            return;
        }

        let desired = ranges_to_bitmap(&entry.slot_ranges);
        // Apply slots from `entry`:
        // 1. If `entry` is a direct sender and `entry.config_epoch == old_epoch`, clear slots that
        //    `idx` currently owns locally but no longer advertises (e.g. DELSLOTS).
        if is_direct_sender && entry.config_epoch >= old_epoch {
            for slot in 0..SLOTS {
                if inner.slot_owners[slot] == idx {
                    let keep = (desired[slot / 64] & (1u64 << (slot % 64))) != 0;
                    if !keep {
                        inner.assign_slot(slot as u16, NO_OWNER);
                    }
                }
            }
        }
        // 2. Claim slots advertised by `entry` when currently unassigned, or when `entry.config_epoch`
        //    strictly beats the current owner's `config_epoch`.
        let mut self_lost_slots = false;
        for &(s, e) in &entry.slot_ranges {
            if s > e || (e as usize) >= SLOTS {
                continue;
            }
            for slot in s..=e {
                let cur_owner = inner.slot_owners[slot as usize];
                if cur_owner == idx {
                    continue;
                }
                if cur_owner == NO_OWNER {
                    inner.assign_slot(slot, idx);
                } else if entry.config_epoch <= epoch_limit {
                    let cur_epoch = inner.nodes[cur_owner as usize].config_epoch;
                    if entry.config_epoch > cur_epoch {
                        if cur_owner == 0 {
                            self_lost_slots = true;
                        }
                        inner.assign_slot(slot, idx);
                    }
                }
            }
        }

        // If we were Primary and lost all our slots to our verified former replica via failover,
        // become its replica.
        let self_cfg_epoch = inner.nodes[0].config_epoch;
        if self_lost_slots
            && inner.nodes[0].role == NodeRole::Primary
            && inner.nodes[0].slot_count() == 0
            && old_role == NodeRole::Replica
            && old_master_id.as_deref() == Some(self.node_id.as_str())
            && old_verified_replica
            && entry.config_epoch <= self_cfg_epoch.saturating_add(MAX_EPOCH_JUMP)
        {
            inner.nodes[0].role = NodeRole::Replica;
            inner.nodes[0].master_id = Some(entry.id.clone());
            inner.needs_broadcast_update = true;
            *new_master_to_follow = Some((entry.ip.clone(), entry.port));
        }
    }

    pub fn apply_fail_notice(&self, failed_id: &str, reporter_id: &str, _reporter_epoch: u64) {
        if failed_id == self.node_id || reporter_id == failed_id {
            return;
        }
        let now_ms = now_unix_ms();
        let mut inner = self.inner.write();
        let Some(&r_idx) = inner.id_to_idx.get(reporter_id) else {
            return;
        };
        if inner.nodes[r_idx as usize].role != NodeRole::Primary {
            return;
        }
        let Some(&idx) = inner.id_to_idx.get(failed_id) else {
            return;
        };
        inner.nodes[idx as usize]
            .fail_reports
            .insert(reporter_id.to_string(), now_ms);
        let quorum = inner.primary_count() / 2 + 1;
        let reports = count_fresh_fail_reports(&inner, idx, now_ms, self.node_timeout_ms());
        if reports >= quorum {
            inner.nodes[idx as usize].pfail = true;
            inner.nodes[idx as usize].fail = true;
            inner.recompute_health(self.require_full_coverage());
            drop(inner);
            self.bus_notify.notify_one();
        }
    }

    pub fn handle_auth_request(
        &self,
        sender_id: &str,
        req: &AuthRequest,
    ) -> Option<(String, u64, String)> {
        if req.epoch == 0 || req.epoch == u64::MAX {
            return None;
        }
        let cur_epoch = self.current_epoch.load(Acquire);
        if req.epoch.saturating_sub(cur_epoch) > MAX_EPOCH_JUMP {
            return None;
        }
        let now_ms = now_unix_ms();
        let mut inner = self.inner.write();
        if inner.nodes[0].role != NodeRole::Primary {
            return None;
        }
        if inner
            .nodes
            .iter()
            .any(|n| n.role == NodeRole::Primary && n.slot_count() > 0)
            && inner.nodes[0].slot_count() == 0
        {
            return None;
        }
        let &s_idx = inner.id_to_idx.get(sender_id)?;
        let sender = &inner.nodes[s_idx as usize];
        if sender.role != NodeRole::Replica
            || sender.master_id.as_deref() != Some(req.master_id.as_str())
        {
            return None;
        }
        if req.manual && req.master_id == self.node_id && !sender.verified_replica {
            return None;
        }
        if !req.manual {
            let &m_idx = inner.id_to_idx.get(&req.master_id)?;
            if m_idx == 0 {
                return None;
            }
            if !inner.nodes[m_idx as usize].fail {
                let quorum = inner.primary_count() / 2 + 1;
                let reports =
                    count_fresh_fail_reports(&inner, m_idx, now_ms, self.node_timeout_ms());
                if reports < quorum {
                    return None;
                }
                inner.nodes[m_idx as usize].fail = true;
                inner.recompute_health(self.require_full_coverage());
            }
        }
        if req.epoch <= inner.last_voted_epoch {
            return None;
        }
        self.bump_current_epoch_if_higher(req.epoch);
        inner.last_voted_epoch = req.epoch;
        Some((self.node_id.clone(), req.epoch, sender_id.to_string()))
    }

    pub fn handle_auth_ack(
        &self,
        shared: &Shared,
        voter_id: &str,
        epoch: u64,
        candidate_id: &str,
    ) -> bool {
        if voter_id.is_empty() || candidate_id != self.node_id {
            return false;
        }
        let mut inner = self.inner.write();
        if inner.nodes[0].role != NodeRole::Replica || epoch != inner.failover_auth_epoch {
            return false;
        }
        let is_primary_voter = inner.id_to_idx.get(voter_id).is_some_and(|&idx| {
            let voter = &inner.nodes[idx as usize];
            voter.role == NodeRole::Primary && voter.slot_count() > 0
        });
        if !is_primary_voter {
            return false;
        }
        inner.failover_auth_votes.insert(voter_id.to_string());
        let quorum = inner.primary_count() / 2 + 1;
        if inner.failover_auth_votes.len() >= quorum {
            self.promote_self_locked(&mut inner, shared);
            drop(inner);
            self.bus_notify.notify_one();
            return true;
        }
        false
    }

    pub fn handle_mf_ack(&self, shared: &Shared, master_offset: u64) {
        let now_ms = now_unix_ms();
        let mut inner = self.inner.write();
        let should_request = if let Some(mf) = inner.manual_failover.as_mut() {
            mf.mf_ack_received = true;
            mf.master_offset = Some(master_offset);
            !mf.auth_sent && shared.repl.offset() >= master_offset
        } else {
            false
        };
        if should_request {
            if let Some(mf) = inner.manual_failover.as_mut() {
                mf.auth_sent = true;
            }
            self.prepare_auth_request_locked(&mut inner, shared, now_ms, true);
            drop(inner);
            self.bus_notify.notify_one();
        }
    }

    /// Periodic cluster cron step: evaluates timeouts, PFAIL->FAIL quorum, and replica failover.
    pub fn cron_tick(&self, shared: &Shared) -> CronActions {
        let now_ms = now_unix_ms();
        let timeout_ms = self.node_timeout_ms();
        let ping_interval = (timeout_ms / 4).clamp(30, 200);
        let mut actions = CronActions::default();

        let mut inner = self.inner.write();
        let primary_count = inner.primary_count();
        let quorum = primary_count / 2 + 1;

        // 1. Check peer timeouts & select peers to ping.
        for idx in 1..inner.nodes.len() {
            let n = &mut inner.nodes[idx];
            if n.bus_port == 0 {
                continue;
            }
            if n.first_unanswered_ping_ms != 0
                && now_ms.saturating_sub(n.first_unanswered_ping_ms) >= timeout_ms
                && !n.pfail
            {
                n.pfail = true;
            }
            let due_ping = n.last_ping_attempt_ms == 0
                || now_ms.saturating_sub(n.last_ping_attempt_ms) >= ping_interval;
            if due_ping {
                n.last_ping_attempt_ms = now_ms;
                if n.first_unanswered_ping_ms == 0 {
                    n.first_unanswered_ping_ms = now_ms;
                }
                actions.pings.push((n.ip.clone(), n.bus_port));
            }
        }

        // 2. Promote PFAIL -> FAIL when quorum of primaries agree.
        let mut newly_failed = Vec::new();
        for idx in 1..inner.nodes.len() {
            if inner.nodes[idx].pfail && !inner.nodes[idx].fail {
                let reports = count_fresh_fail_reports(&inner, idx as u16, now_ms, timeout_ms);
                if reports >= quorum {
                    inner.nodes[idx].fail = true;
                    newly_failed.push(inner.nodes[idx].id.clone());
                }
            }
        }
        if !newly_failed.is_empty() {
            inner.recompute_health(self.require_full_coverage());
            inner.pending_fail_broadcasts.extend(newly_failed);
        }

        // 3. Pending MEETs.
        for m in &mut inner.pending_meets {
            if m.last_sent_ms == 0 || now_ms.saturating_sub(m.last_sent_ms) >= ping_interval {
                m.last_sent_ms = now_ms;
                actions.meets.push((m.ip.clone(), m.bus_port));
            }
        }

        // 4. Replica failover checks (manual & automatic).
        if inner.nodes[0].role == NodeRole::Replica {
            if let Some(mf) = inner.manual_failover.clone() {
                if !mf.auth_sent
                    && ((mf.mf_ack_received
                        && shared.repl.offset() >= mf.master_offset.unwrap_or(0))
                        || now_ms.saturating_sub(mf.started_ms) >= 1500)
                {
                    if let Some(m) = inner.manual_failover.as_mut() {
                        m.auth_sent = true;
                    }
                    self.prepare_auth_request_locked(&mut inner, shared, now_ms, true);
                }
            } else if let Some(master_id) = inner.nodes[0].master_id.clone()
                && let Some(&m_idx) = inner.id_to_idx.get(&master_id)
            {
                let master = &inner.nodes[m_idx as usize];
                let retry_after = (timeout_ms * 2).max(500);
                if master.fail
                    && master.slot_count() > 0
                    && (inner.failover_auth_sent_ms == 0
                        || now_ms.saturating_sub(inner.failover_auth_sent_ms) >= retry_after)
                {
                    self.prepare_auth_request_locked(&mut inner, shared, now_ms, false);
                }
            }
        }

        // 5. Drain immediate one-shot broadcasts.
        actions.broadcast_update = std::mem::take(&mut inner.needs_broadcast_update);
        actions.fail_broadcasts = std::mem::take(&mut inner.pending_fail_broadcasts);
        actions.auth_req = inner.pending_auth_req.take();
        actions.mf_start = inner.pending_mf_start.take();
        if actions.broadcast_update
            || !actions.fail_broadcasts.is_empty()
            || actions.auth_req.is_some()
        {
            actions.all_peers = inner.nodes[1..]
                .iter()
                .filter(|n| n.bus_port > 0)
                .map(|n| (n.ip.clone(), n.bus_port))
                .collect();
        }
        actions.active_peers = inner.nodes[1..]
            .iter()
            .filter(|n| n.bus_port > 0)
            .map(|n| (n.ip.clone(), n.bus_port))
            .chain(
                inner
                    .pending_meets
                    .iter()
                    .filter(|m| m.bus_port > 0)
                    .map(|m| (m.ip.clone(), m.bus_port)),
            )
            .collect();
        actions
    }

    pub fn mark_peer_io_error(&self, ip: &str, bus_port: u16) {
        let mut inner = self.inner.write();
        for n in &mut inner.nodes[1..] {
            if n.ip == ip && n.bus_port == bus_port {
                n.link_state = LinkState::Disconnected;
            }
        }
    }

    fn next_epoch(&self) -> u64 {
        let mut cur = self.current_epoch.load(Acquire);
        loop {
            let next = cur.saturating_add(1).min(u64::MAX - 1);
            match self
                .current_epoch
                .compare_exchange_weak(cur, next, AcqRel, Acquire)
            {
                Ok(_) => return next,
                Err(actual) => cur = actual,
            }
        }
    }

    fn bump_current_epoch_if_higher(&self, epoch: u64) {
        if epoch == u64::MAX {
            return;
        }
        let mut cur = self.current_epoch.load(Acquire);
        while epoch > cur {
            if epoch > cur.saturating_add(MAX_EPOCH_JUMP) {
                return;
            }
            match self
                .current_epoch
                .compare_exchange_weak(cur, epoch, AcqRel, Acquire)
            {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }
}

fn count_fresh_fail_reports(
    inner: &ClusterInner,
    target_idx: u16,
    now_ms: u64,
    timeout_ms: u64,
) -> usize {
    let target = &inner.nodes[target_idx as usize];
    let mut count = usize::from(inner.nodes[0].role == NodeRole::Primary && target.pfail);
    let max_age = (timeout_ms * 2).max(1000);
    for (reporter_id, &ts) in &target.fail_reports {
        if now_ms.saturating_sub(ts) <= max_age
            && inner
                .id_to_idx
                .get(reporter_id)
                .is_some_and(|&idx| inner.nodes[idx as usize].role == NodeRole::Primary)
        {
            count += 1;
        }
    }
    count
}

#[derive(Default)]
pub struct CronActions {
    pub meets: Vec<(String, u16)>,
    pub pings: Vec<(String, u16)>,
    pub all_peers: Vec<(String, u16)>,
    pub active_peers: HashSet<(String, u16)>,
    pub broadcast_update: bool,
    pub fail_broadcasts: Vec<String>,
    pub auth_req: Option<AuthRequest>,
    pub mf_start: Option<(String, u16)>,
}

/// Resolves the destination cluster bus port for `CLUSTER MEET <ip> <port> [bus-port]`.
pub fn default_bus_port(port: u16) -> Option<u16> {
    port.checked_add(10_000)
}

#[cfg(test)]
mod route_slot_tests {
    use super::*;
    use crate::config::Config;
    use clap::Parser;
    use std::sync::Arc;

    fn enabled() -> ClusterState {
        ClusterState::from_config(&Config::parse_from([
            "crabcache",
            "--cluster-enabled",
            "true",
            "--cluster-secret",
            "test-cluster-secret",
            "--port",
            "0",
        ]))
    }

    #[test]
    fn importing_asking_is_local_when_cluster_down() {
        let cs = enabled();
        cs.insert_peer("src", "127.0.0.1", 7001);
        cs.set_slot_importing(42, "src").unwrap();
        assert_eq!(cs.route_slot(42, true, false, true), RouteDecision::Local);
        assert_eq!(
            cs.route_slot(42, true, false, false),
            RouteDecision::ClusterDown
        );
        assert_eq!(
            cs.route_slot(99, true, false, false),
            RouteDecision::ClusterDown
        );
    }

    #[test]
    fn importing_without_asking_redirects_when_cluster_ok() {
        let cs = enabled();
        cs.insert_peer("src", "10.0.0.2", 7002);
        cs.add_slot_ranges(&[(0, (SLOTS as u16) - 1)]).unwrap();
        cs.set_slot_node(42, "src").unwrap();
        cs.set_slot_importing(42, "src").unwrap();
        assert_eq!(cs.route_slot(42, true, false, true), RouteDecision::Local);
        assert_eq!(
            cs.route_slot(42, true, false, false),
            RouteDecision::CheckImporting {
                slot: 42,
                owner_ip: "10.0.0.2".into(),
                owner_port: 7002,
            }
        );
    }

    fn shared_for_cluster_tests() -> Arc<Shared> {
        let cfg = Config::parse_from([
            "crabcache",
            "--cluster-enabled",
            "true",
            "--cluster-secret",
            "test-cluster-secret",
            "--port",
            "0",
        ]);
        Arc::new(Shared::try_new(cfg).unwrap())
    }

    fn dummy_gossip(
        id: &str,
        ip: &str,
        role: NodeRole,
        epoch: u64,
        slots: Vec<(u16, u16)>,
    ) -> GossipEntry {
        GossipEntry {
            id: id.to_string(),
            ip: ip.to_string(),
            port: 7000,
            bus_port: 17000,
            role,
            master_id: None,
            config_epoch: epoch,
            pfail: false,
            fail: false,
            repl_offset: 0,
            slot_ranges: slots,
        }
    }

    fn owner_of(cs: &ClusterState, slot: usize) -> Option<String> {
        let inner = cs.inner.read();
        let idx = inner.slot_owners[slot];
        (idx != NO_OWNER).then(|| inner.nodes[idx as usize].id.clone())
    }

    #[test]
    fn stale_direct_gossip_does_not_clear_slots() {
        // B's fresh state (owns 5461-10922) arrives first, then an older direct frame built
        // before B's ADDSLOTS (no slots, same epoch): the order the bus can deliver when queued
        // frames follow a fresh link handshake, or across B's two TCP links.
        let shared = shared_for_cluster_tests();
        let cs = &shared.cluster;
        let v = |seq| {
            Some(GossipVersion {
                incarnation: 7,
                seq,
            })
        };
        let owning = dummy_gossip(
            "node-b",
            "127.0.0.2",
            NodeRole::Primary,
            0,
            vec![(5461, 10922)],
        );
        let empty = dummy_gossip("node-b", "127.0.0.2", NodeRole::Primary, 0, vec![]);

        cs.apply_gossip_versioned(&shared, 0, &owning, &[], true, v(2));
        cs.apply_gossip_versioned(&shared, 0, &empty, &[], true, v(1));
        assert_eq!(
            owner_of(cs, 5461).as_deref(),
            Some("node-b"),
            "stale frame cleared slots"
        );
        assert_eq!(owner_of(cs, 10922).as_deref(), Some("node-b"));

        // A stale frame still refreshes liveness.
        cs.inner.write().nodes[1].pfail = true;
        cs.apply_gossip_versioned(&shared, 0, &empty, &[], true, v(1));
        assert!(!cs.inner.read().nodes[1].pfail);

        // A newer frame without the slots is a real DELSLOTS and still clears them.
        cs.apply_gossip_versioned(&shared, 0, &empty, &[], true, v(3));
        assert_eq!(owner_of(cs, 5461), None);

        // After a restart (new incarnation) a low seq is not mistaken for stale.
        let reborn = Some(GossipVersion {
            incarnation: 8,
            seq: 1,
        });
        cs.apply_gossip_versioned(&shared, 0, &owning, &[], true, reborn);
        assert_eq!(owner_of(cs, 5461).as_deref(), Some("node-b"));
    }

    #[test]
    fn stale_direct_gossip_does_not_apply_its_others() {
        let shared = shared_for_cluster_tests();
        let cs = &shared.cluster;
        let v = |seq| {
            Some(GossipVersion {
                incarnation: 7,
                seq,
            })
        };
        let b = dummy_gossip("node-b", "127.0.0.2", NodeRole::Primary, 0, vec![]);
        let c = dummy_gossip("node-c", "127.0.0.3", NodeRole::Primary, 0, vec![(0, 100)]);
        cs.apply_gossip_versioned(&shared, 0, &b, &[], true, v(5));
        cs.apply_gossip_versioned(&shared, 0, &b, &[c], true, v(4));
        assert!(!cs.inner.read().id_to_idx.contains_key("node-c"));
        assert_eq!(owner_of(cs, 0), None);
    }

    #[test]
    fn snapshots_carry_increasing_versions_of_one_incarnation() {
        let shared = shared_for_cluster_tests();
        let cs = &shared.cluster;
        let (_, _, _, a) = cs.gossip_snapshot(&shared);
        let (_, _, _, b) = cs.gossip_snapshot(&shared);
        assert_eq!(a.incarnation, b.incarnation);
        assert!(a.is_older_than(b) && !b.is_older_than(a));
        let other = shared_for_cluster_tests();
        let (_, _, _, c) = other.cluster.gossip_snapshot(&other);
        assert_ne!(a.incarnation, c.incarnation);
    }

    #[test]
    fn primary_does_not_autodemote_to_unknown_higher_epoch_primary() {
        let shared = shared_for_cluster_tests();
        let cs = &shared.cluster;
        cs.add_slot_ranges(&[(0, (SLOTS as u16) - 1)]).unwrap();
        let rogue = dummy_gossip(
            "rogue-node",
            "127.0.0.2",
            NodeRole::Primary,
            999,
            vec![(0, (SLOTS as u16) - 1)],
        );
        cs.apply_gossip(&shared, 999, &rogue, &[], true);
        let inner = cs.inner.read();
        assert_eq!(inner.nodes[0].role, NodeRole::Primary);
        assert!(inner.nodes[0].master_id.is_none());
    }

    #[test]
    fn fail_notice_requires_valid_primary_reporter_and_quorum() {
        let shared = shared_for_cluster_tests();
        let cs = &shared.cluster;
        cs.add_slot_ranges(&[(0, 5000)]).unwrap();

        let p2 = dummy_gossip("p2", "127.0.0.2", NodeRole::Primary, 1, vec![(5001, 10000)]);
        let p3 = dummy_gossip(
            "p3",
            "127.0.0.3",
            NodeRole::Primary,
            1,
            vec![(10001, 16383)],
        );
        let mut r_node = dummy_gossip("rep1", "127.0.0.4", NodeRole::Replica, 1, vec![]);
        r_node.master_id = Some("p2".into());
        cs.apply_gossip(&shared, 1, &p2, &[p3, r_node], true);

        // Unknown reporter and Replica reporter cannot mark p2 failed or poison epoch.
        cs.apply_fail_notice("p2", "unknown-id", 50_000);
        cs.apply_fail_notice("p2", "rep1", 50_000);
        assert_eq!(cs.current_epoch(), 1);
        assert!(
            !cs.inner.read().nodes[*cs.inner.read().id_to_idx.get("p2").unwrap() as usize].fail
        );

        // Single primary reporter (1 < quorum=2) does not mark p2 failed.
        cs.apply_fail_notice("p2", "p3", 50_000);
        assert_eq!(cs.current_epoch(), 1);
        {
            let inner = cs.inner.read();
            let idx = *inner.id_to_idx.get("p2").unwrap() as usize;
            assert!(!inner.nodes[idx].fail);
            assert!(inner.cluster_ok);
        }
    }

    #[test]
    fn failover_votes_reject_slotless_voters_and_absurd_epochs() {
        let shared = shared_for_cluster_tests();
        let cs = &shared.cluster;
        let p_slots = dummy_gossip("p1", "127.0.0.2", NodeRole::Primary, 1, vec![(0, 16383)]);
        let p_slotless = dummy_gossip("p-empty", "127.0.0.3", NodeRole::Primary, 1, vec![]);
        let mut rep = dummy_gossip("rep", "127.0.0.4", NodeRole::Replica, 1, vec![]);
        rep.master_id = Some("p1".into());
        cs.apply_gossip(&shared, 1, &p_slots, &[p_slotless, rep], true);

        // Become replica of p1 and prepare an election at epoch 1.
        cs.replicate(&shared, "p1").unwrap();
        {
            let mut inner = cs.inner.write();
            inner.failover_auth_epoch = 1;
        }
        // Vote from slotless primary must be rejected.
        assert!(!cs.handle_auth_ack(&shared, "p-empty", 1, cs.my_id()));
        assert_eq!(cs.inner.read().nodes[0].role, NodeRole::Replica);

        // On a slot-owning primary, reject u64::MAX / absurd jump FailoverAuthReq.
        let shared_p = shared_for_cluster_tests();
        let cs_p = &shared_p.cluster;
        cs_p.add_slot_ranges(&[(0, 16383)]).unwrap();
        let mut rep2 = dummy_gossip("rep2", "127.0.0.5", NodeRole::Replica, 1, vec![]);
        rep2.master_id = Some(cs_p.my_id().to_string());
        cs_p.apply_gossip(&shared_p, 1, &rep2, &[], true);
        assert!(
            cs_p.handle_auth_request(
                "rep2",
                &AuthRequest {
                    epoch: u64::MAX,
                    master_id: cs_p.my_id().to_string(),
                    master_config_epoch: 1,
                    repl_offset: 0,
                    manual: true,
                },
            )
            .is_none()
        );
        assert!(
            cs_p.handle_auth_request(
                "rep2",
                &AuthRequest {
                    epoch: MAX_EPOCH_JUMP + 10,
                    master_id: cs_p.my_id().to_string(),
                    master_config_epoch: 1,
                    repl_offset: 0,
                    manual: true,
                },
            )
            .is_none()
        );
    }

    #[test]
    fn node_table_cap_gossip_limit_and_ip_validation() {
        let shared = shared_for_cluster_tests();
        let cs = &shared.cluster;

        // DNS hostname in sender.ip must be rejected by apply_gossip.
        let dns_peer = dummy_gossip("dns-peer", "evil.example.com", NodeRole::Primary, 1, vec![]);
        cs.apply_gossip(&shared, 1, &dns_peer, &[], true);
        assert_eq!(cs.inner.read().nodes.len(), 1);

        // Populate up to MAX_CLUSTER_NODES (self + 1023 peers), then verify cap holds without wrap.
        for i in 1..=(MAX_CLUSTER_NODES + 10) {
            let g = dummy_gossip(&format!("n-{i}"), "127.0.0.2", NodeRole::Primary, 1, vec![]);
            cs.apply_gossip(&shared, 1, &g, &[], true);
        }
        assert_eq!(cs.inner.read().nodes.len(), MAX_CLUSTER_NODES);

        // gossip_snapshot must cap `others` at MAX_GOSSIP_OTHERS (64).
        let (_, _, others, _) = cs.gossip_snapshot(&shared);
        assert_eq!(others.len(), MAX_GOSSIP_OTHERS);
    }

    #[test]
    fn two_step_transitive_replica_gossip_cannot_demote_primary() {
        let shared = shared_for_cluster_tests();
        let cs = &shared.cluster;
        cs.add_slot_ranges(&[(0, (SLOTS as u16) - 1)]).unwrap();

        // Step 1: Rogue sender gossips an accomplice node `hijack` in `others` as our Replica.
        // Because `hijack` only arrived transitively (`is_direct_sender == false`), `verified_replica` must remain false.
        let sender = dummy_gossip("sender", "127.0.0.2", NodeRole::Primary, 1, vec![]);
        let mut fake_rep = dummy_gossip("hijack", "127.0.0.3", NodeRole::Replica, 1, vec![]);
        fake_rep.master_id = Some(cs.my_id().to_string());
        cs.apply_gossip(&shared, 1, &sender, &[fake_rep], true);

        // Step 2: `hijack` claims Primary at higher epoch and steals all slots.
        // Primary must NOT auto-demote to `hijack` because `verified_replica` was never directly verified.
        let promote_hijack = dummy_gossip(
            "hijack",
            "127.0.0.3",
            NodeRole::Primary,
            10,
            vec![(0, (SLOTS as u16) - 1)],
        );
        cs.apply_gossip(&shared, 10, &promote_hijack, &[], true);
        let inner = cs.inner.read();
        assert_eq!(inner.nodes[0].role, NodeRole::Primary);
        assert!(inner.nodes[0].master_id.is_none());
    }

    #[test]
    fn cluster_ip_validation_blocks_metadata_unspecified_link_local_and_respects_loopback() {
        use std::net::IpAddr;

        for bad in [
            "169.254.169.254",
            "169.254.0.1",
            "0.0.0.0",
            "::",
            "255.255.255.255",
            "224.0.0.1",
            "ff02::1",
            "fe80::1",
            "::ffff:169.254.169.254",
            "::ffff:0.0.0.0",
        ] {
            let ip: IpAddr = bad.parse().unwrap();
            assert!(!is_valid_cluster_ip(ip, true), "should reject {bad}");
            assert!(!is_valid_cluster_ip(ip, false), "should reject {bad}");
        }

        let lo4: IpAddr = "127.0.0.1".parse().unwrap();
        let lo6: IpAddr = "::1".parse().unwrap();
        let lo_mapped: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        assert!(is_valid_cluster_ip(lo4, true));
        assert!(is_valid_cluster_ip(lo6, true));
        assert!(is_valid_cluster_ip(lo_mapped, true));
        assert!(!is_valid_cluster_ip(lo4, false));
        assert!(!is_valid_cluster_ip(lo6, false));
        assert!(!is_valid_cluster_ip(lo_mapped, false));

        let priv4: IpAddr = "10.0.1.5".parse().unwrap();
        assert!(is_valid_cluster_ip(priv4, false));

        // Non-loopback node must reject loopback gossip entries via apply_gossip.
        let mut cfg = Config::for_tests();
        cfg.cluster_enabled = true;
        cfg.cluster_secret = Some("test-cluster-secret".into());
        cfg.cluster_announce_ip = Some("10.0.1.5".into());
        let shared = Arc::new(Shared::new(cfg));
        let lo_peer = dummy_gossip("lo-peer", "127.0.0.1", NodeRole::Primary, 1, vec![]);
        shared.cluster.apply_gossip(&shared, 1, &lo_peer, &[], true);
        let meta_peer = dummy_gossip("meta-peer", "169.254.169.254", NodeRole::Primary, 1, vec![]);
        shared
            .cluster
            .apply_gossip(&shared, 1, &meta_peer, &[], true);
        assert_eq!(shared.cluster.inner.read().nodes.len(), 1);
    }

    #[test]
    fn direct_two_step_gossip_without_replsync_cannot_demote_and_epoch_jump_is_bounded() {
        let shared = shared_for_cluster_tests();
        let cs = &shared.cluster;
        cs.add_slot_ranges(&[(0, (SLOTS as u16) - 1)]).unwrap();
        let base_epoch = cs.current_epoch();

        // Absurd epoch jump (> MAX_EPOCH_JUMP) must be ignored by bump_current_epoch_if_higher and gossip.
        cs.bump_current_epoch_if_higher(base_epoch.saturating_add(MAX_EPOCH_JUMP + 5));
        assert_eq!(cs.current_epoch(), base_epoch);

        // Even a direct Ping claiming `role = Replica, master_id = self` does NOT grant `verified_replica`.
        let mut direct_rep = dummy_gossip("direct-rep", "127.0.0.4", NodeRole::Replica, 1, vec![]);
        direct_rep.master_id = Some(cs.my_id().to_string());
        cs.apply_gossip(&shared, 1, &direct_rep, &[], true);
        {
            let inner = cs.inner.read();
            let idx = *inner.id_to_idx.get("direct-rep").unwrap() as usize;
            assert!(!inner.nodes[idx].verified_replica);
        }

        // Manual failover request from unverified replica is rejected.
        assert!(
            cs.handle_auth_request(
                "direct-rep",
                &AuthRequest {
                    epoch: base_epoch + 1,
                    master_id: cs.my_id().to_string(),
                    master_config_epoch: 0,
                    repl_offset: 0,
                    manual: true,
                },
            )
            .is_none()
        );

        // Real replication sync verification enables manual failover vote.
        let mut real_rep = dummy_gossip("real-rep", "127.0.0.5", NodeRole::Replica, 1, vec![]);
        real_rep.port = 7005;
        real_rep.master_id = Some(cs.my_id().to_string());
        cs.apply_gossip(&shared, 1, &real_rep, &[], true);
        cs.mark_verified_replica_by_addr("127.0.0.5", 7005);
        assert!(
            cs.handle_auth_request(
                "real-rep",
                &AuthRequest {
                    epoch: base_epoch + 2,
                    master_id: cs.my_id().to_string(),
                    master_config_epoch: 0,
                    repl_offset: 0,
                    manual: true,
                },
            )
            .is_some()
        );

        // Direct step 2 promotion of unverified `direct-rep` at higher epoch still cannot auto-demote primary.
        let promote_direct = dummy_gossip(
            "direct-rep",
            "127.0.0.4",
            NodeRole::Primary,
            5,
            vec![(0, (SLOTS as u16) - 1)],
        );
        cs.apply_gossip(&shared, 5, &promote_direct, &[], true);
        assert_eq!(cs.inner.read().nodes[0].role, NodeRole::Primary);
        assert!(cs.inner.read().nodes[0].master_id.is_none());
    }
}
