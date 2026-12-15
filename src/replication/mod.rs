//! Forkless Primary -> Replica replication using `.crab` streaming and an in-memory circular WAL backlog.

use crate::commands::Shared;
use crate::config::parse_replicaof;
use crate::persistence::{Persist, snapshot, wal};
use crate::protocol::{Args, Limits, Parsed, Parser};
use bytes::{Buf, Bytes, BytesMut};
use parking_lot::{Mutex, RwLock, RwLockReadGuard};
use sha1_smol::Sha1;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{
    AtomicBool, AtomicU16, AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, Semaphore, mpsc, watch};
use tracing::{debug, info};

const FRAME_BATCH_LIMIT: usize = 128;
const OUT_FLUSH: usize = 64 * 1024;
const ACK_INTERVAL: Duration = Duration::from_millis(250);
const INITIAL_BACKOFF: Duration = Duration::from_millis(50);
const MAX_BACKOFF: Duration = Duration::from_millis(1000);
const REPL_QUEUE_CAPACITY: usize = 4096;
const REPL_QUEUE_MAX_BYTES: usize = 64 * 1024 * 1024;
const REPL_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const REPL_READ_TIMEOUT: Duration = Duration::from_secs(60);
const REPL_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONCURRENT_FULL_SYNCS: usize = 4;

static REPL_ID_SEQ: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static REPL_GUARD_DEPTH: Cell<u32> = const { Cell::new(0) };
    static REPL_ELIGIBLE: Cell<bool> = const { Cell::new(false) };
}

/// Generates a random 40-character lowercase hex replication ID.
pub fn generate_repl_id() -> String {
    let mut sha = Sha1::new();
    let r1 = ahash::RandomState::new().hash_one(REPL_ID_SEQ.fetch_add(1, Relaxed));
    let r2 = ahash::RandomState::new().hash_one(std::process::id());
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let inst_ns = Instant::now().elapsed().as_nanos();
    sha.update(&r1.to_le_bytes());
    sha.update(&r2.to_le_bytes());
    sha.update(&now_ns.to_le_bytes());
    sha.update(&inst_ns.to_le_bytes());
    let digest = sha.digest().bytes();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(40);
    for &b in &digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplicaState {
    WaitSnap,
    Online,
}

impl ReplicaState {
    fn as_str(self) -> &'static str {
        match self {
            Self::WaitSnap => "wait_bgsave",
            Self::Online => "online",
        }
    }
}

enum ReplMsg {
    Frame(Bytes),
    GetAck,
    Disconnect,
}

struct ReplicaEntry {
    ip: String,
    port: u16,
    state: ReplicaState,
    ack_offset: u64,
    last_ack: Instant,
    tx: mpsc::Sender<ReplMsg>,
    queued_bytes: Arc<AtomicUsize>,
}

struct ReplSub {
    id: u64,
    rx: mpsc::Receiver<ReplMsg>,
    queued_bytes: Arc<AtomicUsize>,
    offset: u64,
}

struct Backlog {
    buf: VecDeque<u8>,
    base_offset: u64,
    end_offset: u64,
    max_bytes: usize,
    subscribers: HashMap<u64, ReplicaEntry>,
    next_id: u64,
}

impl Backlog {
    fn new(max_bytes: usize) -> Self {
        Self {
            buf: VecDeque::new(),
            base_offset: 0,
            end_offset: 0,
            max_bytes,
            subscribers: HashMap::new(),
            next_id: 1,
        }
    }

    fn push_frame(&mut self, frame: &[u8]) {
        let flen = frame.len();
        if flen == 0 {
            return;
        }
        if self.max_bytes == 0 || flen > self.max_bytes {
            self.buf.clear();
            self.end_offset += flen as u64;
            self.base_offset = self.end_offset;
        } else {
            while self.buf.len() + flen > self.max_bytes {
                if self.buf.len() < 4 {
                    self.buf.clear();
                    self.base_offset = self.end_offset;
                    break;
                }
                let body_len =
                    u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]])
                        as usize;
                let total = 4 + body_len;
                if total > self.buf.len() {
                    self.buf.clear();
                    self.base_offset = self.end_offset;
                    break;
                }
                self.buf.drain(..total);
                self.base_offset += total as u64;
            }
            self.buf.extend(frame);
            self.end_offset += flen as u64;
        }

        if !self.subscribers.is_empty() {
            let shared_frame = Bytes::copy_from_slice(frame);
            self.subscribers.retain(|_, sub| {
                let cur = sub.queued_bytes.load(Relaxed);
                if cur.saturating_add(flen) > REPL_QUEUE_MAX_BYTES {
                    return false;
                }
                match sub.tx.try_send(ReplMsg::Frame(shared_frame.clone())) {
                    Ok(()) => {
                        sub.queued_bytes.fetch_add(flen, Relaxed);
                        true
                    }
                    Err(_) => false,
                }
            });
        }
    }

    fn set_max_bytes(&mut self, max_bytes: usize) {
        self.max_bytes = max_bytes;
        if max_bytes == 0 {
            self.buf.clear();
            self.base_offset = self.end_offset;
            return;
        }
        while self.buf.len() > max_bytes {
            if self.buf.len() < 4 {
                self.buf.clear();
                self.base_offset = self.end_offset;
                break;
            }
            let body_len =
                u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
            let total = 4 + body_len;
            if total > self.buf.len() {
                self.buf.clear();
                self.base_offset = self.end_offset;
                break;
            }
            self.buf.drain(..total);
            self.base_offset += total as u64;
        }
    }

    /// Returns catch-up bytes from `offset` if `offset` is within `[base_offset, end_offset]` and
    /// sits on an exact frame boundary.
    fn slice_from(&self, offset: u64) -> Option<Vec<u8>> {
        if offset < self.base_offset || offset > self.end_offset {
            return None;
        }
        if offset == self.end_offset {
            return Some(Vec::new());
        }
        let target_rel = (offset - self.base_offset) as usize;
        let mut cur = 0usize;
        while cur < target_rel {
            if cur + 4 > self.buf.len() {
                return None;
            }
            let body_len = u32::from_le_bytes([
                self.buf[cur],
                self.buf[cur + 1],
                self.buf[cur + 2],
                self.buf[cur + 3],
            ]) as usize;
            let total = 4 + body_len;
            if body_len < 13 || cur + total > self.buf.len() {
                return None;
            }
            cur += total;
        }
        if cur != target_rel {
            return None;
        }
        let (a, b) = self.buf.as_slices();
        let mut out = Vec::with_capacity(self.buf.len() - target_rel);
        if target_rel < a.len() {
            out.extend_from_slice(&a[target_rel..]);
            out.extend_from_slice(b);
        } else {
            out.extend_from_slice(&b[target_rel - a.len()..]);
        }
        Some(out)
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

struct UpstreamState {
    target: Option<(String, u16)>,
    generation: u64,
    link_up: bool,
    sync_in_progress: bool,
    last_io_at: Option<Instant>,
    master_repl_id: Option<String>,
    applied_offset: u64,
}

impl UpstreamState {
    fn new(target: Option<(String, u16)>) -> Self {
        Self {
            target,
            generation: 0,
            link_up: false,
            sync_in_progress: false,
            last_io_at: None,
            master_repl_id: None,
            applied_offset: 0,
        }
    }
}

/// RAII guard for write commands when replication is active.
/// Keeps zero overhead (`active == false` -> 1 relaxed/acquire load) when no replicas exist.
pub struct WriteGuard<'a> {
    _read: Option<RwLockReadGuard<'a, ()>>,
    prev_eligible: bool,
    entered: bool,
}

impl Drop for WriteGuard<'_> {
    fn drop(&mut self) {
        if self.entered {
            REPL_ELIGIBLE.with(|e| e.set(self.prev_eligible));
            REPL_GUARD_DEPTH.with(|d| d.set(0));
        }
    }
}

/// Shared replication coordinator for both Primary and Replica roles.
pub struct Replication {
    repl_id: RwLock<String>,
    active: AtomicBool,
    snapshot_fence: RwLock<()>,
    master_offset: AtomicU64,
    backlog: Mutex<Backlog>,
    ack_tx: watch::Sender<u64>,
    ack_rx: watch::Receiver<u64>,
    listening_port: AtomicU16,
    role_slave: AtomicBool,
    read_only: AtomicBool,
    masterauth: RwLock<Option<String>>,
    masteruser: RwLock<Option<String>>,
    tls_replication: AtomicBool,
    tls_connector: RwLock<Option<tokio_rustls::TlsConnector>>,
    max_snapshot_bytes: AtomicU64,
    full_sync_sem: Arc<Semaphore>,
    upstream: Mutex<UpstreamState>,
    supervisor_notify: Notify,
    sync_full: AtomicU64,
    sync_partial_ok: AtomicU64,
    sync_partial_err: AtomicU64,
}

impl Replication {
    pub fn try_new(config: &crate::config::Config) -> Result<Self, String> {
        let target = match config.replicaof.as_deref() {
            Some(spec) => parse_replicaof(spec)?,
            None => None,
        };
        let tls_connector = crate::tls::build_tls_connector(config)?;
        let is_slave = target.is_some();
        let (ack_tx, ack_rx) = watch::channel(0u64);
        let cap = usize::try_from(config.repl_backlog_size).unwrap_or(usize::MAX);
        Ok(Self {
            repl_id: RwLock::new(generate_repl_id()),
            active: AtomicBool::new(false),
            snapshot_fence: RwLock::new(()),
            master_offset: AtomicU64::new(0),
            backlog: Mutex::new(Backlog::new(cap)),
            ack_tx,
            ack_rx,
            listening_port: AtomicU16::new(config.effective_port()),
            role_slave: AtomicBool::new(is_slave),
            read_only: AtomicBool::new(config.replica_read_only),
            masterauth: RwLock::new(config.masterauth.clone()),
            masteruser: RwLock::new(config.masteruser.clone()),
            tls_replication: AtomicBool::new(config.tls_replication),
            tls_connector: RwLock::new(tls_connector),
            max_snapshot_bytes: AtomicU64::new(config.repl_max_snapshot_bytes),
            full_sync_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_FULL_SYNCS)),
            upstream: Mutex::new(UpstreamState::new(target)),
            supervisor_notify: Notify::new(),
            sync_full: AtomicU64::new(0),
            sync_partial_ok: AtomicU64::new(0),
            sync_partial_err: AtomicU64::new(0),
        })
    }

    pub fn has_masterauth(&self) -> bool {
        self.masterauth
            .read()
            .as_deref()
            .is_some_and(|s| !s.is_empty())
    }

    pub fn masterauth(&self) -> Option<String> {
        self.masterauth.read().clone()
    }

    pub fn set_masterauth(&self, auth: Option<String>) {
        *self.masterauth.write() = auth.filter(|s| !s.is_empty());
    }

    pub fn masteruser(&self) -> Option<String> {
        self.masteruser.read().clone()
    }

    pub fn set_masteruser(&self, user: Option<String>) {
        *self.masteruser.write() = user.filter(|s| !s.is_empty());
    }

    pub fn tls_replication(&self) -> bool {
        self.tls_replication.load(Acquire)
    }

    pub fn tls_connector(&self) -> Option<tokio_rustls::TlsConnector> {
        self.tls_connector.read().clone()
    }

    pub fn set_tls_replication(
        &self,
        on: bool,
        config: &crate::config::Config,
    ) -> Result<(), String> {
        if on {
            let connector = crate::tls::build_tls_connector_from_files(
                config.tls_ca_cert_file.as_deref(),
                config.tls_cert_file.as_deref(),
                config.tls_key_file.as_deref(),
            )?;
            *self.tls_connector.write() = Some(connector);
        } else {
            *self.tls_connector.write() = None;
        }
        self.tls_replication.store(on, Release);
        Ok(())
    }

    pub fn max_snapshot_bytes(&self) -> u64 {
        self.max_snapshot_bytes.load(Relaxed)
    }

    pub fn set_max_snapshot_bytes(&self, bytes: u64) {
        self.max_snapshot_bytes.store(bytes, Relaxed);
    }

    pub fn set_listening_port(&self, port: u16) {
        self.listening_port.store(port, Relaxed);
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active.load(Acquire)
    }

    #[inline]
    pub fn is_write_eligible() -> bool {
        REPL_ELIGIBLE.with(|e| e.get())
    }

    #[inline]
    pub fn enter_write(&self) -> WriteGuard<'_> {
        let depth = REPL_GUARD_DEPTH.with(|d| d.get());
        if depth > 0 || !self.active.load(Acquire) {
            return WriteGuard {
                _read: None,
                prev_eligible: false,
                entered: false,
            };
        }
        let guard = self.snapshot_fence.read();
        let prev_eligible = REPL_ELIGIBLE.with(|e| {
            let prev = e.get();
            e.set(true);
            prev
        });
        REPL_GUARD_DEPTH.with(|d| d.set(1));
        WriteGuard {
            _read: Some(guard),
            prev_eligible,
            entered: true,
        }
    }

    #[inline]
    pub fn is_replica(&self) -> bool {
        self.role_slave.load(Acquire)
    }

    #[inline]
    pub fn is_read_only_replica(&self) -> bool {
        self.role_slave.load(Acquire) && self.read_only.load(Relaxed)
    }

    pub fn read_only(&self) -> bool {
        self.read_only.load(Relaxed)
    }

    pub fn set_read_only(&self, on: bool) {
        self.read_only.store(on, Relaxed);
    }

    pub fn backlog_size(&self) -> usize {
        self.backlog.lock().max_bytes
    }

    pub fn set_backlog_size(&self, bytes: usize) {
        self.backlog.lock().set_max_bytes(bytes);
    }

    pub fn master_offset(&self) -> u64 {
        self.master_offset.load(Acquire)
    }

    /// Returns the replication offset relevant to this node's current role:
    /// `applied_offset` when acting as a replica, `master_offset` when primary.
    pub fn offset(&self) -> u64 {
        if self.is_replica() {
            self.upstream.lock().applied_offset
        } else {
            self.master_offset.load(Acquire)
        }
    }

    pub fn is_link_up(&self) -> bool {
        self.upstream.lock().link_up
    }

    pub fn repl_id(&self) -> String {
        self.repl_id.read().clone()
    }

    /// Activates WAL backlog capture. Returns `true` if already active.
    pub fn activate(&self, persist: &Persist) -> bool {
        let was = self.active.swap(true, Release);
        persist.set_repl_active(true);
        was
    }

    pub fn publish_frame(&self, frame: &[u8]) {
        let mut bl = self.backlog.lock();
        bl.push_frame(frame);
        self.master_offset.store(bl.end_offset, Release);
    }

    pub fn ack_watch(&self) -> watch::Receiver<u64> {
        self.ack_rx.clone()
    }

    pub fn count_acked(&self, target_offset: u64) -> usize {
        let bl = self.backlog.lock();
        bl.subscribers
            .values()
            .filter(|sub| sub.state == ReplicaState::Online && sub.ack_offset >= target_offset)
            .count()
    }

    pub fn request_ack_all(&self) {
        let bl = self.backlog.lock();
        for sub in bl.subscribers.values() {
            if sub.state == ReplicaState::Online {
                let _ = sub.tx.try_send(ReplMsg::GetAck);
            }
        }
    }

    /// Configures this instance as a replica of `host:port`.
    pub fn replicaof(&self, host: String, port: u16) {
        let mut up = self.upstream.lock();
        if up
            .target
            .as_ref()
            .is_some_and(|(h, p)| h == &host && *p == port)
            && up.link_up
        {
            return;
        }
        if up
            .target
            .as_ref()
            .is_none_or(|(h, p)| h != &host || *p != port)
        {
            up.master_repl_id = None;
            up.applied_offset = 0;
        }
        up.target = Some((host, port));
        up.generation += 1;
        up.link_up = false;
        up.sync_in_progress = false;
        self.role_slave.store(true, Release);
        drop(up);

        // Disconnect downstream replicas if any were attached.
        let mut bl = self.backlog.lock();
        for sub in bl.subscribers.values() {
            let _ = sub.tx.try_send(ReplMsg::Disconnect);
        }
        bl.subscribers.clear();
        drop(bl);
        self.bump_ack_watch();
        self.supervisor_notify.notify_one();
    }

    /// Promotes a replica to primary, disconnecting from any upstream and issuing a new `repl_id`.
    pub fn replicaof_no_one(&self) {
        let mut up = self.upstream.lock();
        let was_slave = self.role_slave.swap(false, Release);
        up.target = None;
        up.generation += 1;
        up.link_up = false;
        up.sync_in_progress = false;
        up.master_repl_id = None;
        drop(up);
        if was_slave {
            *self.repl_id.write() = generate_repl_id();
        }
        self.supervisor_notify.notify_one();
    }

    fn bump_ack_watch(&self) {
        self.ack_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    fn register_replica_at_head(&self, ip: &str, port: u16) -> ReplSub {
        let (tx, rx) = mpsc::channel(REPL_QUEUE_CAPACITY);
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let mut bl = self.backlog.lock();
        let id = bl.alloc_id();
        let offset = bl.end_offset;
        bl.subscribers.insert(
            id,
            ReplicaEntry {
                ip: ip.to_string(),
                port,
                state: ReplicaState::WaitSnap,
                ack_offset: 0,
                last_ack: Instant::now(),
                tx,
                queued_bytes: Arc::clone(&queued_bytes),
            },
        );
        ReplSub {
            id,
            rx,
            queued_bytes,
            offset,
        }
    }

    fn try_partial_resync(
        &self,
        req_id: &str,
        req_offset: i64,
        ip: &str,
        port: u16,
    ) -> Option<PartialResync> {
        if req_offset < 0 {
            return None;
        }
        let my_id = self.repl_id.read().clone();
        if req_id != my_id {
            return None;
        }
        let off = req_offset as u64;
        let mut bl = self.backlog.lock();
        let catchup = bl.slice_from(off)?;
        let (tx, rx) = mpsc::channel(REPL_QUEUE_CAPACITY);
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let id = bl.alloc_id();
        bl.subscribers.insert(
            id,
            ReplicaEntry {
                ip: ip.to_string(),
                port,
                state: ReplicaState::Online,
                ack_offset: off,
                last_ack: Instant::now(),
                tx,
                queued_bytes: Arc::clone(&queued_bytes),
            },
        );
        Some(PartialResync {
            my_id,
            catchup,
            start_off: off,
            sub: ReplSub {
                id,
                rx,
                queued_bytes,
                offset: off,
            },
        })
    }

    fn mark_online(&self, id: u64) {
        if let Some(sub) = self.backlog.lock().subscribers.get_mut(&id) {
            sub.state = ReplicaState::Online;
        }
        self.bump_ack_watch();
    }

    fn update_replica_ack(&self, id: u64, offset: u64) {
        {
            let mut bl = self.backlog.lock();
            if let Some(sub) = bl.subscribers.get_mut(&id) {
                sub.ack_offset = sub.ack_offset.max(offset);
                sub.last_ack = Instant::now();
            }
        }
        self.bump_ack_watch();
    }

    fn remove_replica(&self, id: u64) {
        self.backlog.lock().subscribers.remove(&id);
        self.bump_ack_watch();
    }

    pub fn format_info(&self, out: &mut String) {
        out.push_str("# Replication\r\n");
        if self.is_replica() {
            let up = self.upstream.lock();
            let (host, port) = up
                .target
                .as_ref()
                .map(|(h, p)| (h.clone(), *p))
                .unwrap_or_else(|| (String::new(), 0));
            let link_status = if up.link_up { "up" } else { "down" };
            let last_io = up.last_io_at.map(|t| t.elapsed().as_secs()).unwrap_or(0);
            let sync_in_progress = u8::from(up.sync_in_progress);
            let master_id = up
                .master_repl_id
                .clone()
                .unwrap_or_else(|| "0000000000000000000000000000000000000000".to_string());
            let offset = up.applied_offset;
            drop(up);
            let bl = self.backlog.lock();
            let connected_slaves = bl.subscribers.len();
            drop(bl);
            let _ = write!(
                out,
                "role:slave\r\nmaster_host:{host}\r\nmaster_port:{port}\r\nmaster_link_status:{link_status}\r\nmaster_last_io_seconds_ago:{last_io}\r\nmaster_sync_in_progress:{sync_in_progress}\r\nmaster_replid:{master_id}\r\nslave_repl_offset:{offset}\r\nmaster_repl_offset:{offset}\r\nslave_read_only:{}\r\nconnected_slaves:{connected_slaves}\r\n",
                u8::from(self.read_only.load(Relaxed)),
            );
        } else {
            let my_id = self.repl_id.read().clone();
            let bl = self.backlog.lock();
            let connected = bl.subscribers.len();
            let master_off = bl.end_offset;
            let active = u8::from(self.active.load(Acquire));
            let bl_size = bl.max_bytes;
            let bl_first = if bl.buf.is_empty() { 0 } else { bl.base_offset };
            let bl_hist = bl.buf.len();
            let mut slaves: Vec<(u64, String, u16, &'static str, u64, u64)> = bl
                .subscribers
                .iter()
                .map(|(&id, s)| {
                    (
                        id,
                        s.ip.clone(),
                        s.port,
                        s.state.as_str(),
                        s.ack_offset,
                        s.last_ack.elapsed().as_secs(),
                    )
                })
                .collect();
            drop(bl);
            slaves.sort_by_key(|x| x.0);
            let _ = write!(out, "role:master\r\nconnected_slaves:{connected}\r\n");
            for (idx, (_, ip, port, state, off, lag)) in slaves.iter().enumerate() {
                let _ = write!(
                    out,
                    "slave{idx}:ip={ip},port={port},state={state},offset={off},lag={lag}\r\n"
                );
            }
            let _ = write!(
                out,
                "master_replid:{my_id}\r\nmaster_replid2:0000000000000000000000000000000000000000\r\nmaster_repl_offset:{master_off}\r\nsecond_repl_offset:-1\r\nrepl_backlog_active:{active}\r\nrepl_backlog_size:{bl_size}\r\nrepl_backlog_first_byte_offset:{bl_first}\r\nrepl_backlog_histlen:{bl_hist}\r\nsync_full:{}\r\nsync_partial_ok:{}\r\nsync_partial_err:{}\r\n",
                self.sync_full.load(Relaxed),
                self.sync_partial_ok.load(Relaxed),
                self.sync_partial_err.load(Relaxed),
            );
        }
    }
}

struct PartialResync {
    my_id: String,
    catchup: Vec<u8>,
    start_off: u64,
    sub: ReplSub,
}

struct ReplicaDropGuard {
    repl: Arc<Replication>,
    id: u64,
}

impl Drop for ReplicaDropGuard {
    fn drop(&mut self) {
        self.repl.remove_replica(self.id);
    }
}

/// Primary side of a `CRABREPL` replication connection after `REPLSYNC <id> <offset>`.
pub async fn serve_replica_link<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    shared: Arc<Shared>,
    addr: SocketAddr,
    mut read_buf: BytesMut,
    req_id: String,
    req_offset: i64,
    repl_port: Option<u16>,
) -> io::Result<()> {
    let ip = addr.ip().to_string();
    let port = repl_port.unwrap_or_else(|| addr.port());

    let was_active = shared.repl.activate(&shared.persist);
    if !was_active {
        // One-time brief grace window so any microsecond-long pre-active command completes before
        // the initial snapshot fence runs.
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    if let Some(PartialResync {
        my_id,
        catchup,
        start_off,
        sub,
    }) = shared
        .repl
        .try_partial_resync(&req_id, req_offset, &ip, port)
    {
        shared.repl.sync_partial_ok.fetch_add(1, Relaxed);
        shared.cluster.mark_verified_replica_by_addr(&ip, port);
        let rep_id = sub.id;
        let _guard = ReplicaDropGuard {
            repl: Arc::clone(&shared.repl),
            id: rep_id,
        };
        let header = format!("+CONTINUE {my_id} {start_off}\r\n");
        write_all_timeout(&mut stream, header.as_bytes(), REPL_WRITE_TIMEOUT).await?;
        if !catchup.is_empty() {
            write_all_timeout(&mut stream, &catchup, REPL_WRITE_TIMEOUT).await?;
        }
        flush_timeout(&mut stream, REPL_WRITE_TIMEOUT).await?;
        info!(%addr, port, offset = start_off, catchup_bytes = catchup.len(), "replica partial resync");
        return stream_to_replica(stream, &shared, sub, &mut read_buf).await;
    }

    let Ok(full_sync_permit) = Arc::clone(&shared.repl.full_sync_sem).try_acquire_owned() else {
        let _ = write_all_timeout(
            &mut stream,
            b"-ERR max concurrent full syncs reached\r\n",
            REPL_WRITE_TIMEOUT,
        )
        .await;
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "max concurrent full syncs reached",
        ));
    };

    if req_id != "?" {
        shared.repl.sync_partial_err.fetch_add(1, Relaxed);
    }
    shared.repl.sync_full.fetch_add(1, Relaxed);

    let shared_bg = Arc::clone(&shared);
    let ip_bg = ip.clone();
    let (snap_bytes, sub) = tokio::task::spawn_blocking(move || {
        let _snap_gate = shared_bg.persist.lock_snap_gate();
        let epoch = shared_bg.persist.next_epoch();
        let mut sub_out = None;
        let bytes = snapshot::write_snapshot_bytes(&shared_bg.db, epoch, |db, tx| {
            let _fence = shared_bg.repl.snapshot_fence.write();
            let sub = shared_bg.repl.register_replica_at_head(&ip_bg, port);
            db.arm_snapshot(tx);
            sub_out = Some(sub);
        })?;
        let sub = sub_out.expect("arm closure always runs");
        Ok::<_, String>((bytes, sub))
    })
    .await
    .map_err(|e| io::Error::other(e.to_string()))?
    .map_err(io::Error::other)?;

    shared.cluster.mark_verified_replica_by_addr(&ip, port);
    let rep_id = sub.id;
    let snap_offset = sub.offset;
    let _guard = ReplicaDropGuard {
        repl: Arc::clone(&shared.repl),
        id: rep_id,
    };

    let my_id = shared.repl.repl_id();
    let header = format!(
        "+FULLRESYNC {my_id} {snap_offset}\r\n${}\r\n",
        snap_bytes.len()
    );
    write_all_timeout(&mut stream, header.as_bytes(), REPL_WRITE_TIMEOUT).await?;
    write_all_timeout(&mut stream, &snap_bytes, REPL_WRITE_TIMEOUT).await?;
    write_all_timeout(&mut stream, b"\r\n", REPL_WRITE_TIMEOUT).await?;
    flush_timeout(&mut stream, REPL_WRITE_TIMEOUT).await?;
    drop(full_sync_permit);
    shared.repl.mark_online(rep_id);
    info!(%addr, port, snap_bytes = snap_bytes.len(), offset = snap_offset, "replica full sync sent");

    stream_to_replica(stream, &shared, sub, &mut read_buf).await
}

async fn write_all_timeout<S: AsyncWrite + Unpin>(
    stream: &mut S,
    buf: &[u8],
    timeout: Duration,
) -> io::Result<()> {
    match tokio::time::timeout(timeout, stream.write_all(buf)).await {
        Ok(res) => res,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "replication socket write timed out",
        )),
    }
}

async fn flush_timeout<S: AsyncWrite + Unpin>(stream: &mut S, timeout: Duration) -> io::Result<()> {
    match tokio::time::timeout(timeout, stream.flush()).await {
        Ok(res) => res,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "replication socket flush timed out",
        )),
    }
}

async fn stream_to_replica<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    shared: &Shared,
    mut sub: ReplSub,
    read_buf: &mut BytesMut,
) -> io::Result<()> {
    stream_to_replica_with_timeout(&mut stream, shared, &mut sub, read_buf, REPL_WRITE_TIMEOUT)
        .await
}

async fn stream_to_replica_with_timeout<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    shared: &Shared,
    sub: &mut ReplSub,
    read_buf: &mut BytesMut,
    write_timeout: Duration,
) -> io::Result<()> {
    let mut out = Vec::with_capacity(OUT_FLUSH);
    let mut parser = Parser::new();
    let limits = Limits::default();

    // Process any already-buffered ACKs first.
    process_replica_acks(read_buf, &mut parser, &limits, shared, sub.id)?;

    loop {
        tokio::select! {
            biased;
            msg = sub.rx.recv() => {
                let Some(first) = msg else {
                    return Ok(());
                };
                if !append_repl_msg(&mut out, first, &sub.queued_bytes) {
                    if !out.is_empty() {
                        let _ = write_all_timeout(stream, &out, write_timeout).await;
                        let _ = flush_timeout(stream, write_timeout).await;
                    }
                    return Ok(());
                }
                while out.len() < OUT_FLUSH {
                    match sub.rx.try_recv() {
                        Ok(next) => {
                            if !append_repl_msg(&mut out, next, &sub.queued_bytes) {
                                if !out.is_empty() {
                                    let _ = write_all_timeout(stream, &out, write_timeout).await;
                                    let _ = flush_timeout(stream, write_timeout).await;
                                }
                                return Ok(());
                            }
                        }
                        Err(_) => break,
                    }
                }
                write_all_timeout(stream, &out, write_timeout).await?;
                flush_timeout(stream, write_timeout).await?;
                out.clear();
            }
            read_res = stream.read_buf(read_buf) => {
                if read_res? == 0 {
                    return Ok(());
                }
                process_replica_acks(read_buf, &mut parser, &limits, shared, sub.id)?;
            }
        }
    }
}

fn append_repl_msg(out: &mut Vec<u8>, msg: ReplMsg, queued_bytes: &AtomicUsize) -> bool {
    match msg {
        ReplMsg::Frame(bytes) => {
            queued_bytes.fetch_sub(bytes.len(), Relaxed);
            out.extend_from_slice(&bytes);
            true
        }
        ReplMsg::GetAck => {
            out.extend_from_slice(&0u32.to_le_bytes());
            true
        }
        ReplMsg::Disconnect => false,
    }
}

fn process_replica_acks(
    read_buf: &mut BytesMut,
    parser: &mut Parser,
    limits: &Limits,
    shared: &Shared,
    replica_id: u64,
) -> io::Result<()> {
    let mut pos = 0;
    loop {
        match parser.parse(&read_buf[pos..], limits) {
            Ok(Parsed::Command { consumed, inline }) => {
                let base: &[u8] = if inline {
                    &parser.scratch
                } else {
                    &read_buf[pos..]
                };
                let args = Args::new(base, &parser.args);
                if args.len() >= 3
                    && args.get(0).eq_ignore_ascii_case(b"REPLCONF")
                    && args.get(1).eq_ignore_ascii_case(b"ACK")
                    && let Some(off) = std::str::from_utf8(args.get(2))
                        .ok()
                        .and_then(|s| s.parse::<u64>().ok())
                {
                    shared.repl.update_replica_ack(replica_id, off);
                }
                pos += consumed;
            }
            Ok(Parsed::Empty { consumed }) => pos += consumed,
            Ok(Parsed::Incomplete) => break,
            Err(e) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("replica ack protocol error: {}", e.0),
                ));
            }
        }
    }
    read_buf.advance(pos);
    Ok(())
}

/// Long-running supervisor task on the main runtime managing the upstream replication connection.
pub async fn replica_supervisor(shared: Arc<Shared>, mut stop: watch::Receiver<bool>) {
    let mut backoff = INITIAL_BACKOFF;
    loop {
        if *stop.borrow() {
            return;
        }
        let (target, gen_id) = {
            let up = shared.repl.upstream.lock();
            (up.target.clone(), up.generation)
        };
        let Some((host, port)) = target else {
            tokio::select! {
                _ = stop.changed() => return,
                _ = shared.repl.supervisor_notify.notified() => {}
            }
            backoff = INITIAL_BACKOFF;
            continue;
        };

        let result = tokio::select! {
            _ = stop.changed() => return,
            _ = wait_generation_change(&shared.repl, gen_id) => {
                backoff = INITIAL_BACKOFF;
                continue;
            }
            res = connect_and_replicate(&shared, &host, port, gen_id) => res,
        };

        {
            let mut up = shared.repl.upstream.lock();
            if up.generation == gen_id {
                up.link_up = false;
                up.sync_in_progress = false;
            } else {
                backoff = INITIAL_BACKOFF;
                continue;
            }
        }

        match result {
            Ok(()) => backoff = INITIAL_BACKOFF,
            Err(err) => {
                debug!(%host, port, %err, "replication upstream disconnected");
            }
        }

        tokio::select! {
            _ = stop.changed() => return,
            _ = wait_generation_change(&shared.repl, gen_id) => {
                backoff = INITIAL_BACKOFF;
            }
            _ = tokio::time::sleep(backoff) => {
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
    }
}

async fn wait_generation_change(repl: &Replication, gen_id: u64) {
    loop {
        repl.supervisor_notify.notified().await;
        if repl.upstream.lock().generation != gen_id {
            return;
        }
    }
}

async fn connect_and_replicate(
    shared: &Arc<Shared>,
    host: &str,
    port: u16,
    gen_id: u64,
) -> Result<(), String> {
    let tcp = tokio::time::timeout(REPL_CONNECT_TIMEOUT, TcpStream::connect((host, port)))
        .await
        .map_err(|_| format!("connect timeout {host}:{port}"))?
        .map_err(|e| format!("connect {host}:{port}: {e}"))?;
    tcp.set_nodelay(true)
        .map_err(|e| format!("set_nodelay: {e}"))?;

    if let Some(connector) = shared.repl.tls_connector() {
        let server_name = rustls_pki_types::ServerName::try_from(host.to_string())
            .map_err(|e| format!("invalid TLS server name '{host}': {e}"))?;
        let tls_stream =
            tokio::time::timeout(REPL_CONNECT_TIMEOUT, connector.connect(server_name, tcp))
                .await
                .map_err(|_| format!("TLS handshake timeout {host}:{port}"))?
                .map_err(|e| format!("TLS handshake {host}:{port}: {e}"))?;
        replicate_over_stream(tls_stream, shared, gen_id).await
    } else {
        replicate_over_stream(tcp, shared, gen_id).await
    }
}

async fn replicate_over_stream<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    shared: &Arc<Shared>,
    gen_id: u64,
) -> Result<(), String> {
    let mut buf = BytesMut::with_capacity(64 * 1024);

    // 0. Authenticate if masterauth is configured.
    if let Some(pass) = shared.repl.masterauth().filter(|p| !p.is_empty()) {
        let auth_cmd = match shared.repl.masteruser().filter(|u| !u.is_empty()) {
            Some(user) => encode_resp_cmd(&[b"AUTH", user.as_bytes(), pass.as_bytes()]),
            None => encode_resp_cmd(&[b"AUTH", pass.as_bytes()]),
        };
        stream
            .write_all(&auth_cmd)
            .await
            .map_err(|e| e.to_string())?;
        stream.flush().await.map_err(|e| e.to_string())?;
        let line = read_line_crlf(&mut stream, &mut buf).await?;
        if !line.starts_with(b"+OK") {
            return Err(format!("AUTH failed: {}", String::from_utf8_lossy(&line)));
        }
    }

    // 1. Announce listening port.
    let my_port = shared.repl.listening_port.load(Relaxed);
    let port_str = my_port.to_string();
    let replconf = encode_resp_cmd(&[b"REPLCONF", b"listening-port", port_str.as_bytes()]);
    stream
        .write_all(&replconf)
        .await
        .map_err(|e| e.to_string())?;
    stream.flush().await.map_err(|e| e.to_string())?;
    let line = read_line_crlf(&mut stream, &mut buf).await?;
    if !line.starts_with(b"+OK") {
        return Err(format!(
            "unexpected REPLCONF reply: {}",
            String::from_utf8_lossy(&line)
        ));
    }

    // 2. Request REPLSYNC with last known master_repl_id & offset if reconnecting to same master.
    let (req_id, req_off) = {
        let up = shared.repl.upstream.lock();
        if up.generation != gen_id {
            return Ok(());
        }
        match &up.master_repl_id {
            Some(id) => (id.clone(), up.applied_offset.to_string()),
            None => ("?".to_string(), "-1".to_string()),
        }
    };
    let replsync = encode_resp_cmd(&[b"REPLSYNC", req_id.as_bytes(), req_off.as_bytes()]);
    stream
        .write_all(&replsync)
        .await
        .map_err(|e| e.to_string())?;
    stream.flush().await.map_err(|e| e.to_string())?;

    // 3. Read +FULLRESYNC or +CONTINUE.
    let status_line = read_line_crlf(&mut stream, &mut buf).await?;
    let status = std::str::from_utf8(&status_line)
        .map_err(|_| "invalid utf8 in REPLSYNC response".to_string())?;
    if let Some(rest) = status.strip_prefix("+FULLRESYNC ") {
        let mut parts = rest.split_whitespace();
        let master_id = parts
            .next()
            .ok_or("FULLRESYNC missing repl_id")?
            .to_string();
        let snap_offset: u64 = parts
            .next()
            .ok_or("FULLRESYNC missing offset")?
            .parse()
            .map_err(|_| "FULLRESYNC invalid offset".to_string())?;

        {
            let mut up = shared.repl.upstream.lock();
            if up.generation != gen_id {
                return Ok(());
            }
            up.sync_in_progress = true;
            up.last_io_at = Some(Instant::now());
        }

        let bulk_hdr = read_line_crlf(&mut stream, &mut buf).await?;
        let len_str = bulk_hdr
            .strip_prefix(b"$")
            .and_then(|b| std::str::from_utf8(b).ok())
            .ok_or_else(|| {
                format!(
                    "expected bulk snapshot header, got {}",
                    String::from_utf8_lossy(&bulk_hdr)
                )
            })?;
        let snap_len: usize = len_str
            .parse()
            .map_err(|_| "invalid snapshot bulk length".to_string())?;
        let max_snap = shared.repl.max_snapshot_bytes();
        if max_snap > 0 && (snap_len as u64) > max_snap {
            return Err(format!(
                "snapshot size {snap_len} exceeds repl-max-snapshot-bytes {max_snap}"
            ));
        }

        let snap_bytes = read_exact_from_buf(&mut stream, &mut buf, snap_len).await?;
        let crlf = read_exact_from_buf(&mut stream, &mut buf, 2).await?;
        if &crlf[..] != b"\r\n" {
            return Err("missing CRLF after snapshot payload".into());
        }

        let shared_bg = Arc::clone(shared);
        tokio::task::spawn_blocking(move || {
            snapshot::validate_snapshot_full(&snap_bytes)?;
            shared_bg.db.flush();
            snapshot::load_snapshot_bytes(&shared_bg.db, &snap_bytes)
        })
        .await
        .map_err(|e| e.to_string())??;

        {
            let mut up = shared.repl.upstream.lock();
            if up.generation != gen_id {
                return Ok(());
            }
            up.master_repl_id = Some(master_id);
            up.applied_offset = snap_offset;
            up.link_up = true;
            up.sync_in_progress = false;
            up.last_io_at = Some(Instant::now());
        }
        shared.repl.master_offset.store(snap_offset, Release);
        send_ack(&mut stream, snap_offset).await?;
    } else if let Some(rest) = status.strip_prefix("+CONTINUE ") {
        let mut parts = rest.split_whitespace();
        let master_id = parts.next().ok_or("CONTINUE missing repl_id")?.to_string();
        let start_offset: u64 = parts
            .next()
            .ok_or("CONTINUE missing offset")?
            .parse()
            .map_err(|_| "CONTINUE invalid offset".to_string())?;
        {
            let mut up = shared.repl.upstream.lock();
            if up.generation != gen_id {
                return Ok(());
            }
            up.master_repl_id = Some(master_id);
            up.applied_offset = start_offset;
            up.link_up = true;
            up.sync_in_progress = false;
            up.last_io_at = Some(Instant::now());
        }
        shared.repl.master_offset.store(start_offset, Release);
        send_ack(&mut stream, start_offset).await?;
    } else {
        return Err(format!("REPLSYNC failed: {status}"));
    }

    // 4. Stream and apply WAL frames continuously.
    let mut ack_tick = tokio::time::interval(ACK_INTERVAL);
    ack_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let max_wal_body = usize::try_from(shared.config.proto_max_bulk_len.saturating_add(1024))
        .unwrap_or(usize::MAX);

    loop {
        // Apply all complete frames currently in `buf`.
        let mut applied_bytes = 0u64;
        let mut need_ack = false;
        let mut batch = Vec::new();
        while buf.len() >= 4 {
            let body_len = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            if body_len == 0 {
                buf.advance(4);
                need_ack = true;
                continue;
            }
            if body_len < 13 || body_len > max_wal_body {
                return Err(format!("corrupt replication frame len {body_len}"));
            }
            let total = 4 + body_len;
            if buf.len() < total {
                break;
            }
            let op = wal::decode_frame(&buf[..total])?;
            buf.advance(total);
            applied_bytes += total as u64;
            batch.push(op);
            if batch.len() >= FRAME_BATCH_LIMIT {
                for op in batch.drain(..) {
                    wal::apply_op(&shared.db, op);
                }
            }
        }
        if !batch.is_empty() {
            for op in batch {
                wal::apply_op(&shared.db, op);
            }
        }
        if applied_bytes > 0 || need_ack {
            let new_off = {
                let mut up = shared.repl.upstream.lock();
                if up.generation != gen_id {
                    return Ok(());
                }
                up.applied_offset += applied_bytes;
                up.last_io_at = Some(Instant::now());
                up.applied_offset
            };
            shared.repl.master_offset.store(new_off, Release);
            send_ack(&mut stream, new_off).await?;
        }

        tokio::select! {
            read_res = stream.read_buf(&mut buf) => {
                match read_res {
                    Ok(0) => return Err("master closed replication connection".into()),
                    Ok(_) => {
                        let mut up = shared.repl.upstream.lock();
                        if up.generation != gen_id {
                            return Ok(());
                        }
                        up.last_io_at = Some(Instant::now());
                    }
                    Err(e) => return Err(format!("replication read error: {e}")),
                }
            }
            _ = ack_tick.tick() => {
                let off = {
                    let up = shared.repl.upstream.lock();
                    if up.generation != gen_id {
                        return Ok(());
                    }
                    up.applied_offset
                };
                send_ack(&mut stream, off).await?;
            }
        }
    }
}

async fn send_ack<S: AsyncWrite + Unpin>(stream: &mut S, offset: u64) -> Result<(), String> {
    let off_str = offset.to_string();
    let cmd = encode_resp_cmd(&[b"REPLCONF", b"ACK", off_str.as_bytes()]);
    stream.write_all(&cmd).await.map_err(|e| e.to_string())?;
    stream.flush().await.map_err(|e| e.to_string())
}

fn encode_resp_cmd(args: &[&[u8]]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", args.len()).into_bytes();
    for a in args {
        out.extend_from_slice(format!("${}\r\n", a.len()).as_bytes());
        out.extend_from_slice(a);
        out.extend_from_slice(b"\r\n");
    }
    out
}

async fn read_line_crlf<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut BytesMut,
) -> Result<Vec<u8>, String> {
    loop {
        if let Some(pos) = buf.windows(2).position(|w| w == b"\r\n") {
            let line = buf[..pos].to_vec();
            buf.advance(pos + 2);
            return Ok(line);
        }
        if buf.len() > 64 * 1024 {
            return Err("replication handshake line too long".into());
        }
        let n = tokio::time::timeout(REPL_READ_TIMEOUT, stream.read_buf(buf))
            .await
            .map_err(|_| "timeout reading replication handshake line".to_string())?
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("eof reading replication handshake line".into());
        }
    }
}

async fn read_exact_from_buf<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut BytesMut,
    len: usize,
) -> Result<Bytes, String> {
    while buf.len() < len {
        let need = (len - buf.len()).min(256 * 1024);
        buf.reserve(need);
        let n = tokio::time::timeout(REPL_READ_TIMEOUT, stream.read_buf(buf))
            .await
            .map_err(|_| "timeout reading replication snapshot payload".to_string())?
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("eof reading replication snapshot payload".into());
        }
    }
    Ok(buf.split_to(len).freeze())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn test_shared(extra_args: &[&str]) -> Arc<Shared> {
        let mut argv = vec!["crabcache", "--port", "0", "--threads", "2"];
        argv.extend_from_slice(extra_args);
        let cfg = crate::config::Config::parse_from(argv);
        Arc::new(Shared::try_new(cfg).unwrap())
    }

    #[tokio::test]
    async fn replica_rejects_oversized_snapshot_and_oversized_wal_and_preserves_db_on_corrupt_snap()
    {
        let shared = test_shared(&[
            "--repl-max-snapshot-bytes",
            "64",
            "--proto-max-bulk-len",
            "1024",
        ]);
        // Seed existing data on replica DB that must survive a corrupt snapshot.
        let hash = shared.db.hash(b"keep:key");
        let clock = shared.db.clock();
        {
            let mut g = shared.db.lock(shared.db.shard_index(hash));
            let meta = g.policy().initial_meta(clock);
            g.insert(
                hash,
                crate::store::Entry::new(b"keep:key", b"keep:val", 0, meta),
                clock.secs,
            );
        }

        // 1. Oversized snap_len (> 64 bytes) rejected before reading payload.
        let (mut cli, mut srv) = tokio::io::duplex(4096);
        let srv_task = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            let _ = srv.read(&mut buf).await; // REPLCONF
            srv.write_all(b"+OK\r\n").await.unwrap();
            let _ = srv.read(&mut buf).await; // REPLSYNC
            srv.write_all(b"+FULLRESYNC 0123456789abcdef0123456789abcdef01234567 0\r\n$100\r\n")
                .await
                .unwrap();
            let _ = srv.read(&mut buf).await;
        });
        let err = replicate_over_stream(&mut cli, &shared, 0)
            .await
            .unwrap_err();
        drop(cli);
        assert!(err.contains("repl-max-snapshot-bytes"), "err={err}");
        srv_task.await.unwrap();

        // 2. Corrupt snapshot bytes fail envelope check before db.flush(), preserving keep:key.
        let (mut cli, mut srv) = tokio::io::duplex(4096);
        let srv_task = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            let _ = srv.read(&mut buf).await;
            srv.write_all(b"+OK\r\n").await.unwrap();
            let _ = srv.read(&mut buf).await;
            srv.write_all(
                b"+FULLRESYNC 0123456789abcdef0123456789abcdef01234567 0\r\n$10\r\nNOTCRABSNP\r\n",
            )
            .await
            .unwrap();
            let _ = srv.read(&mut buf).await;
        });
        let err = replicate_over_stream(&mut cli, &shared, 0)
            .await
            .unwrap_err();
        drop(cli);
        assert!(err.contains("snapshot"), "err={err}");
        srv_task.await.unwrap();
        {
            let mut g = shared.db.lock(shared.db.shard_index(hash));
            let idx = g
                .lookup(hash, b"keep:key", 0)
                .expect("existing key preserved");
            assert_eq!(g.entry(idx).stored(), b"keep:val");
        }

        // 2b. CRC-valid but structurally malformed snapshot fails full validation before db.flush(), preserving keep:key.
        let shared_crc = test_shared(&["--repl-max-snapshot-bytes", "4096"]);
        let hash2 = shared_crc.db.hash(b"keep:key");
        {
            let mut g = shared_crc.db.lock(shared_crc.db.shard_index(hash2));
            let meta = g.policy().initial_meta(clock);
            g.insert(
                hash2,
                crate::store::Entry::new(b"keep:key", b"keep:val", 0, meta),
                clock.secs,
            );
        }
        let mut bad_body = Vec::new();
        bad_body.extend_from_slice(b"CRABSNAP");
        bad_body.extend_from_slice(&3u16.to_le_bytes()); // VERSION
        bad_body.extend_from_slice(&0u16.to_le_bytes()); // flags
        bad_body.extend_from_slice(&0u64.to_le_bytes()); // unix_ms
        bad_body.extend_from_slice(&1u64.to_le_bytes()); // epoch
        bad_body.extend_from_slice(&0u32.to_le_bytes()); // 0 dicts
        bad_body.extend_from_slice(&0u32.to_le_bytes()); // 0 prefixes
        bad_body.push(99); // unknown entry tag -> valid envelope/CRC, invalid structure
        bad_body.extend_from_slice(&0u64.to_le_bytes()); // footer
        let mut crc = crate::persistence::crc::Crc32c::new();
        crc.update(&bad_body);
        bad_body.extend_from_slice(&crc.finish().to_le_bytes());

        let (mut cli, mut srv) = tokio::io::duplex(4096);
        let bad_snap_len = bad_body.len();
        let srv_task = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            let _ = srv.read(&mut buf).await;
            srv.write_all(b"+OK\r\n").await.unwrap();
            let _ = srv.read(&mut buf).await;
            let hdr = format!(
                "+FULLRESYNC 0123456789abcdef0123456789abcdef01234567 0\r\n${bad_snap_len}\r\n"
            );
            srv.write_all(hdr.as_bytes()).await.unwrap();
            srv.write_all(&bad_body).await.unwrap();
            srv.write_all(b"\r\n").await.unwrap();
            let _ = srv.read(&mut buf).await;
        });
        let err = replicate_over_stream(&mut cli, &shared_crc, 0)
            .await
            .unwrap_err();
        drop(cli);
        assert!(err.contains("unknown entry tag"), "err={err}");
        srv_task.await.unwrap();
        {
            let mut g = shared_crc.db.lock(shared_crc.db.shard_index(hash2));
            let idx = g
                .lookup(hash2, b"keep:key", 0)
                .expect("existing key preserved on CRC-valid malformed snapshot");
            assert_eq!(g.entry(idx).stored(), b"keep:val");
        }

        // 3. Oversized WAL body_len (> proto_max_bulk_len + 1024) rejected after +CONTINUE.
        let (mut cli, mut srv) = tokio::io::duplex(4096);
        let srv_task = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            let _ = srv.read(&mut buf).await;
            srv.write_all(b"+OK\r\n").await.unwrap();
            let _ = srv.read(&mut buf).await;
            srv.write_all(b"+CONTINUE 0123456789abcdef0123456789abcdef01234567 0\r\n")
                .await
                .unwrap();
            let _ = srv.read(&mut buf).await; // REPLCONF ACK
            let bad_len = (1024u32 + 1025).to_le_bytes();
            srv.write_all(&bad_len).await.unwrap();
            let _ = srv.read(&mut buf).await;
        });
        let err = replicate_over_stream(&mut cli, &shared, 0)
            .await
            .unwrap_err();
        drop(cli);
        assert!(err.contains("corrupt replication frame len"), "err={err}");
        srv_task.await.unwrap();
    }

    #[tokio::test]
    async fn slow_replica_disconnects_on_bounded_queue_overflow_and_write_timeout() {
        let shared = test_shared(&[]);

        // 1. Bounded queue overflow evicts slow subscriber without blocking Backlog::push_frame.
        let sub = shared.repl.register_replica_at_head("127.0.0.1", 6380);
        assert_eq!(shared.repl.backlog.lock().subscribers.len(), 1);
        for _ in 0..=REPL_QUEUE_CAPACITY {
            shared.repl.backlog.lock().push_frame(b"abcd");
        }
        assert_eq!(
            shared.repl.backlog.lock().subscribers.len(),
            0,
            "slow replica must be evicted once bounded queue fills"
        );
        drop(sub);

        // 2. Stalled replica socket times out on write_all within write_timeout.
        let mut sub = shared.repl.register_replica_at_head("127.0.0.1", 6381);
        let (mut srv_side, _cli_side) = tokio::io::duplex(64);
        let big_frame = vec![b'x'; 256];
        for _ in 0..4 {
            shared.repl.backlog.lock().push_frame(&big_frame);
        }
        let mut read_buf = BytesMut::new();
        let res = stream_to_replica_with_timeout(
            &mut srv_side,
            &shared,
            &mut sub,
            &mut read_buf,
            Duration::from_millis(50),
        )
        .await;
        assert_eq!(res.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }
}
