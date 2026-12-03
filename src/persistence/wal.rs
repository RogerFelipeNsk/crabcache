//! Segmented append-only log of logical mutations.
//!
//! A frame is `len:u32 | epoch:u64 | op | payload | crc32c`. `len` counts every byte after itself.
//! A short read at the end of the last segment is a torn tail (crash): it is discarded with a
//! warning. A checksum mismatch with more bytes after the frame is corruption and fails the boot.

use super::crc::crc32c;
use crate::config::AppendFsync;
use crate::store::{Db, Entry};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};
use tracing::warn;

const OP_SET: u8 = 1;
const OP_DEL: u8 = 2;
const OP_EXPIRE: u8 = 3;
const OP_RENAME: u8 = 4;
const OP_FLUSH: u8 = 5;
const OP_HSET: u8 = 6;
const OP_HDEL: u8 = 7;
const OP_ZADD: u8 = 8;
const OP_ZREM: u8 = 9;
const OP_PREFIX_DEL: u8 = 10;
const OP_SW_SET: u8 = 11;
const OP_LPUSH: u8 = 12;
const OP_LPOP: u8 = 13;
const OP_LSET: u8 = 14;
const OP_LREM: u8 = 15;
const OP_LTRIM: u8 = 16;
const OP_SADD: u8 = 17;
const OP_SREM: u8 = 18;
const OP_XADD: u8 = 19;
const OP_XDEL: u8 = 20;
const OP_XTRIM: u8 = 21;
const OP_XGROUP_CREATE: u8 = 22;
const OP_XGROUP_SETID: u8 = 23;
const OP_XGROUP_DESTROY: u8 = 24;
const OP_XGROUP_CREATECONSUMER: u8 = 25;
const OP_XGROUP_DELCONSUMER: u8 = 26;
const OP_XREADGROUP: u8 = 27;
const OP_XACK: u8 = 28;
const OP_XCLAIM: u8 = 29;

#[derive(Clone, Debug)]
pub enum WalOp {
    Set {
        key: Vec<u8>,
        value: Vec<u8>,
        expire_at: u64,
    },
    Del {
        key: Vec<u8>,
    },
    Expire {
        key: Vec<u8>,
        expire_at: u64,
    },
    Rename {
        from: Vec<u8>,
        to: Vec<u8>,
    },
    Flush,
    /// Absolute field values. `expire_at` is the field deadline, `0` when it has none.
    HashSet {
        key: Vec<u8>,
        fields: Vec<(Vec<u8>, Vec<u8>, u64)>,
    },
    HashDel {
        key: Vec<u8>,
        fields: Vec<Vec<u8>>,
    },
    /// Absolute member scores (`f64::to_bits`).
    ZAdd {
        key: Vec<u8>,
        members: Vec<(Vec<u8>, u64)>,
    },
    ZRem {
        key: Vec<u8>,
        members: Vec<Vec<u8>>,
    },
    PrefixDel {
        prefix: Vec<u8>,
    },
    SwSet {
        key: Vec<u8>,
        value: Vec<u8>,
        soft_expire_at: u64,
        hard_expire_at: u64,
        lease_ms: u64,
    },
    ListPush {
        key: Vec<u8>,
        left: bool,
        elements: Vec<Vec<u8>>,
    },
    ListPop {
        key: Vec<u8>,
        left: bool,
        count: usize,
    },
    ListSet {
        key: Vec<u8>,
        index: i64,
        element: Vec<u8>,
    },
    ListRem {
        key: Vec<u8>,
        count: i64,
        element: Vec<u8>,
    },
    ListTrim {
        key: Vec<u8>,
        start: i64,
        stop: i64,
    },
    SetAdd {
        key: Vec<u8>,
        members: Vec<Vec<u8>>,
    },
    SetRem {
        key: Vec<u8>,
        members: Vec<Vec<u8>>,
    },
    StreamAdd {
        key: Vec<u8>,
        id: (u64, u64),
        fields: Vec<(Vec<u8>, Vec<u8>)>,
        maxlen: Option<usize>,
    },
    StreamDel {
        key: Vec<u8>,
        ids: Vec<(u64, u64)>,
    },
    StreamTrim {
        key: Vec<u8>,
        maxlen: usize,
    },
    StreamGroupCreate {
        key: Vec<u8>,
        group: Vec<u8>,
        last_delivered_id: (u64, u64),
        mkstream: bool,
    },
    StreamGroupSetId {
        key: Vec<u8>,
        group: Vec<u8>,
        last_delivered_id: (u64, u64),
    },
    StreamGroupDestroy {
        key: Vec<u8>,
        group: Vec<u8>,
    },
    StreamGroupCreateConsumer {
        key: Vec<u8>,
        group: Vec<u8>,
        consumer: Vec<u8>,
        now_ms: u64,
    },
    StreamGroupDelConsumer {
        key: Vec<u8>,
        group: Vec<u8>,
        consumer: Vec<u8>,
    },
    StreamGroupRead {
        key: Vec<u8>,
        group: Vec<u8>,
        consumer: Vec<u8>,
        ids: Vec<(u64, u64)>,
        last_delivered_id: (u64, u64),
        noack: bool,
        now_ms: u64,
    },
    StreamAck {
        key: Vec<u8>,
        group: Vec<u8>,
        ids: Vec<(u64, u64)>,
    },
    StreamClaim {
        key: Vec<u8>,
        group: Vec<u8>,
        consumer: Vec<u8>,
        updates: Vec<((u64, u64), u64, u64)>,
        deletes: Vec<(u64, u64)>,
        now_ms: u64,
    },
}

enum Req {
    Frame {
        bytes: Vec<u8>,
        ack: Option<mpsc::Sender<()>>,
    },
    Compact {
        min_epoch: u64,
        ack: mpsc::Sender<Result<(), String>>,
    },
    Shutdown,
}

pub struct Wal {
    tx: SyncSender<Req>,
    thread: Option<std::thread::JoinHandle<()>>,
    mode: Arc<AtomicU8>,
    /// Bytes accepted by the writer and not yet `fsync`ed.
    pending: Arc<AtomicU64>,
    size: Arc<AtomicU64>,
}

impl Wal {
    pub fn open(path: PathBuf, mode: AppendFsync) -> std::io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = file.metadata()?.len();
        let pending = Arc::new(AtomicU64::new(0));
        let size_atom = Arc::new(AtomicU64::new(size));
        let mode = Arc::new(AtomicU8::new(mode as u8));
        let (tx, rx) = mpsc::sync_channel(4096);
        let pending_bg = Arc::clone(&pending);
        let size_bg = Arc::clone(&size_atom);
        let mode_bg = Arc::clone(&mode);
        let path_bg = path.clone();
        let thread = std::thread::Builder::new()
            .name("crabcache-wal".into())
            .spawn(move || writer(rx, file, path_bg, mode_bg, pending_bg, size_bg))
            .map_err(std::io::Error::other)?;
        Ok(Self {
            tx,
            thread: Some(thread),
            mode,
            pending,
            size: size_atom,
        })
    }

    pub fn set_mode(&self, mode: AppendFsync) {
        self.mode.store(mode as u8, Relaxed);
    }

    pub fn pending_bytes(&self) -> u64 {
        self.pending.load(Relaxed)
    }

    pub fn current_size(&self) -> u64 {
        self.size.load(Relaxed)
    }

    /// Enqueues an already-encoded frame. `always` waits until this batch has been `fsync`ed.
    pub fn log_frame(&self, frame: Vec<u8>) {
        let mode = AppendFsync::from_u8(self.mode.load(Relaxed));
        let (ack_tx, ack_rx) = if mode == AppendFsync::Always {
            let (tx, rx) = mpsc::channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        if self
            .tx
            .send(Req::Frame {
                bytes: frame,
                ack: ack_tx,
            })
            .is_err()
        {
            warn!("wal writer is gone; mutation was not logged");
            return;
        }
        if let Some(rx) = ack_rx {
            let _ = rx.recv();
        }
    }

    /// Rewrites the log keeping frames with `epoch >= min_epoch`.
    pub fn compact(&self, min_epoch: u64) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(Req::Compact { min_epoch, ack: tx })
            .map_err(|_| "wal writer is gone".to_string())?;
        rx.recv()
            .map_err(|_| "wal writer dropped compact".to_string())?
    }
}

impl Drop for Wal {
    fn drop(&mut self) {
        let _ = self.tx.send(Req::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn writer(
    rx: Receiver<Req>,
    mut file: File,
    path: PathBuf,
    mode: Arc<AtomicU8>,
    pending: Arc<AtomicU64>,
    size: Arc<AtomicU64>,
) {
    let mut last_sync = Instant::now();
    let mut unsynced: u64 = 0;
    loop {
        let mode_now = AppendFsync::from_u8(mode.load(Relaxed));
        let first = match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(req) => req,
            Err(RecvTimeoutError::Timeout) => {
                if mode_now == AppendFsync::EverySec
                    && unsynced > 0
                    && last_sync.elapsed() >= Duration::from_secs(1)
                {
                    let _ = file.sync_all();
                    unsynced = 0;
                    pending.store(0, Relaxed);
                    last_sync = Instant::now();
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let mut batch = vec![first];
        while batch.len() < 128 {
            match rx.try_recv() {
                Ok(req) => batch.push(req),
                Err(_) => break,
            }
        }
        let mut compact = None;
        let mut shutdown = false;
        let sync_each = AppendFsync::from_u8(mode.load(Relaxed)) == AppendFsync::Always;
        for req in batch {
            match req {
                Req::Frame { bytes, ack } => {
                    if file.write_all(&bytes).is_ok() {
                        unsynced += bytes.len() as u64;
                        size.fetch_add(bytes.len() as u64, Relaxed);
                        pending.store(unsynced, Relaxed);
                    }
                    if sync_each {
                        let _ = file.sync_all();
                        unsynced = 0;
                        pending.store(0, Relaxed);
                        last_sync = Instant::now();
                    }
                    if let Some(ack) = ack {
                        let _ = ack.send(());
                    }
                }
                Req::Compact { min_epoch, ack } => compact = Some((min_epoch, ack)),
                Req::Shutdown => shutdown = true,
            }
        }
        if let Some((min_epoch, ack)) = compact {
            let result = compact_file(&mut file, &path, min_epoch, &size);
            let _ = ack.send(result);
        }
        let mode_now = AppendFsync::from_u8(mode.load(Relaxed));
        if mode_now == AppendFsync::EverySec
            && unsynced > 0
            && last_sync.elapsed() >= Duration::from_secs(1)
        {
            let _ = file.sync_all();
            unsynced = 0;
            pending.store(0, Relaxed);
            last_sync = Instant::now();
        }
        if shutdown {
            let _ = file.sync_all();
            break;
        }
    }
}

fn compact_file(
    file: &mut File,
    path: &Path,
    min_epoch: u64,
    size: &AtomicU64,
) -> Result<(), String> {
    let _ = file.sync_all();
    let mut input = File::open(path).map_err(|e| e.to_string())?;
    let mut kept = Vec::new();
    match read_frames(&mut input, |epoch, raw| {
        if epoch >= min_epoch {
            kept.extend_from_slice(raw);
        }
        Ok(())
    }) {
        Ok(()) | Err(ReadStop::TornTail) => {}
        Err(ReadStop::Corrupt(msg)) => return Err(msg),
    }
    let tmp = path.with_extension(format!("wal.tmp.{}", std::process::id()));
    {
        let mut out = File::create(&tmp).map_err(|e| e.to_string())?;
        out.write_all(&kept).map_err(|e| e.to_string())?;
        out.sync_all().map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        File::open(dir)
            .and_then(|dir_file| dir_file.sync_all())
            .map_err(|e| e.to_string())?;
    }
    *file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    size.store(kept.len() as u64, Relaxed);
    Ok(())
}

enum ReadStop {
    TornTail,
    Corrupt(String),
}

/// Reads every complete frame. `on_frame` receives the epoch and the full on-disk frame.
fn read_frames(
    file: &mut File,
    mut on_frame: impl FnMut(u64, &[u8]) -> Result<(), String>,
) -> Result<(), ReadStop> {
    let mut file_buf = Vec::new();
    file.read_to_end(&mut file_buf)
        .map_err(|e| ReadStop::Corrupt(e.to_string()))?;
    let mut pos = 0;
    while pos < file_buf.len() {
        if file_buf.len() - pos < 4 {
            warn!(remaining = file_buf.len() - pos, "wal torn tail discarded");
            return Err(ReadStop::TornTail);
        }
        let len = u32::from_le_bytes(file_buf[pos..pos + 4].try_into().unwrap()) as usize;
        // 8 bytes of epoch, 1 of op, 4 of checksum. A smaller length is corrupt, not a torn tail.
        if len < 13 {
            return Err(ReadStop::Corrupt("wal frame length is too small".into()));
        }
        let total = 4 + len;
        if file_buf.len() - pos < total {
            warn!(
                need = total,
                have = file_buf.len() - pos,
                "wal torn tail discarded"
            );
            return Err(ReadStop::TornTail);
        }
        let frame = &file_buf[pos..pos + total];
        let body = &frame[4..total - 4];
        let crc = u32::from_le_bytes(frame[total - 4..total].try_into().unwrap());
        if crc32c(body) != crc {
            return Err(ReadStop::Corrupt(
                "wal checksum mismatch; refusing to replay a corrupt log".into(),
            ));
        }
        if body.len() < 9 {
            return Err(ReadStop::Corrupt("wal frame is too short".into()));
        }
        let epoch = u64::from_le_bytes(body[..8].try_into().unwrap());
        on_frame(epoch, frame).map_err(ReadStop::Corrupt)?;
        pos += total;
    }
    Ok(())
}

pub fn replay(path: &Path, db: &Db, min_epoch: u64) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let read = read_frames(&mut file, |epoch, raw| {
        if epoch < min_epoch {
            return Ok(());
        }
        let body = &raw[4..raw.len() - 4];
        match decode_op(&body[8..]) {
            Ok(op) => {
                apply_op(db, op);
                Ok(())
            }
            Err(msg) => Err(msg),
        }
    });
    match read {
        Ok(()) | Err(ReadStop::TornTail) => Ok(()),
        Err(ReadStop::Corrupt(msg)) => Err(msg),
    }
}

pub fn apply_op(db: &Db, op: WalOp) {
    let clock = db.clock();
    match op {
        WalOp::Set {
            key,
            value,
            expire_at,
        } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            match g.lookup(hash, &key, 0) {
                Some(i) => {
                    g.set_value(i, &value, clock.secs);
                    g.set_expire(i, hash, expire_at);
                }
                None => {
                    g.discard_object(hash, &key);
                    let meta = g.policy().initial_meta(clock);
                    g.insert(
                        hash,
                        crate::store::Entry::new(&key, &value, expire_at, meta),
                        clock.secs,
                    );
                }
            }
        }
        WalOp::Del { key } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            if let Some(i) = g.lookup(hash, &key, 0) {
                g.remove_at(i, hash);
            } else {
                g.discard_object(hash, &key);
            }
        }
        WalOp::Expire { key, expire_at } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            if let Some(i) = g.lookup(hash, &key, 0) {
                if expire_at != 0 && expire_at <= clock.ms {
                    g.remove_at(i, hash);
                } else {
                    g.set_expire(i, hash, expire_at);
                }
            } else if let Some(i) = g.lookup_object(hash, &key, 0) {
                if expire_at != 0 && expire_at <= clock.ms {
                    g.discard_object(hash, &key);
                } else {
                    g.set_object_expire(i, hash, expire_at);
                }
            }
        }
        WalOp::HashSet { key, fields } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, true);
            let _ = g.with_hash(hash, &key, access, |obj| {
                for (name, value, expire_at) in &fields {
                    obj.restore_field(name, value, *expire_at);
                }
            });
        }
        WalOp::HashDel { key, fields } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_hash(hash, &key, access, |obj| {
                for field in &fields {
                    obj.hdel(field, 0);
                }
            });
        }
        WalOp::ZAdd { key, members } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, true);
            let _ = g.with_zset(hash, &key, access, |obj| {
                for (member, bits) in &members {
                    obj.restore_member(member, *bits);
                }
            });
        }
        WalOp::ZRem { key, members } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_zset(hash, &key, access, |obj| {
                for member in &members {
                    obj.zrem(member);
                }
            });
        }
        WalOp::Rename { from, to } => {
            let hs = db.hash(&from);
            let hd = db.hash(&to);
            let ss = db.shard_index(hs);
            let sd = db.shard_index(hd);
            if ss == sd {
                let mut g = db.lock(ss);
                let _ = rename_in(&mut g, &from, hs, &to, hd, clock);
            } else {
                let mut guards = db.lock_many(&[ss.min(sd), ss.max(sd)]);
                let (a, b) = guards.split_at_mut(1);
                let (gs, gd) = if ss < sd {
                    (&mut a[0], &mut b[0])
                } else {
                    (&mut b[0], &mut a[0])
                };
                let _ = move_key(gs, gd, &from, hs, &to, hd, clock);
            }
        }
        WalOp::Flush => db.flush(),
        WalOp::PrefixDel { prefix } => {
            db.prefixes.bump_generation(&prefix);
        }
        WalOp::SwSet {
            key,
            value,
            soft_expire_at,
            hard_expire_at,
            lease_ms,
        } => {
            if hard_expire_at != 0 && hard_expire_at <= clock.ms {
                return;
            }
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            g.remove_spilled(&key);
            g.discard_object(hash, &key);
            let entry = Entry::new(&key, &value, hard_expire_at, g.policy().initial_meta(clock));
            match g.lookup(hash, &key, 0) {
                Some(i) => {
                    g.replace(i, hash, entry);
                }
                None => {
                    g.insert(hash, entry, clock.secs);
                }
            }
            g.set_swr(
                &key,
                crate::store::SwrMeta {
                    soft_expire_at,
                    lease_ms,
                    refresh_lease_until: 0,
                },
            );
        }
        WalOp::ListPush {
            key,
            left,
            elements,
        } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, true);
            let _ = g.with_list(hash, &key, access, |obj| {
                for elem in &elements {
                    if left {
                        obj.lpush(elem);
                    } else {
                        obj.rpush(elem);
                    }
                }
            });
        }
        WalOp::ListPop { key, left, count } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_list(hash, &key, access, |obj| {
                if left {
                    obj.lpop_many(count);
                } else {
                    obj.rpop_many(count);
                }
            });
        }
        WalOp::ListSet {
            key,
            index,
            element,
        } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_list(hash, &key, access, |obj| {
                obj.lset(index, &element);
            });
        }
        WalOp::ListRem {
            key,
            count,
            element,
        } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_list(hash, &key, access, |obj| {
                obj.lrem(count, &element);
            });
        }
        WalOp::ListTrim { key, start, stop } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_list(hash, &key, access, |obj| {
                obj.ltrim(start, stop);
            });
        }
        WalOp::SetAdd { key, members } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, true);
            let _ = g.with_set(hash, &key, access, |obj| {
                for m in &members {
                    obj.sadd(m);
                }
            });
        }
        WalOp::SetRem { key, members } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_set(hash, &key, access, |obj| {
                for m in &members {
                    obj.srem(m);
                }
            });
        }
        WalOp::StreamAdd {
            key,
            id,
            fields,
            maxlen,
        } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, true);
            let boxed = fields
                .into_iter()
                .map(|(f, v)| (f.into_boxed_slice(), v.into_boxed_slice()))
                .collect();
            let _ = g.with_stream(hash, &key, access, |obj| {
                obj.with_stream_mut(|s| s.xadd_exact(id, boxed, maxlen));
            });
        }
        WalOp::StreamDel { key, ids } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_stream(hash, &key, access, |obj| {
                obj.with_stream_mut(|s| s.xdel(&ids));
            });
        }
        WalOp::StreamTrim { key, maxlen } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_stream(hash, &key, access, |obj| {
                obj.with_stream_mut(|s| s.xtrim_maxlen(maxlen));
            });
        }
        WalOp::StreamGroupCreate {
            key,
            group,
            last_delivered_id,
            mkstream,
        } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, mkstream);
            let _ = g.with_stream(hash, &key, access, |obj| {
                obj.with_stream_mut(|s| {
                    let _ = s.xgroup_create(
                        &group,
                        crate::store::stream::GroupStartId::Id(last_delivered_id),
                    );
                });
            });
        }
        WalOp::StreamGroupSetId {
            key,
            group,
            last_delivered_id,
        } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_stream(hash, &key, access, |obj| {
                obj.with_stream_mut(|s| {
                    let _ = s.xgroup_setid(
                        &group,
                        crate::store::stream::GroupStartId::Id(last_delivered_id),
                    );
                });
            });
        }
        WalOp::StreamGroupDestroy { key, group } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_stream(hash, &key, access, |obj| {
                obj.with_stream_mut(|s| s.xgroup_destroy(&group));
            });
        }
        WalOp::StreamGroupCreateConsumer {
            key,
            group,
            consumer,
            now_ms,
        } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_stream(hash, &key, access, |obj| {
                obj.with_stream_mut(|s| {
                    let _ = s.xgroup_createconsumer(&group, &consumer, now_ms);
                });
            });
        }
        WalOp::StreamGroupDelConsumer {
            key,
            group,
            consumer,
        } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_stream(hash, &key, access, |obj| {
                obj.with_stream_mut(|s| {
                    let _ = s.xgroup_delconsumer(&group, &consumer);
                });
            });
        }
        WalOp::StreamGroupRead {
            key,
            group,
            consumer,
            ids,
            last_delivered_id,
            noack,
            now_ms,
        } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_stream(hash, &key, access, |obj| {
                obj.with_stream_mut(|s| {
                    s.replay_group_read(&group, &consumer, &ids, last_delivered_id, noack, now_ms);
                });
            });
        }
        WalOp::StreamAck { key, group, ids } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_stream(hash, &key, access, |obj| {
                obj.with_stream_mut(|s| s.xack(&group, &ids));
            });
        }
        WalOp::StreamClaim {
            key,
            group,
            consumer,
            updates,
            deletes,
            now_ms,
        } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            let access = replay_access(g.policy(), clock, false);
            let _ = g.with_stream(hash, &key, access, |obj| {
                obj.with_stream_mut(|s| {
                    s.replay_claim(&group, &consumer, &updates, &deletes, now_ms);
                });
            });
        }
    }
}

fn replay_access(
    policy: crate::store::Policy,
    clock: crate::store::Clock,
    create: bool,
) -> crate::store::ObjAccess {
    crate::store::ObjAccess {
        now_ms: 0,
        meta: policy.initial_meta(clock),
        policy,
        clock,
        create,
    }
}

fn move_key(
    gs: &mut crate::store::Shard,
    gd: &mut crate::store::Shard,
    from: &[u8],
    hs: u64,
    to: &[u8],
    hd: u64,
    clock: crate::store::Clock,
) -> bool {
    let Some(held) = gs.take_key(hs, from, 0) else {
        return false;
    };
    let _ = gd.take_key(hd, to, 0);
    gd.put_held(hd, held.with_key(to), clock.secs);
    true
}

fn rename_in(
    g: &mut crate::store::Shard,
    from: &[u8],
    hs: u64,
    to: &[u8],
    hd: u64,
    clock: crate::store::Clock,
) -> bool {
    if from == to {
        return g.value_kind(hs, from, 0).is_some();
    }
    let _ = g.take_key(hd, to, 0);
    let Some(held) = g.take_key(hs, from, 0) else {
        return false;
    };
    g.put_held(hd, held.with_key(to), clock.secs);
    true
}

pub fn encode_frame(epoch: u64, op: &WalOp) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&epoch.to_le_bytes());
    encode_op(&mut body, op);
    let crc = crc32c(&body);
    let mut out = Vec::with_capacity(4 + body.len() + 4);
    let len = (body.len() + 4) as u32;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

pub fn decode_frame(frame: &[u8]) -> Result<WalOp, String> {
    if frame.len() < 4 {
        return Err("wal frame too short".into());
    }
    let len = u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize;
    if len < 13 || frame.len() != 4 + len {
        return Err("wal frame length mismatch".into());
    }
    let body = &frame[4..frame.len() - 4];
    let crc = u32::from_le_bytes(frame[frame.len() - 4..].try_into().unwrap());
    if crc32c(body) != crc {
        return Err("wal frame checksum mismatch".into());
    }
    decode_op(&body[8..])
}

fn encode_op(out: &mut Vec<u8>, op: &WalOp) {
    match op {
        WalOp::Set {
            key,
            value,
            expire_at,
        } => {
            out.push(OP_SET);
            put_bytes(out, key);
            out.extend_from_slice(&expire_at.to_le_bytes());
            put_bytes(out, value);
        }
        WalOp::Del { key } => {
            out.push(OP_DEL);
            put_bytes(out, key);
        }
        WalOp::Expire { key, expire_at } => {
            out.push(OP_EXPIRE);
            put_bytes(out, key);
            out.extend_from_slice(&expire_at.to_le_bytes());
        }
        WalOp::Rename { from, to } => {
            out.push(OP_RENAME);
            put_bytes(out, from);
            put_bytes(out, to);
        }
        WalOp::Flush => out.push(OP_FLUSH),
        WalOp::HashSet { key, fields } => {
            out.push(OP_HSET);
            put_bytes(out, key);
            out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
            for (name, value, expire_at) in fields {
                put_bytes(out, name);
                put_bytes(out, value);
                out.extend_from_slice(&expire_at.to_le_bytes());
            }
        }
        WalOp::HashDel { key, fields } => {
            out.push(OP_HDEL);
            put_bytes(out, key);
            out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
            for field in fields {
                put_bytes(out, field);
            }
        }
        WalOp::ZAdd { key, members } => {
            out.push(OP_ZADD);
            put_bytes(out, key);
            out.extend_from_slice(&(members.len() as u32).to_le_bytes());
            for (member, bits) in members {
                put_bytes(out, member);
                out.extend_from_slice(&bits.to_le_bytes());
            }
        }
        WalOp::ZRem { key, members } => {
            out.push(OP_ZREM);
            put_bytes(out, key);
            out.extend_from_slice(&(members.len() as u32).to_le_bytes());
            for member in members {
                put_bytes(out, member);
            }
        }
        WalOp::PrefixDel { prefix } => {
            out.push(OP_PREFIX_DEL);
            put_bytes(out, prefix);
        }
        WalOp::SwSet {
            key,
            value,
            soft_expire_at,
            hard_expire_at,
            lease_ms,
        } => {
            out.push(OP_SW_SET);
            put_bytes(out, key);
            put_bytes(out, value);
            out.extend_from_slice(&soft_expire_at.to_le_bytes());
            out.extend_from_slice(&hard_expire_at.to_le_bytes());
            out.extend_from_slice(&lease_ms.to_le_bytes());
        }
        WalOp::ListPush {
            key,
            left,
            elements,
        } => {
            out.push(OP_LPUSH);
            put_bytes(out, key);
            out.push(u8::from(*left));
            out.extend_from_slice(&(elements.len() as u32).to_le_bytes());
            for elem in elements {
                put_bytes(out, elem);
            }
        }
        WalOp::ListPop { key, left, count } => {
            out.push(OP_LPOP);
            put_bytes(out, key);
            out.push(u8::from(*left));
            out.extend_from_slice(&(*count as u32).to_le_bytes());
        }
        WalOp::ListSet {
            key,
            index,
            element,
        } => {
            out.push(OP_LSET);
            put_bytes(out, key);
            out.extend_from_slice(&index.to_le_bytes());
            put_bytes(out, element);
        }
        WalOp::ListRem {
            key,
            count,
            element,
        } => {
            out.push(OP_LREM);
            put_bytes(out, key);
            out.extend_from_slice(&count.to_le_bytes());
            put_bytes(out, element);
        }
        WalOp::ListTrim { key, start, stop } => {
            out.push(OP_LTRIM);
            put_bytes(out, key);
            out.extend_from_slice(&start.to_le_bytes());
            out.extend_from_slice(&stop.to_le_bytes());
        }
        WalOp::SetAdd { key, members } => {
            out.push(OP_SADD);
            put_bytes(out, key);
            out.extend_from_slice(&(members.len() as u32).to_le_bytes());
            for member in members {
                put_bytes(out, member);
            }
        }
        WalOp::SetRem { key, members } => {
            out.push(OP_SREM);
            put_bytes(out, key);
            out.extend_from_slice(&(members.len() as u32).to_le_bytes());
            for member in members {
                put_bytes(out, member);
            }
        }
        WalOp::StreamAdd {
            key,
            id,
            fields,
            maxlen,
        } => {
            out.push(OP_XADD);
            put_bytes(out, key);
            out.extend_from_slice(&id.0.to_le_bytes());
            out.extend_from_slice(&id.1.to_le_bytes());
            match maxlen {
                Some(m) => {
                    out.push(1);
                    out.extend_from_slice(&(*m as u64).to_le_bytes());
                }
                None => out.push(0),
            }
            out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
            for (f, v) in fields {
                put_bytes(out, f);
                put_bytes(out, v);
            }
        }
        WalOp::StreamDel { key, ids } => {
            out.push(OP_XDEL);
            put_bytes(out, key);
            out.extend_from_slice(&(ids.len() as u32).to_le_bytes());
            for id in ids {
                out.extend_from_slice(&id.0.to_le_bytes());
                out.extend_from_slice(&id.1.to_le_bytes());
            }
        }
        WalOp::StreamTrim { key, maxlen } => {
            out.push(OP_XTRIM);
            put_bytes(out, key);
            out.extend_from_slice(&(*maxlen as u64).to_le_bytes());
        }
        WalOp::StreamGroupCreate {
            key,
            group,
            last_delivered_id,
            mkstream,
        } => {
            out.push(OP_XGROUP_CREATE);
            put_bytes(out, key);
            put_bytes(out, group);
            out.extend_from_slice(&last_delivered_id.0.to_le_bytes());
            out.extend_from_slice(&last_delivered_id.1.to_le_bytes());
            out.push(u8::from(*mkstream));
        }
        WalOp::StreamGroupSetId {
            key,
            group,
            last_delivered_id,
        } => {
            out.push(OP_XGROUP_SETID);
            put_bytes(out, key);
            put_bytes(out, group);
            out.extend_from_slice(&last_delivered_id.0.to_le_bytes());
            out.extend_from_slice(&last_delivered_id.1.to_le_bytes());
        }
        WalOp::StreamGroupDestroy { key, group } => {
            out.push(OP_XGROUP_DESTROY);
            put_bytes(out, key);
            put_bytes(out, group);
        }
        WalOp::StreamGroupCreateConsumer {
            key,
            group,
            consumer,
            now_ms,
        } => {
            out.push(OP_XGROUP_CREATECONSUMER);
            put_bytes(out, key);
            put_bytes(out, group);
            put_bytes(out, consumer);
            out.extend_from_slice(&now_ms.to_le_bytes());
        }
        WalOp::StreamGroupDelConsumer {
            key,
            group,
            consumer,
        } => {
            out.push(OP_XGROUP_DELCONSUMER);
            put_bytes(out, key);
            put_bytes(out, group);
            put_bytes(out, consumer);
        }
        WalOp::StreamGroupRead {
            key,
            group,
            consumer,
            ids,
            last_delivered_id,
            noack,
            now_ms,
        } => {
            out.push(OP_XREADGROUP);
            put_bytes(out, key);
            put_bytes(out, group);
            put_bytes(out, consumer);
            out.extend_from_slice(&last_delivered_id.0.to_le_bytes());
            out.extend_from_slice(&last_delivered_id.1.to_le_bytes());
            out.push(u8::from(*noack));
            out.extend_from_slice(&now_ms.to_le_bytes());
            out.extend_from_slice(&(ids.len() as u32).to_le_bytes());
            for id in ids {
                out.extend_from_slice(&id.0.to_le_bytes());
                out.extend_from_slice(&id.1.to_le_bytes());
            }
        }
        WalOp::StreamAck { key, group, ids } => {
            out.push(OP_XACK);
            put_bytes(out, key);
            put_bytes(out, group);
            out.extend_from_slice(&(ids.len() as u32).to_le_bytes());
            for id in ids {
                out.extend_from_slice(&id.0.to_le_bytes());
                out.extend_from_slice(&id.1.to_le_bytes());
            }
        }
        WalOp::StreamClaim {
            key,
            group,
            consumer,
            updates,
            deletes,
            now_ms,
        } => {
            out.push(OP_XCLAIM);
            put_bytes(out, key);
            put_bytes(out, group);
            put_bytes(out, consumer);
            out.extend_from_slice(&now_ms.to_le_bytes());
            out.extend_from_slice(&(updates.len() as u32).to_le_bytes());
            for (id, dtime, dcount) in updates {
                out.extend_from_slice(&id.0.to_le_bytes());
                out.extend_from_slice(&id.1.to_le_bytes());
                out.extend_from_slice(&dtime.to_le_bytes());
                out.extend_from_slice(&dcount.to_le_bytes());
            }
            out.extend_from_slice(&(deletes.len() as u32).to_le_bytes());
            for id in deletes {
                out.extend_from_slice(&id.0.to_le_bytes());
                out.extend_from_slice(&id.1.to_le_bytes());
            }
        }
    }
}

fn decode_op(mut body: &[u8]) -> Result<WalOp, String> {
    let op = *body.first().ok_or("wal frame missing op")?;
    body = &body[1..];
    match op {
        OP_SET => {
            let key = take_bytes(&mut body)?;
            let expire_at = take_u64(&mut body)?;
            let value = take_bytes(&mut body)?;
            Ok(WalOp::Set {
                key,
                value,
                expire_at,
            })
        }
        OP_DEL => Ok(WalOp::Del {
            key: take_bytes(&mut body)?,
        }),
        OP_EXPIRE => {
            let key = take_bytes(&mut body)?;
            let expire_at = take_u64(&mut body)?;
            Ok(WalOp::Expire { key, expire_at })
        }
        OP_RENAME => {
            let from = take_bytes(&mut body)?;
            let to = take_bytes(&mut body)?;
            Ok(WalOp::Rename { from, to })
        }
        OP_FLUSH => Ok(WalOp::Flush),
        OP_HSET => {
            let key = take_bytes(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut fields = Vec::with_capacity(n);
            for _ in 0..n {
                let name = take_bytes(&mut body)?;
                let value = take_bytes(&mut body)?;
                let expire_at = take_u64(&mut body)?;
                fields.push((name, value, expire_at));
            }
            Ok(WalOp::HashSet { key, fields })
        }
        OP_HDEL => {
            let key = take_bytes(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut fields = Vec::with_capacity(n);
            for _ in 0..n {
                fields.push(take_bytes(&mut body)?);
            }
            Ok(WalOp::HashDel { key, fields })
        }
        OP_ZADD => {
            let key = take_bytes(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut members = Vec::with_capacity(n);
            for _ in 0..n {
                let member = take_bytes(&mut body)?;
                let bits = take_u64(&mut body)?;
                members.push((member, bits));
            }
            Ok(WalOp::ZAdd { key, members })
        }
        OP_ZREM => {
            let key = take_bytes(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut members = Vec::with_capacity(n);
            for _ in 0..n {
                members.push(take_bytes(&mut body)?);
            }
            Ok(WalOp::ZRem { key, members })
        }
        OP_PREFIX_DEL => Ok(WalOp::PrefixDel {
            prefix: take_bytes(&mut body)?,
        }),
        OP_SW_SET => {
            let key = take_bytes(&mut body)?;
            let value = take_bytes(&mut body)?;
            let soft_expire_at = take_u64(&mut body)?;
            let hard_expire_at = take_u64(&mut body)?;
            let lease_ms = take_u64(&mut body)?;
            Ok(WalOp::SwSet {
                key,
                value,
                soft_expire_at,
                hard_expire_at,
                lease_ms,
            })
        }
        OP_LPUSH => {
            let key = take_bytes(&mut body)?;
            let left = take_u8(&mut body)? != 0;
            let n = take_u32(&mut body)? as usize;
            let mut elements = Vec::with_capacity(n);
            for _ in 0..n {
                elements.push(take_bytes(&mut body)?);
            }
            Ok(WalOp::ListPush {
                key,
                left,
                elements,
            })
        }
        OP_LPOP => {
            let key = take_bytes(&mut body)?;
            let left = take_u8(&mut body)? != 0;
            let count = take_u32(&mut body)? as usize;
            Ok(WalOp::ListPop { key, left, count })
        }
        OP_LSET => {
            let key = take_bytes(&mut body)?;
            let index = take_u64(&mut body)? as i64;
            let element = take_bytes(&mut body)?;
            Ok(WalOp::ListSet {
                key,
                index,
                element,
            })
        }
        OP_LREM => {
            let key = take_bytes(&mut body)?;
            let count = take_u64(&mut body)? as i64;
            let element = take_bytes(&mut body)?;
            Ok(WalOp::ListRem {
                key,
                count,
                element,
            })
        }
        OP_LTRIM => {
            let key = take_bytes(&mut body)?;
            let start = take_u64(&mut body)? as i64;
            let stop = take_u64(&mut body)? as i64;
            Ok(WalOp::ListTrim { key, start, stop })
        }
        OP_SADD => {
            let key = take_bytes(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut members = Vec::with_capacity(n);
            for _ in 0..n {
                members.push(take_bytes(&mut body)?);
            }
            Ok(WalOp::SetAdd { key, members })
        }
        OP_SREM => {
            let key = take_bytes(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut members = Vec::with_capacity(n);
            for _ in 0..n {
                members.push(take_bytes(&mut body)?);
            }
            Ok(WalOp::SetRem { key, members })
        }
        OP_XADD => {
            let key = take_bytes(&mut body)?;
            let ms = take_u64(&mut body)?;
            let seq = take_u64(&mut body)?;
            let has_maxlen = take_u8(&mut body)? != 0;
            let maxlen = if has_maxlen {
                Some(take_u64(&mut body)? as usize)
            } else {
                None
            };
            let n = take_u32(&mut body)? as usize;
            let mut fields = Vec::with_capacity(n);
            for _ in 0..n {
                let f = take_bytes(&mut body)?;
                let v = take_bytes(&mut body)?;
                fields.push((f, v));
            }
            Ok(WalOp::StreamAdd {
                key,
                id: (ms, seq),
                fields,
                maxlen,
            })
        }
        OP_XDEL => {
            let key = take_bytes(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut ids = Vec::with_capacity(n);
            for _ in 0..n {
                let ms = take_u64(&mut body)?;
                let seq = take_u64(&mut body)?;
                ids.push((ms, seq));
            }
            Ok(WalOp::StreamDel { key, ids })
        }
        OP_XTRIM => {
            let key = take_bytes(&mut body)?;
            let maxlen = take_u64(&mut body)? as usize;
            Ok(WalOp::StreamTrim { key, maxlen })
        }
        OP_XGROUP_CREATE => {
            let key = take_bytes(&mut body)?;
            let group = take_bytes(&mut body)?;
            let ms = take_u64(&mut body)?;
            let seq = take_u64(&mut body)?;
            let mkstream = take_u8(&mut body)? != 0;
            Ok(WalOp::StreamGroupCreate {
                key,
                group,
                last_delivered_id: (ms, seq),
                mkstream,
            })
        }
        OP_XGROUP_SETID => {
            let key = take_bytes(&mut body)?;
            let group = take_bytes(&mut body)?;
            let ms = take_u64(&mut body)?;
            let seq = take_u64(&mut body)?;
            Ok(WalOp::StreamGroupSetId {
                key,
                group,
                last_delivered_id: (ms, seq),
            })
        }
        OP_XGROUP_DESTROY => {
            let key = take_bytes(&mut body)?;
            let group = take_bytes(&mut body)?;
            Ok(WalOp::StreamGroupDestroy { key, group })
        }
        OP_XGROUP_CREATECONSUMER => {
            let key = take_bytes(&mut body)?;
            let group = take_bytes(&mut body)?;
            let consumer = take_bytes(&mut body)?;
            let now_ms = take_u64(&mut body)?;
            Ok(WalOp::StreamGroupCreateConsumer {
                key,
                group,
                consumer,
                now_ms,
            })
        }
        OP_XGROUP_DELCONSUMER => {
            let key = take_bytes(&mut body)?;
            let group = take_bytes(&mut body)?;
            let consumer = take_bytes(&mut body)?;
            Ok(WalOp::StreamGroupDelConsumer {
                key,
                group,
                consumer,
            })
        }
        OP_XREADGROUP => {
            let key = take_bytes(&mut body)?;
            let group = take_bytes(&mut body)?;
            let consumer = take_bytes(&mut body)?;
            let last_ms = take_u64(&mut body)?;
            let last_seq = take_u64(&mut body)?;
            let noack = take_u8(&mut body)? != 0;
            let now_ms = take_u64(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut ids = Vec::with_capacity(n);
            for _ in 0..n {
                let ms = take_u64(&mut body)?;
                let seq = take_u64(&mut body)?;
                ids.push((ms, seq));
            }
            Ok(WalOp::StreamGroupRead {
                key,
                group,
                consumer,
                ids,
                last_delivered_id: (last_ms, last_seq),
                noack,
                now_ms,
            })
        }
        OP_XACK => {
            let key = take_bytes(&mut body)?;
            let group = take_bytes(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut ids = Vec::with_capacity(n);
            for _ in 0..n {
                let ms = take_u64(&mut body)?;
                let seq = take_u64(&mut body)?;
                ids.push((ms, seq));
            }
            Ok(WalOp::StreamAck { key, group, ids })
        }
        OP_XCLAIM => {
            let key = take_bytes(&mut body)?;
            let group = take_bytes(&mut body)?;
            let consumer = take_bytes(&mut body)?;
            let now_ms = take_u64(&mut body)?;
            let nu = take_u32(&mut body)? as usize;
            let mut updates = Vec::with_capacity(nu);
            for _ in 0..nu {
                let ms = take_u64(&mut body)?;
                let seq = take_u64(&mut body)?;
                let dtime = take_u64(&mut body)?;
                let dcount = take_u64(&mut body)?;
                updates.push(((ms, seq), dtime, dcount));
            }
            let nd = take_u32(&mut body)? as usize;
            let mut deletes = Vec::with_capacity(nd);
            for _ in 0..nd {
                let ms = take_u64(&mut body)?;
                let seq = take_u64(&mut body)?;
                deletes.push((ms, seq));
            }
            Ok(WalOp::StreamClaim {
                key,
                group,
                consumer,
                updates,
                deletes,
                now_ms,
            })
        }
        other => Err(format!("wal unknown op {other}")),
    }
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn take_u8(buf: &mut &[u8]) -> Result<u8, String> {
    let b = *buf.first().ok_or("wal frame truncated")?;
    *buf = &buf[1..];
    Ok(b)
}

fn take_u32(buf: &mut &[u8]) -> Result<u32, String> {
    if buf.len() < 4 {
        return Err("wal frame truncated".into());
    }
    let n = u32::from_le_bytes(buf[..4].try_into().unwrap());
    *buf = &buf[4..];
    Ok(n)
}

fn take_u64(buf: &mut &[u8]) -> Result<u64, String> {
    if buf.len() < 8 {
        return Err("wal frame truncated".into());
    }
    let n = u64::from_le_bytes(buf[..8].try_into().unwrap());
    *buf = &buf[8..];
    Ok(n)
}

fn take_bytes(buf: &mut &[u8]) -> Result<Vec<u8>, String> {
    let n = take_u32(buf)? as usize;
    if buf.len() < n {
        return Err("wal frame truncated".into());
    }
    let bytes = buf[..n].to_vec();
    *buf = &buf[n..];
    Ok(bytes)
}
