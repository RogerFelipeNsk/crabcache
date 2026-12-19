//! Segmented append-only log of logical mutations.
//!
//! A frame is `len:u32 | epoch:u64 | op | payload | crc32c`. `len` counts every byte after itself.
//! A short read at the end of the last segment is a torn tail (crash): it is discarded with a
//! warning. A checksum mismatch with more bytes after the frame is corruption and fails the boot.

use super::crc::crc32c;
use super::{
    bounded_vec, create_exclusive_temp, ensure_secure_dir, open_append_secure, reject_symlink,
    unique_tmp_path,
};
use crate::config::AppendFsync;
use crate::store::entry::MAX_KEY_LEN;
use crate::store::{Db, Entry};
use parking_lot::{Condvar, Mutex};
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tracing::{error, warn};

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
        ack: Option<mpsc::Sender<Result<(), String>>>,
    },
    Rotate {
        ack: mpsc::Sender<Result<Option<(PathBuf, u64)>, String>>,
    },
    Shutdown,
}

struct QueueState {
    reqs: Vec<Req>,
    waiting: bool,
    closed: bool,
}

pub struct Wal {
    path: PathBuf,
    queue: Arc<Mutex<QueueState>>,
    wake: Arc<Condvar>,
    thread: Option<std::thread::JoinHandle<()>>,
    mode: Arc<AtomicU8>,
    /// Bytes accepted by the writer and not yet `fsync`ed.
    pending: Arc<AtomicU64>,
    size: Arc<AtomicU64>,
    next_pre_seq: Arc<AtomicU64>,
    io_error: Arc<AtomicBool>,
}

impl Wal {
    pub fn open(path: PathBuf, mode: AppendFsync) -> Result<Self, String> {
        if let Some(dir) = path.parent() {
            ensure_secure_dir(dir)?;
        }
        let file = open_append_secure(&path)?;
        let size = file.metadata().map_err(|e| e.to_string())?.len();
        let max_pre = find_pre_wal_files(&path)
            .into_iter()
            .map(|(_, seq)| seq)
            .max()
            .unwrap_or(0);
        let next_pre_seq = Arc::new(AtomicU64::new(max_pre + 1));
        let pending = Arc::new(AtomicU64::new(0));
        let size_atom = Arc::new(AtomicU64::new(size));
        let mode = Arc::new(AtomicU8::new(mode as u8));
        let io_error = Arc::new(AtomicBool::new(false));
        let queue = Arc::new(Mutex::new(QueueState {
            reqs: Vec::with_capacity(256),
            waiting: false,
            closed: false,
        }));
        let wake = Arc::new(Condvar::new());
        let queue_bg = Arc::clone(&queue);
        let wake_bg = Arc::clone(&wake);
        let pending_bg = Arc::clone(&pending);
        let size_bg = Arc::clone(&size_atom);
        let mode_bg = Arc::clone(&mode);
        let seq_bg = Arc::clone(&next_pre_seq);
        let err_bg = Arc::clone(&io_error);
        let path_bg = path.clone();
        let thread = std::thread::Builder::new()
            .name("crabcache-wal".into())
            .spawn(move || {
                writer(
                    queue_bg, wake_bg, file, path_bg, mode_bg, pending_bg, size_bg, seq_bg, err_bg,
                )
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            path,
            queue,
            wake,
            thread: Some(thread),
            mode,
            pending,
            size: size_atom,
            next_pre_seq,
            io_error,
        })
    }

    pub fn has_io_error(&self) -> bool {
        self.io_error.load(Relaxed)
    }

    pub fn set_mode(&self, mode: AppendFsync) {
        self.mode.store(mode as u8, Relaxed);
    }

    pub fn pending_bytes(&self) -> u64 {
        self.pending.load(Relaxed)
    }

    /// Re-reads the file length after the boot-time replay may have cut a torn tail off the file.
    pub fn resync_size(&self) {
        if let Ok(meta) = std::fs::metadata(&self.path) {
            self.size.store(meta.len(), Relaxed);
        }
    }

    pub fn current_size(&self) -> u64 {
        self.size.load(Relaxed)
    }

    pub fn current_pre_seq(&self) -> u64 {
        self.next_pre_seq.load(Relaxed)
    }

    /// Enqueues an already-encoded frame without holding any I/O lock.
    /// `always` waits until this batch has been `fsync`ed.
    #[cfg(test)]
    pub(crate) fn close_writer_for_test(&self) {
        self.queue.lock().closed = true;
    }

    pub fn log_frame(&self, frame: Vec<u8>) -> Result<(), String> {
        let mode = AppendFsync::from_u8(self.mode.load(Relaxed));
        let (ack_tx, ack_rx) = if mode == AppendFsync::Always {
            let (tx, rx) = mpsc::channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let should_wake = {
            let mut state = self.queue.lock();
            if state.closed {
                warn!("wal writer is gone; mutation was not logged");
                return Err("wal writer is gone".to_string());
            }
            state.reqs.push(Req::Frame {
                bytes: frame,
                ack: ack_tx,
            });
            let wake = state.waiting;
            if wake {
                state.waiting = false;
            }
            wake
        };
        if should_wake {
            self.wake.notify_one();
        }
        if let Some(rx) = ack_rx {
            return rx
                .recv()
                .map_err(|_| "wal writer dropped ack".to_string())?;
        }
        Ok(())
    }

    /// Rotates the active WAL file to an immutable pre-snapshot segment (`*.pre.<seq>`) so the
    /// writer thread keeps draining mutations without waiting on snapshot or compaction I/O.
    pub fn rotate_for_snapshot(&self) -> Result<Option<(PathBuf, u64)>, String> {
        let (tx, rx) = mpsc::channel();
        let should_wake = {
            let mut state = self.queue.lock();
            if state.closed {
                return Err("wal writer is gone".to_string());
            }
            state.reqs.push(Req::Rotate { ack: tx });
            let wake = state.waiting;
            if wake {
                state.waiting = false;
            }
            wake
        };
        if should_wake {
            self.wake.notify_one();
        }
        rx.recv()
            .map_err(|_| "wal writer dropped rotate".to_string())?
    }

    /// Removes pre-snapshot WAL segments up through `max_seq` once a snapshot covering them is durable.
    pub fn purge_pre_segments(&self, max_seq: u64) {
        let pre_files = find_pre_wal_files(&self.path);
        let mut removed = false;
        for (pre_path, seq) in pre_files {
            if seq <= max_seq && std::fs::remove_file(&pre_path).is_ok() {
                removed = true;
            }
        }
        if removed
            && let Some(dir) = self.path.parent()
            && let Ok(dir_file) = File::open(dir)
        {
            let _ = dir_file.sync_all();
        }
    }

    /// Rotates the active WAL and compacts the frozen pre-segment off the writer thread,
    /// keeping frames with `epoch >= min_epoch`.
    pub fn compact(&self, min_epoch: u64) -> Result<(), String> {
        let rotated = self.rotate_for_snapshot()?;
        let max_seq = rotated
            .as_ref()
            .map(|(_, s)| *s)
            .unwrap_or_else(|| self.current_pre_seq());
        for (pre_path, seq) in find_pre_wal_files(&self.path) {
            if seq <= max_seq {
                compact_pre_file(&pre_path, min_epoch)?;
            }
        }
        Ok(())
    }
}

impl Drop for Wal {
    fn drop(&mut self) {
        {
            let mut state = self.queue.lock();
            state.closed = true;
            state.reqs.push(Req::Shutdown);
            state.waiting = false;
        }
        self.wake.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn writer(
    queue: Arc<Mutex<QueueState>>,
    wake: Arc<Condvar>,
    mut file: File,
    path: PathBuf,
    mode: Arc<AtomicU8>,
    pending: Arc<AtomicU64>,
    size: Arc<AtomicU64>,
    next_pre_seq: Arc<AtomicU64>,
    io_error: Arc<AtomicBool>,
) {
    let mut last_sync = Instant::now();
    let mut unsynced: u64 = 0;
    let mut needs_dir_sync = false;
    let mut batch: Vec<Req> = Vec::with_capacity(256);
    let mut write_buf: Vec<u8> = Vec::with_capacity(256 * 1024);
    let mut pending_acks: Vec<mpsc::Sender<Result<(), String>>> = Vec::new();
    loop {
        {
            let mut state = queue.lock();
            if state.reqs.is_empty() && !state.closed {
                let mode_now = AppendFsync::from_u8(mode.load(Relaxed));
                let wait_dur = if mode_now == AppendFsync::EverySec && unsynced > 0 {
                    Duration::from_secs(1)
                        .saturating_sub(last_sync.elapsed())
                        .clamp(Duration::from_millis(1), Duration::from_millis(200))
                } else {
                    Duration::from_millis(200)
                };
                state.waiting = true;
                wake.wait_for(&mut state, wait_dur);
                state.waiting = false;
            }
            if state.reqs.is_empty() {
                let closed = state.closed;
                drop(state);
                let mode_now = AppendFsync::from_u8(mode.load(Relaxed));
                if mode_now == AppendFsync::EverySec
                    && unsynced > 0
                    && last_sync.elapsed() >= Duration::from_secs(1)
                {
                    match file.sync_all() {
                        Ok(()) => {
                            unsynced = 0;
                            pending.store(0, Relaxed);
                            last_sync = Instant::now();
                        }
                        Err(e) => {
                            error!(error = %e, "wal periodic fsync failed");
                            io_error.store(true, Relaxed);
                        }
                    }
                }
                if closed {
                    if let Err(e) = file.sync_all() {
                        error!(error = %e, "wal shutdown fsync failed");
                        io_error.store(true, Relaxed);
                    }
                    break;
                }
                continue;
            }
            std::mem::swap(&mut batch, &mut state.reqs);
        }

        let mut shutdown = false;
        let sync_each = AppendFsync::from_u8(mode.load(Relaxed)) == AppendFsync::Always;
        for req in batch.drain(..) {
            match req {
                Req::Frame { bytes, ack } => {
                    write_buf.extend_from_slice(&bytes);
                    if let Some(ack) = ack {
                        pending_acks.push(ack);
                    }
                    if write_buf.len() >= 1024 * 1024 {
                        flush_writes(
                            &mut file,
                            &path,
                            &mut write_buf,
                            &mut pending_acks,
                            sync_each,
                            &mut unsynced,
                            &pending,
                            &size,
                            &mut last_sync,
                            &mut needs_dir_sync,
                            &io_error,
                        );
                    }
                }
                Req::Rotate { ack } => {
                    flush_writes(
                        &mut file,
                        &path,
                        &mut write_buf,
                        &mut pending_acks,
                        sync_each,
                        &mut unsynced,
                        &pending,
                        &size,
                        &mut last_sync,
                        &mut needs_dir_sync,
                        &io_error,
                    );
                    let result = rotate_active_file(
                        &mut file,
                        &path,
                        &mut unsynced,
                        &pending,
                        &size,
                        &mut last_sync,
                        &next_pre_seq,
                        &mut needs_dir_sync,
                    );
                    let _ = ack.send(result);
                }
                Req::Shutdown => shutdown = true,
            }
        }
        flush_writes(
            &mut file,
            &path,
            &mut write_buf,
            &mut pending_acks,
            sync_each,
            &mut unsynced,
            &pending,
            &size,
            &mut last_sync,
            &mut needs_dir_sync,
            &io_error,
        );
        let mode_now = AppendFsync::from_u8(mode.load(Relaxed));
        if mode_now == AppendFsync::EverySec
            && unsynced > 0
            && last_sync.elapsed() >= Duration::from_secs(1)
        {
            match file.sync_all() {
                Ok(()) => {
                    unsynced = 0;
                    pending.store(0, Relaxed);
                    last_sync = Instant::now();
                }
                Err(e) => {
                    error!(error = %e, "wal periodic fsync failed");
                    io_error.store(true, Relaxed);
                }
            }
        }
        if shutdown {
            if let Err(e) = file.sync_all() {
                error!(error = %e, "wal shutdown fsync failed");
                io_error.store(true, Relaxed);
            }
            break;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn flush_writes(
    file: &mut File,
    path: &Path,
    write_buf: &mut Vec<u8>,
    pending_acks: &mut Vec<mpsc::Sender<Result<(), String>>>,
    sync_each: bool,
    unsynced: &mut u64,
    pending: &AtomicU64,
    size: &AtomicU64,
    last_sync: &mut Instant,
    needs_dir_sync: &mut bool,
    io_error: &AtomicBool,
) {
    let mut err_msg: Option<String> = None;
    if !write_buf.is_empty() {
        let len = write_buf.len() as u64;
        match file.write_all(write_buf) {
            Ok(()) => {
                *unsynced += len;
                size.fetch_add(len, Relaxed);
                pending.store(*unsynced, Relaxed);
            }
            Err(e) => {
                let msg = e.to_string();
                error!(error = %msg, "wal write failed");
                io_error.store(true, Relaxed);
                err_msg = Some(msg);
            }
        }
        write_buf.clear();
    }
    if err_msg.is_none() && (!pending_acks.is_empty() || (sync_each && *unsynced > 0)) {
        match file.sync_all() {
            Ok(()) => {
                if *needs_dir_sync {
                    if let Some(dir) = path.parent()
                        && let Ok(dir_file) = File::open(dir)
                    {
                        let _ = dir_file.sync_all();
                    }
                    *needs_dir_sync = false;
                }
                *unsynced = 0;
                pending.store(0, Relaxed);
                *last_sync = Instant::now();
            }
            Err(e) => {
                let msg = e.to_string();
                error!(error = %msg, "wal fsync failed");
                io_error.store(true, Relaxed);
                err_msg = Some(msg);
            }
        }
    }
    let ack_result = match err_msg {
        Some(msg) => Err(msg),
        None => Ok(()),
    };
    for ack in pending_acks.drain(..) {
        let _ = ack.send(ack_result.clone());
    }
}

#[allow(clippy::too_many_arguments)]
fn rotate_active_file(
    file: &mut File,
    path: &Path,
    unsynced: &mut u64,
    pending: &AtomicU64,
    size: &AtomicU64,
    last_sync: &mut Instant,
    next_pre_seq: &AtomicU64,
    needs_dir_sync: &mut bool,
) -> Result<Option<(PathBuf, u64)>, String> {
    let cur_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if cur_len == 0 {
        *unsynced = 0;
        pending.store(0, Relaxed);
        size.store(0, Relaxed);
        return Ok(None);
    }
    let seq = next_pre_seq.fetch_add(1, Relaxed);
    let pre = pre_wal_path(path, seq);
    std::fs::rename(path, &pre).map_err(|e| e.to_string())?;
    *file = open_append_secure(path)?;
    *needs_dir_sync = true;
    *unsynced = 0;
    pending.store(0, Relaxed);
    size.store(0, Relaxed);
    *last_sync = Instant::now();
    Ok(Some((pre, seq)))
}

fn pre_wal_path(wal_path: &Path, seq: u64) -> PathBuf {
    let name = wal_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("appendonly.wal");
    wal_path.with_file_name(format!("{name}.pre.{seq:016}"))
}

fn find_pre_wal_files(wal_path: &Path) -> Vec<(PathBuf, u64)> {
    let Some(dir) = wal_path.parent() else {
        return Vec::new();
    };
    let name = wal_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("appendonly.wal");
    let prefix = format!("{name}.pre.");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(fname) = fname.to_str() else {
            continue;
        };
        if let Some(rest) = fname.strip_prefix(&prefix)
            && let Ok(seq) = rest.parse::<u64>()
        {
            found.push((entry.path(), seq));
        }
    }
    found.sort_unstable_by_key(|(_, seq)| *seq);
    found
}

fn compact_pre_file(pre_path: &Path, min_epoch: u64) -> Result<(), String> {
    reject_symlink(pre_path)?;
    let mut input = File::open(pre_path).map_err(|e| e.to_string())?;
    let tmp = unique_tmp_path(pre_path, "compact");
    let mut out: Option<BufWriter<File>> = None;
    let mut kept_any = false;
    match read_frames(&mut input, |epoch, raw| {
        if epoch >= min_epoch {
            let writer = match &mut out {
                Some(w) => w,
                None => {
                    let f = create_exclusive_temp(&tmp).map_err(|e| e.to_string())?;
                    out.insert(BufWriter::with_capacity(256 * 1024, f))
                }
            };
            writer.write_all(raw).map_err(|e| e.to_string())?;
            kept_any = true;
        }
        Ok(())
    }) {
        Ok(()) | Err(ReadStop::TornTail(_)) => {}
        Err(ReadStop::Corrupt(msg)) => {
            if out.is_some() {
                let _ = std::fs::remove_file(&tmp);
            }
            return Err(msg);
        }
    }
    if kept_any {
        let mut writer = out.expect("writer created when kept_any is true");
        if let Err(e) = writer.flush() {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.to_string());
        }
        let file = match writer.into_inner() {
            Ok(f) => f,
            Err(e) => {
                let msg = e.error().to_string();
                let _ = std::fs::remove_file(&tmp);
                return Err(msg);
            }
        };
        if let Err(e) = file.sync_all() {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.to_string());
        }
        drop(file);
        if let Err(e) = std::fs::rename(&tmp, pre_path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.to_string());
        }
    } else {
        std::fs::remove_file(pre_path).map_err(|e| e.to_string())?;
    }
    if let Some(dir) = pre_path.parent() {
        File::open(dir)
            .and_then(|dir_file| dir_file.sync_all())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

enum ReadStop {
    /// Incomplete last frame; carries the byte offset where the last complete frame ends.
    TornTail(u64),
    Corrupt(String),
}

/// Reads every complete frame in streaming chunks. `on_frame` receives the epoch and the full on-disk frame.
fn read_frames(
    file: &mut File,
    mut on_frame: impl FnMut(u64, &[u8]) -> Result<(), String>,
) -> Result<(), ReadStop> {
    let mut buf = Vec::with_capacity(256 * 1024);
    let mut chunk = vec![0u8; 256 * 1024];
    let mut eof = false;
    let mut consumed = 0u64;
    loop {
        if !eof {
            match file.read(&mut chunk) {
                Ok(0) => eof = true,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) => return Err(ReadStop::Corrupt(e.to_string())),
            }
        }
        let mut pos = 0;
        while buf.len() - pos >= 4 {
            let len = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
            // 8 bytes of epoch, 1 of op, 4 of checksum. A smaller length is corrupt, not a torn tail.
            if len < 13 {
                return Err(ReadStop::Corrupt("wal frame length is too small".into()));
            }
            let total = 4 + len;
            if buf.len() - pos < total {
                break;
            }
            let frame = &buf[pos..pos + total];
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
        if pos > 0 {
            consumed += pos as u64;
            buf.drain(..pos);
        }
        if eof {
            if !buf.is_empty() {
                warn!(remaining = buf.len(), "wal torn tail discarded");
                return Err(ReadStop::TornTail(consumed));
            }
            return Ok(());
        }
    }
}

pub fn replay(path: &Path, db: &Db, min_epoch: u64) -> Result<(), String> {
    for (pre_path, _seq) in find_pre_wal_files(path) {
        replay_one(&pre_path, db, min_epoch, false)?;
    }
    if path.exists() {
        replay_one(path, db, min_epoch, true)?;
    }
    Ok(())
}

/// Removes an incomplete last record from the active WAL so the next append starts at a frame boundary.
///
/// A torn tail is only an incomplete frame that runs to the end of the file (`read_frames` reports it when the
/// length prefix asks for more bytes than are left). A complete frame with a bad checksum, or a bad frame with
/// more data after it, is `ReadStop::Corrupt` and never reaches this function: boot fails and the file is
/// left untouched. The removed bytes are first copied to `<wal>.torn-<unix-ms>` so nothing is lost without a
/// chance to inspect it, and that copy is synced before the file is shortened.
fn cut_torn_tail(path: &Path, valid_end: u64) -> Result<(), String> {
    use std::io::{Seek, SeekFrom};
    let fail = |e: std::io::Error| format!("cannot repair wal torn tail: {e}");
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(fail)?;
    let end = file.metadata().map_err(fail)?.len();
    if valid_end >= end {
        return Ok(());
    }
    let unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let mut saved = path.as_os_str().to_owned();
    saved.push(format!(".torn-{unix_ms}"));
    let saved = PathBuf::from(saved);
    let mut out = super::create_exclusive_temp(&saved).map_err(fail)?;
    file.seek(SeekFrom::Start(valid_end)).map_err(fail)?;
    let copied = std::io::copy(&mut (&mut file).take(end - valid_end), &mut out).map_err(fail)?;
    out.sync_all().map_err(fail)?;
    drop(out);
    file.set_len(valid_end)
        .and_then(|()| file.sync_all())
        .map_err(fail)?;
    if let Some(dir) = path.parent()
        && let Ok(dir_file) = File::open(dir)
    {
        let _ = dir_file.sync_all();
    }
    warn!(
        valid_end,
        removed_bytes = copied,
        saved = %saved.display(),
        "wal torn tail cut off the file; the removed bytes were saved"
    );
    Ok(())
}

/// Replays one segment. With `repair_tail`, a torn tail is also cut off the file: the active WAL is opened
/// for append, so leaving the partial record in place would put every later frame behind garbage and the
/// next replay would discard it as part of the "torn tail".
fn replay_one(path: &Path, db: &Db, min_epoch: u64, repair_tail: bool) -> Result<(), String> {
    reject_symlink(path)?;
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
        Ok(()) => Ok(()),
        Err(ReadStop::TornTail(valid_end)) => {
            if repair_tail {
                cut_torn_tail(path, valid_end)?;
            }
            Ok(())
        }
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
            let _ = db.prefixes.bump_generation(&prefix);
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
            let key = take_key(&mut body)?;
            let expire_at = take_u64(&mut body)?;
            let value = take_bytes(&mut body)?;
            Ok(WalOp::Set {
                key,
                value,
                expire_at,
            })
        }
        OP_DEL => Ok(WalOp::Del {
            key: take_key(&mut body)?,
        }),
        OP_EXPIRE => {
            let key = take_key(&mut body)?;
            let expire_at = take_u64(&mut body)?;
            Ok(WalOp::Expire { key, expire_at })
        }
        OP_RENAME => {
            let from = take_key(&mut body)?;
            let to = take_key(&mut body)?;
            Ok(WalOp::Rename { from, to })
        }
        OP_FLUSH => Ok(WalOp::Flush),
        OP_HSET => {
            let key = take_key(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut fields = bounded_vec(n, body.len(), 16, "wal hset fields")?;
            for _ in 0..n {
                let name = take_bytes(&mut body)?;
                let value = take_bytes(&mut body)?;
                let expire_at = take_u64(&mut body)?;
                fields.push((name, value, expire_at));
            }
            Ok(WalOp::HashSet { key, fields })
        }
        OP_HDEL => {
            let key = take_key(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut fields = bounded_vec(n, body.len(), 4, "wal hdel fields")?;
            for _ in 0..n {
                fields.push(take_bytes(&mut body)?);
            }
            Ok(WalOp::HashDel { key, fields })
        }
        OP_ZADD => {
            let key = take_key(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut members = bounded_vec(n, body.len(), 12, "wal zadd members")?;
            for _ in 0..n {
                let member = take_bytes(&mut body)?;
                let bits = take_u64(&mut body)?;
                members.push((member, bits));
            }
            Ok(WalOp::ZAdd { key, members })
        }
        OP_ZREM => {
            let key = take_key(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut members = bounded_vec(n, body.len(), 4, "wal zrem members")?;
            for _ in 0..n {
                members.push(take_bytes(&mut body)?);
            }
            Ok(WalOp::ZRem { key, members })
        }
        OP_PREFIX_DEL => Ok(WalOp::PrefixDel {
            prefix: take_bytes(&mut body)?,
        }),
        OP_SW_SET => {
            let key = take_key(&mut body)?;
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
            let key = take_key(&mut body)?;
            let left = take_u8(&mut body)? != 0;
            let n = take_u32(&mut body)? as usize;
            let mut elements = bounded_vec(n, body.len(), 4, "wal lpush elements")?;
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
            let key = take_key(&mut body)?;
            let left = take_u8(&mut body)? != 0;
            let count = take_u32(&mut body)? as usize;
            Ok(WalOp::ListPop { key, left, count })
        }
        OP_LSET => {
            let key = take_key(&mut body)?;
            let index = take_u64(&mut body)? as i64;
            let element = take_bytes(&mut body)?;
            Ok(WalOp::ListSet {
                key,
                index,
                element,
            })
        }
        OP_LREM => {
            let key = take_key(&mut body)?;
            let count = take_u64(&mut body)? as i64;
            let element = take_bytes(&mut body)?;
            Ok(WalOp::ListRem {
                key,
                count,
                element,
            })
        }
        OP_LTRIM => {
            let key = take_key(&mut body)?;
            let start = take_u64(&mut body)? as i64;
            let stop = take_u64(&mut body)? as i64;
            Ok(WalOp::ListTrim { key, start, stop })
        }
        OP_SADD => {
            let key = take_key(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut members = bounded_vec(n, body.len(), 4, "wal sadd members")?;
            for _ in 0..n {
                members.push(take_bytes(&mut body)?);
            }
            Ok(WalOp::SetAdd { key, members })
        }
        OP_SREM => {
            let key = take_key(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut members = bounded_vec(n, body.len(), 4, "wal srem members")?;
            for _ in 0..n {
                members.push(take_bytes(&mut body)?);
            }
            Ok(WalOp::SetRem { key, members })
        }
        OP_XADD => {
            let key = take_key(&mut body)?;
            let ms = take_u64(&mut body)?;
            let seq = take_u64(&mut body)?;
            let has_maxlen = take_u8(&mut body)? != 0;
            let maxlen = if has_maxlen {
                Some(take_u64(&mut body)? as usize)
            } else {
                None
            };
            let n = take_u32(&mut body)? as usize;
            let mut fields = bounded_vec(n, body.len(), 8, "wal xadd fields")?;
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
            let key = take_key(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut ids = bounded_vec(n, body.len(), 16, "wal xdel ids")?;
            for _ in 0..n {
                let ms = take_u64(&mut body)?;
                let seq = take_u64(&mut body)?;
                ids.push((ms, seq));
            }
            Ok(WalOp::StreamDel { key, ids })
        }
        OP_XTRIM => {
            let key = take_key(&mut body)?;
            let maxlen = take_u64(&mut body)? as usize;
            Ok(WalOp::StreamTrim { key, maxlen })
        }
        OP_XGROUP_CREATE => {
            let key = take_key(&mut body)?;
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
            let key = take_key(&mut body)?;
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
            let key = take_key(&mut body)?;
            let group = take_bytes(&mut body)?;
            Ok(WalOp::StreamGroupDestroy { key, group })
        }
        OP_XGROUP_CREATECONSUMER => {
            let key = take_key(&mut body)?;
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
            let key = take_key(&mut body)?;
            let group = take_bytes(&mut body)?;
            let consumer = take_bytes(&mut body)?;
            Ok(WalOp::StreamGroupDelConsumer {
                key,
                group,
                consumer,
            })
        }
        OP_XREADGROUP => {
            let key = take_key(&mut body)?;
            let group = take_bytes(&mut body)?;
            let consumer = take_bytes(&mut body)?;
            let last_ms = take_u64(&mut body)?;
            let last_seq = take_u64(&mut body)?;
            let noack = take_u8(&mut body)? != 0;
            let now_ms = take_u64(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut ids = bounded_vec(n, body.len(), 16, "wal xreadgroup ids")?;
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
            let key = take_key(&mut body)?;
            let group = take_bytes(&mut body)?;
            let n = take_u32(&mut body)? as usize;
            let mut ids = bounded_vec(n, body.len(), 16, "wal xack ids")?;
            for _ in 0..n {
                let ms = take_u64(&mut body)?;
                let seq = take_u64(&mut body)?;
                ids.push((ms, seq));
            }
            Ok(WalOp::StreamAck { key, group, ids })
        }
        OP_XCLAIM => {
            let key = take_key(&mut body)?;
            let group = take_bytes(&mut body)?;
            let consumer = take_bytes(&mut body)?;
            let now_ms = take_u64(&mut body)?;
            let nu = take_u32(&mut body)? as usize;
            let mut updates = bounded_vec(nu, body.len(), 32, "wal xclaim updates")?;
            for _ in 0..nu {
                let ms = take_u64(&mut body)?;
                let seq = take_u64(&mut body)?;
                let dtime = take_u64(&mut body)?;
                let dcount = take_u64(&mut body)?;
                updates.push(((ms, seq), dtime, dcount));
            }
            let nd = take_u32(&mut body)? as usize;
            let mut deletes = bounded_vec(nd, body.len(), 16, "wal xclaim deletes")?;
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

fn take_key(buf: &mut &[u8]) -> Result<Vec<u8>, String> {
    let n = take_u32(buf)? as usize;
    if n > MAX_KEY_LEN {
        return Err(format!("wal key length {n} exceeds maximum"));
    }
    if buf.len() < n {
        return Err("wal frame truncated".into());
    }
    let bytes = buf[..n].to_vec();
    *buf = &buf[n..];
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Policy;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_wal_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "crabcache-wal-unit-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn read_str(db: &Db, key: &[u8]) -> Option<Vec<u8>> {
        let (mut g, h) = db.lock_key(key);
        let i = g.lookup(h, key, 0)?;
        Some(g.entry(i).stored().to_vec())
    }

    /// Regression for v0.15.0: the hand-coded `O_NOFOLLOW` was `O_DIRECT` on Linux aarch64, so
    /// every unaligned WAL append failed with `EINVAL` there. Append odd-sized records through the
    /// same open path the WAL uses and require symlinks to stay rejected.
    #[cfg(unix)]
    #[test]
    fn secure_append_open_takes_unaligned_writes_and_rejects_symlinks() {
        use std::io::Write;
        let dir = temp_wal_dir("secure-append");
        let path = dir.join("appendonly.wal");
        {
            let mut f = open_append_secure(&path).unwrap();
            f.write_all(b"*1\r\n$4\r\nPING\r\n").unwrap();
            f.write_all(&[7u8; 4099]).unwrap();
            f.sync_data().unwrap();
        }
        let mut f = open_append_secure(&path).unwrap();
        f.write_all(b"x").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 14 + 4099 + 1);

        let link = dir.join("link.wal");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(
            open_append_secure(&link).is_err(),
            "symlinked WAL path must be rejected"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotated_pre_segments_replay_in_order_and_purge_cleanly() {
        let dir = temp_wal_dir("rotate-replay");
        let wal_path = dir.join("appendonly.wal");
        let wal = Wal::open(wal_path.clone(), AppendFsync::Always).unwrap();

        wal.log_frame(encode_frame(
            0,
            &WalOp::Set {
                key: b"k:pre".to_vec(),
                value: b"v0".to_vec(),
                expire_at: 0,
            },
        ))
        .unwrap();
        let rotated = wal.rotate_for_snapshot().unwrap();
        let (pre_path, seq) = rotated.expect("non-empty WAL should rotate");
        assert!(pre_path.exists());
        assert_eq!(wal.current_size(), 0);

        wal.log_frame(encode_frame(
            1,
            &WalOp::Set {
                key: b"k:post".to_vec(),
                value: b"v1".to_vec(),
                expire_at: 0,
            },
        ))
        .unwrap();
        drop(wal);

        let db_all = Db::new(4, 0, Policy::NoEviction, 5);
        replay(&wal_path, &db_all, 0).unwrap();
        assert_eq!(read_str(&db_all, b"k:pre").as_deref(), Some(&b"v0"[..]));
        assert_eq!(read_str(&db_all, b"k:post").as_deref(), Some(&b"v1"[..]));

        let db_cut = Db::new(4, 0, Policy::NoEviction, 5);
        replay(&wal_path, &db_cut, 1).unwrap();
        assert_eq!(read_str(&db_cut, b"k:pre"), None);
        assert_eq!(read_str(&db_cut, b"k:post").as_deref(), Some(&b"v1"[..]));

        let wal = Wal::open(wal_path, AppendFsync::Always).unwrap();
        wal.purge_pre_segments(seq);
        assert!(!pre_path.exists());
        drop(wal);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compact_filters_epochs_off_writer_and_keeps_subsequent_frames() {
        let dir = temp_wal_dir("compact-filter");
        let wal_path = dir.join("appendonly.wal");
        let wal = Wal::open(wal_path.clone(), AppendFsync::Always).unwrap();

        wal.log_frame(encode_frame(
            1,
            &WalOp::Set {
                key: b"k:old".to_vec(),
                value: b"stale".to_vec(),
                expire_at: 0,
            },
        ))
        .unwrap();
        wal.log_frame(encode_frame(
            2,
            &WalOp::Set {
                key: b"k:keep".to_vec(),
                value: b"kept".to_vec(),
                expire_at: 0,
            },
        ))
        .unwrap();
        wal.compact(2).unwrap();
        wal.log_frame(encode_frame(
            3,
            &WalOp::Set {
                key: b"k:new".to_vec(),
                value: b"fresh".to_vec(),
                expire_at: 0,
            },
        ))
        .unwrap();
        drop(wal);

        let db = Db::new(4, 0, Policy::NoEviction, 5);
        replay(&wal_path, &db, 0).unwrap();
        assert_eq!(read_str(&db, b"k:old"), None);
        assert_eq!(read_str(&db, b"k:keep").as_deref(), Some(&b"kept"[..]));
        assert_eq!(read_str(&db, b"k:new").as_deref(), Some(&b"fresh"[..]));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replay_cuts_a_torn_tail_so_later_frames_are_not_swallowed() {
        // Found by tests/crash_recovery.rs: the partial record stayed in the file, the reopened WAL appended
        // after it, and the next replay discarded the new (acknowledged) frames as part of the torn tail.
        let dir = temp_wal_dir("torn-repair");
        let wal_path = dir.join("appendonly.wal");
        let set = |k: &[u8], v: &[u8]| {
            encode_frame(
                1,
                &WalOp::Set {
                    key: k.to_vec(),
                    value: v.to_vec(),
                    expire_at: 0,
                },
            )
        };
        let first = set(b"k:1", b"one");
        let second = set(b"k:2", b"two");
        let mut bytes = first.clone();
        bytes.extend_from_slice(&second[..second.len() - 3]); // second record cut 3 bytes short
        std::fs::write(&wal_path, &bytes).unwrap();

        let db = Db::new(4, 0, Policy::NoEviction, 5);
        replay(&wal_path, &db, 0).unwrap();
        assert_eq!(read_str(&db, b"k:1").as_deref(), Some(&b"one"[..]));
        assert_eq!(read_str(&db, b"k:2"), None);
        assert_eq!(
            std::fs::metadata(&wal_path).unwrap().len(),
            first.len() as u64,
            "the partial record must be cut off the file"
        );

        let saved: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("appendonly.wal.torn-")
            })
            .collect();
        assert_eq!(saved.len(), 1);
        assert_eq!(
            std::fs::read(saved[0].path()).unwrap(),
            second[..second.len() - 3].to_vec(),
            "the removed bytes must be saved"
        );
        // A second replay has nothing left to cut.
        replay(&wal_path, &Db::new(4, 0, Policy::NoEviction, 5), 0).unwrap();
        assert_eq!(
            std::fs::metadata(&wal_path).unwrap().len(),
            first.len() as u64
        );

        // The reopened WAL appends after the repaired end; both frames must replay.
        let wal = Wal::open(wal_path.clone(), AppendFsync::Always).unwrap();
        wal.log_frame(set(b"k:3", b"three")).unwrap();
        drop(wal);
        let db = Db::new(4, 0, Policy::NoEviction, 5);
        replay(&wal_path, &db, 0).unwrap();
        assert_eq!(read_str(&db, b"k:1").as_deref(), Some(&b"one"[..]));
        assert_eq!(read_str(&db, b"k:3").as_deref(), Some(&b"three"[..]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_op_rejects_crafted_vec_counts_and_oversized_key() {
        // OP_HSET with n = 0x7fff_ffff in tiny buffer.
        let mut buf = vec![OP_HSET];
        put_bytes(&mut buf, b"h");
        buf.extend_from_slice(&0x7fff_ffffu32.to_le_bytes());
        assert!(decode_op(&buf).is_err());

        // OP_XCLAIM with updates nu = 0x7fff_ffff.
        let mut buf = vec![OP_XCLAIM];
        put_bytes(&mut buf, b"s");
        put_bytes(&mut buf, b"g");
        put_bytes(&mut buf, b"c");
        buf.extend_from_slice(&0u64.to_le_bytes());
        buf.extend_from_slice(&0x7fff_ffffu32.to_le_bytes());
        assert!(decode_op(&buf).is_err());

        // OP_SET with key length > MAX_KEY_LEN.
        let mut buf = vec![OP_SET];
        buf.extend_from_slice(&((MAX_KEY_LEN as u32) + 1).to_le_bytes());
        buf.extend_from_slice(&[0u8; 16]);
        let err = decode_op(&buf).unwrap_err();
        assert!(err.contains("key length"), "err={err}");
    }

    #[cfg(unix)]
    #[test]
    fn wal_creates_0600_files_and_rejects_symlink() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_wal_dir("perm-symlink");
        let wal_path = dir.join("appendonly.wal");
        let wal = Wal::open(wal_path.clone(), AppendFsync::EverySec).unwrap();
        let mode = std::fs::metadata(&wal_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        drop(wal);

        let link_path = dir.join("link.wal");
        std::os::unix::fs::symlink(&wal_path, &link_path).unwrap();
        let err = match Wal::open(link_path.clone(), AppendFsync::EverySec) {
            Ok(_) => panic!("Wal::open unexpectedly succeeded on symlink"),
            Err(e) => e,
        };
        assert!(err.contains("symlink"), "err={err}");
        let db = Db::new(4, 0, Policy::NoEviction, 5);
        let err = replay(&link_path, &db, 0).unwrap_err();
        assert!(err.contains("symlink"), "err={err}");

        // Existing overly-permissive dir (0o755) and WAL file (0o644) are tightened on open.
        let loose_dir = temp_wal_dir("tighten-perms");
        std::fs::set_permissions(&loose_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let loose_wal = loose_dir.join("appendonly.wal");
        std::fs::write(&loose_wal, b"").unwrap();
        std::fs::set_permissions(&loose_wal, std::fs::Permissions::from_mode(0o644)).unwrap();
        let wal2 = Wal::open(loose_wal.clone(), AppendFsync::EverySec).unwrap();
        assert_eq!(
            std::fs::metadata(&loose_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&loose_wal).unwrap().permissions().mode() & 0o777,
            0o600
        );
        drop(wal2);
        let _ = std::fs::remove_dir_all(&loose_dir);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wal_flush_propagates_write_error_and_sets_io_error() {
        let dir = temp_wal_dir("write-err");
        let wal_path = dir.join("ro.wal");
        std::fs::write(&wal_path, b"").unwrap();
        // Open read-only so write_all fails inside flush_writes.
        let mut ro_file = std::fs::OpenOptions::new()
            .read(true)
            .open(&wal_path)
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let mut write_buf = b"frame-bytes".to_vec();
        let mut pending_acks = vec![tx];
        let mut unsynced = 0u64;
        let pending = AtomicU64::new(0);
        let size = AtomicU64::new(0);
        let mut last_sync = Instant::now();
        let mut needs_dir_sync = false;
        let io_error = AtomicBool::new(false);

        flush_writes(
            &mut ro_file,
            &wal_path,
            &mut write_buf,
            &mut pending_acks,
            true,
            &mut unsynced,
            &pending,
            &size,
            &mut last_sync,
            &mut needs_dir_sync,
            &io_error,
        );

        assert!(io_error.load(Relaxed));
        assert!(rx.recv().unwrap().is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
