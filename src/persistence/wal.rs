//! Segmented append-only log of logical mutations.
//!
//! A frame is `len:u32 | epoch:u64 | op | payload | crc32c`. `len` counts every byte after itself.
//! A short read at the end of the last segment is a torn tail (crash): it is discarded with a
//! warning. A checksum mismatch with more bytes after the frame is corruption and fails the boot.

use super::crc::crc32c;
use crate::config::AppendFsync;
use crate::store::Db;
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

    /// Enqueues one frame. `always` waits until this batch has been `fsync`ed.
    pub fn log(&self, epoch: u64, op: &WalOp) {
        let frame = encode_frame(epoch, op);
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

fn apply_op(db: &Db, op: WalOp) {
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
            }
        }
        WalOp::Expire { key, expire_at } => {
            let hash = db.hash(&key);
            let mut g = db.lock(db.shard_index(hash));
            if let Some(i) = g.lookup(hash, &key, 0) {
                if expire_at == 0 || expire_at <= clock.ms {
                    g.remove_at(i, hash);
                } else {
                    g.set_expire(i, hash, expire_at);
                }
            }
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
                let Some(i) = gs.lookup(hs, &from, 0) else {
                    return;
                };
                if let Some(j) = gd.lookup(hd, &to, 0) {
                    gd.remove_at(j, hd);
                }
                let entry = gs.remove_at(i, hs);
                gd.insert(hd, entry.with_key(&to), clock.secs);
            }
        }
        WalOp::Flush => db.flush(),
    }
}

fn rename_in(
    g: &mut crate::store::Shard,
    from: &[u8],
    hs: u64,
    to: &[u8],
    hd: u64,
    clock: crate::store::Clock,
) -> bool {
    let Some(_) = g.lookup(hs, from, 0) else {
        return false;
    };
    if from == to {
        return true;
    }
    if let Some(j) = g.lookup(hd, to, 0) {
        g.remove_at(j, hd);
    }
    let Some(i) = g.lookup(hs, from, 0) else {
        return false;
    };
    let entry = g.remove_at(i, hs);
    g.insert(hd, entry.with_key(to), clock.secs);
    true
}

fn encode_frame(epoch: u64, op: &WalOp) -> Vec<u8> {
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
        other => Err(format!("wal unknown op {other}")),
    }
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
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
