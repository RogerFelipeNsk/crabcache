//! Forkless durability: a point-in-time `.crab` snapshot plus an optional WAL.
//!
//! Both are off unless `--save` or `--appendonly` is set, so a default process stays ephemeral.
//! Saves never call `fork()`.

pub(crate) mod crc;
pub(crate) mod snapshot;
pub(crate) mod wal;

use crate::config::{AppendFsync, Config};
use crate::replication::Replication;
use crate::store::Db;
use parking_lot::{Mutex, MutexGuard, RwLock};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
pub use wal::WalOp;

thread_local! {
    static WAL_CMD_ERR: Cell<bool> = const { Cell::new(false) };
}

pub struct Persist {
    initial_dir: PathBuf,
    dir: RwLock<PathBuf>,
    filename: RwLock<String>,
    save_rules: RwLock<Vec<(u64, u64)>>,
    appendonly: AtomicBool,
    aof_open_error: AtomicBool,
    aof_write_failed: AtomicBool,
    repl_active: AtomicBool,
    aof_compact_on_save: AtomicBool,
    fsync: AtomicU8,
    epoch: AtomicU64,
    changes: AtomicU64,
    last_save_unix: AtomicU64,
    last_duration_ms: AtomicU64,
    /// 0 ok, 1 error, 2 never.
    last_status: AtomicU8,
    busy: AtomicBool,
    /// 1 = BGSAVE, 2 = BGREWRITEAOF. Consumed by the background worker.
    job: AtomicU8,
    worker: AtomicBool,
    loading: AtomicBool,
    want_shutdown: AtomicBool,
    shutdown_save: AtomicBool,
    pub wake: Notify,
    wal: RwLock<Option<Arc<wal::Wal>>>,
    snap_gate: Mutex<()>,
    repl: OnceLock<Arc<Replication>>,
    /// Lets `BGSAVE` spawn the worker from the command thread instead of waiting for the accept loop.
    worker_shared: OnceLock<Weak<crate::commands::Shared>>,
}

impl Persist {
    pub fn from_config(config: &Config) -> Self {
        Self::try_from_config(config).expect("failed to initialize persistence")
    }

    pub fn try_from_config(config: &Config) -> Result<Self, String> {
        let persist = Self {
            initial_dir: PathBuf::from(&config.dir),
            dir: RwLock::new(PathBuf::from(&config.dir)),
            filename: RwLock::new(config.dbfilename.clone()),
            save_rules: RwLock::new(parse_save(&config.save).unwrap_or_default()),
            appendonly: AtomicBool::new(config.appendonly),
            aof_open_error: AtomicBool::new(false),
            aof_write_failed: AtomicBool::new(false),
            repl_active: AtomicBool::new(false),
            aof_compact_on_save: AtomicBool::new(config.aof_compact_on_save),
            fsync: AtomicU8::new(config.appendfsync as u8),
            epoch: AtomicU64::new(0),
            changes: AtomicU64::new(0),
            last_save_unix: AtomicU64::new(unix_secs()),
            last_duration_ms: AtomicU64::new(0),
            last_status: AtomicU8::new(2),
            busy: AtomicBool::new(false),
            job: AtomicU8::new(0),
            worker: AtomicBool::new(false),
            loading: AtomicBool::new(false),
            want_shutdown: AtomicBool::new(false),
            shutdown_save: AtomicBool::new(false),
            wake: Notify::new(),
            wal: RwLock::new(None),
            snap_gate: Mutex::new(()),
            repl: OnceLock::new(),
            worker_shared: OnceLock::new(),
        };
        if config.appendonly {
            persist.open_wal()?;
        }
        Ok(persist)
    }

    pub fn should_load(&self) -> bool {
        self.appendonly.load(Relaxed) || !self.save_rules.read().is_empty()
    }

    /// Loads `.crab` (when persistence is configured and the file exists) and replays the WAL.
    pub fn load(&self, db: &Db) -> Result<(), String> {
        if !self.should_load() {
            return Ok(());
        }
        self.loading.store(true, Relaxed);
        let result = (|| {
            let path = self.snapshot_path();
            let mut min_epoch = 0u64;
            if path.exists() {
                min_epoch = snapshot::load_snapshot(db, &path)?;
                self.epoch.store(min_epoch, Release);
                self.last_save_unix.store(unix_secs(), Relaxed);
                self.last_status.store(0, Relaxed);
            }
            if self.appendonly.load(Relaxed) {
                wal::replay(&self.wal_path(), db, min_epoch)?;
            }
            Ok(())
        })();
        self.loading.store(false, Relaxed);
        result
    }

    pub fn note(&self, op: WalOp) {
        if self.loading.load(Relaxed) {
            return;
        }
        self.changes.fetch_add(1, Relaxed);
        let aof = self.appendonly.load(Relaxed);
        let repl_on = self.repl_active.load(Acquire) && Replication::is_write_eligible();
        if !aof && !repl_on {
            return;
        }
        let epoch = self.epoch.load(Acquire);
        let frame = wal::encode_frame(epoch, &op);
        if repl_on && let Some(repl) = self.repl.get() {
            repl.publish_frame(&frame);
        }
        if aof
            && let Some(wal) = self.wal_handle()
            && let Err(err) = wal.log_frame(frame)
        {
            self.aof_write_failed.store(true, Relaxed);
            Self::mark_cmd_error();
            tracing::error!(%err, "wal write failed");
        }
    }

    pub fn clear_cmd_error() {
        WAL_CMD_ERR.with(|c| c.set(false));
    }

    fn mark_cmd_error() {
        WAL_CMD_ERR.with(|c| c.set(true));
    }

    pub fn take_cmd_error() -> bool {
        WAL_CMD_ERR.with(|c| c.replace(false))
    }

    pub fn set_replication(&self, repl: Arc<Replication>) {
        let _ = self.repl.set(repl);
    }

    pub fn set_repl_active(&self, on: bool) {
        self.repl_active.store(on, Release);
    }

    /// True when either AOF or replication backlog needs logical WAL operations.
    #[inline]
    pub fn wants_wal(&self) -> bool {
        self.appendonly.load(Relaxed) || self.repl_active.load(Acquire)
    }

    pub fn next_epoch(&self) -> u64 {
        self.epoch.fetch_add(1, AcqRel) + 1
    }

    pub fn lock_snap_gate(&self) -> MutexGuard<'_, ()> {
        self.snap_gate.lock()
    }

    pub fn note_change(&self) {
        if !self.loading.load(Relaxed) {
            self.changes.fetch_add(1, Relaxed);
        }
    }

    pub fn save(&self, db: &Db) -> Result<(), String> {
        if self
            .busy
            .compare_exchange(false, true, AcqRel, Relaxed)
            .is_err()
        {
            return Err("ERR Background save already in progress".into());
        }
        let result = self.save_with_compaction(db, self.should_compact_on_save());
        self.busy.store(false, Relaxed);
        result
    }

    pub fn request_bgsave(&self) -> Result<(), String> {
        self.enqueue(1, "ERR Background save already in progress")
    }

    pub fn request_rewrite(&self) -> Result<(), String> {
        self.enqueue(
            2,
            "ERR Background append only file rewriting already in progress",
        )
    }

    fn enqueue(&self, job: u8, busy_err: &str) -> Result<(), String> {
        if self
            .busy
            .compare_exchange(false, true, AcqRel, Relaxed)
            .is_err()
        {
            return Err(busy_err.to_string());
        }
        self.job.store(job, Relaxed);
        self.wake.notify_one();
        self.kick_worker();
        Ok(())
    }

    pub fn bind_shared(&self, shared: &Arc<crate::commands::Shared>) {
        let _ = self.worker_shared.set(Arc::downgrade(shared));
    }

    fn kick_worker(&self) {
        if let Some(weak) = self.worker_shared.get()
            && let Some(shared) = weak.upgrade()
        {
            self.start_worker(shared);
        }
    }

    /// Starts the forked-less save thread if a job is queued and no worker is running.
    pub fn start_worker(&self, shared: std::sync::Arc<crate::commands::Shared>) {
        if !self.busy.load(Relaxed) {
            return;
        }
        if self
            .worker
            .compare_exchange(false, true, AcqRel, Relaxed)
            .is_err()
        {
            return;
        }
        let rewrite = self.job.swap(0, Relaxed) == 2;
        let shared_bg = std::sync::Arc::clone(&shared);
        if std::thread::Builder::new()
            .name("crabcache-bgsave".into())
            .spawn(move || {
                shared_bg.persist.run_requested_save(&shared_bg.db, rewrite);
                shared_bg.persist.worker.store(false, Relaxed);
                shared_bg.persist.wake.notify_one();
            })
            .is_err()
        {
            self.worker.store(false, Relaxed);
            self.busy.store(false, Relaxed);
        }
    }

    pub fn worker_running(&self) -> bool {
        self.worker.load(Relaxed)
    }

    pub fn wants_shutdown(&self) -> bool {
        self.want_shutdown.load(Relaxed)
    }

    /// Runs a save that was already marked busy by [`Self::request_bgsave`].
    pub fn run_requested_save(&self, db: &Db, rewrite: bool) {
        let compact =
            self.appendonly.load(Relaxed) && (rewrite || self.aof_compact_on_save.load(Relaxed));
        let _ = self.save_with_compaction(db, compact);
        self.busy.store(false, Relaxed);
    }

    fn save_with_compaction(&self, db: &Db, compact: bool) -> Result<(), String> {
        let _snap_gate = self.snap_gate.lock();
        let wal = if compact { self.wal_handle() } else { None };
        let (rotated, rotate_failed) = match &wal {
            Some(w) => match w.rotate_for_snapshot() {
                Ok(rot) => (rot, false),
                Err(err) => {
                    tracing::warn!(%err, "wal pre-snapshot rotate failed");
                    (None, true)
                }
            },
            None => (None, false),
        };
        let result = self.write_snapshot_locked(db);
        if result.is_ok() {
            if let Some(w) = &wal {
                if !rotate_failed {
                    let max_seq = rotated
                        .as_ref()
                        .map(|(_, seq)| *seq)
                        .unwrap_or_else(|| w.current_pre_seq());
                    w.purge_pre_segments(max_seq);
                }
            } else if self.should_compact_on_save() {
                self.compact_wal();
            }
        }
        result
    }

    fn should_compact_on_save(&self) -> bool {
        self.appendonly.load(Relaxed) && self.aof_compact_on_save.load(Relaxed)
    }

    fn compact_wal(&self) {
        let epoch = self.epoch.load(Acquire);
        if let Some(wal) = self.wal_handle()
            && let Err(err) = wal.compact(epoch)
        {
            tracing::warn!(%err, "wal compact failed");
            self.last_status.store(1, Relaxed);
        }
    }

    pub fn request_shutdown(&self, save: bool) {
        self.shutdown_save.store(save, Relaxed);
        self.want_shutdown.store(true, Relaxed);
        self.wake.notify_one();
    }

    pub fn take_shutdown(&self) -> bool {
        self.want_shutdown.swap(false, AcqRel)
    }

    pub fn shutdown_wants_save(&self) -> bool {
        self.shutdown_save.load(Relaxed)
    }

    pub fn bgsave_in_progress(&self) -> bool {
        self.busy.load(Relaxed)
    }

    pub fn changes(&self) -> u64 {
        self.changes.load(Relaxed)
    }

    pub fn last_save_unix(&self) -> u64 {
        self.last_save_unix.load(Relaxed)
    }

    pub fn last_duration_ms(&self) -> u64 {
        self.last_duration_ms.load(Relaxed)
    }

    pub fn last_status(&self) -> &'static str {
        match self.last_status.load(Relaxed) {
            0 => "ok",
            1 => "err",
            _ => "ok",
        }
    }

    pub fn loading(&self) -> bool {
        self.loading.load(Relaxed)
    }

    pub fn aof_enabled(&self) -> bool {
        self.appendonly.load(Relaxed)
    }

    pub fn has_write_error(&self) -> bool {
        self.aof_write_failed.load(Relaxed) || self.wal_handle().is_some_and(|w| w.has_io_error())
    }

    #[cfg(test)]
    pub(crate) fn set_write_error_for_test(&self, val: bool) {
        self.aof_write_failed.store(val, Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn close_wal_for_test(&self) {
        if let Some(wal) = self.wal_handle() {
            wal.close_writer_for_test();
        }
    }

    pub fn aof_last_write_status(&self) -> &'static str {
        if self.aof_open_error.load(Relaxed) || self.has_write_error() {
            "err"
        } else {
            "ok"
        }
    }

    pub fn initial_dir(&self) -> &Path {
        &self.initial_dir
    }

    pub fn aof_compact_on_save(&self) -> bool {
        self.aof_compact_on_save.load(Relaxed)
    }

    pub fn aof_size(&self) -> u64 {
        self.wal_handle().map(|w| w.current_size()).unwrap_or(0)
    }

    pub fn wal_pending(&self) -> u64 {
        self.wal_handle().map(|w| w.pending_bytes()).unwrap_or(0)
    }

    pub fn dir(&self) -> String {
        self.dir.read().display().to_string()
    }

    pub fn filename(&self) -> String {
        self.filename.read().clone()
    }

    pub fn save_spec(&self) -> String {
        self.save_rules
            .read()
            .iter()
            .map(|(secs, changes)| format!("{secs} {changes}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn fsync_name(&self) -> &'static str {
        AppendFsync::from_u8(self.fsync.load(Relaxed)).name()
    }

    pub fn set_dir(&self, dir: String) {
        *self.dir.write() = PathBuf::from(dir);
    }

    pub fn set_filename(&self, name: String) {
        *self.filename.write() = name;
    }

    pub fn set_save(&self, spec: &str) -> Result<(), String> {
        let rules = parse_save(spec)?;
        *self.save_rules.write() = rules;
        Ok(())
    }

    pub fn set_appendonly(&self, on: bool) -> Result<(), String> {
        if on {
            self.open_wal()?;
            self.aof_open_error.store(false, Relaxed);
            self.aof_write_failed.store(false, Relaxed);
        }
        self.appendonly.store(on, Relaxed);
        Ok(())
    }

    pub fn set_aof_compact_on_save(&self, on: bool) {
        self.aof_compact_on_save.store(on, Relaxed);
    }

    pub fn set_fsync(&self, mode: AppendFsync) {
        self.fsync.store(mode as u8, Relaxed);
        if let Some(wal) = self.wal_handle() {
            wal.set_mode(mode);
        }
    }

    pub fn save_rules(&self) -> Vec<(u64, u64)> {
        self.save_rules.read().clone()
    }

    pub fn maybe_autosave(&self) -> bool {
        let changes = self.changes();
        if changes == 0 || self.busy.load(Relaxed) {
            return false;
        }
        let elapsed = unix_secs().saturating_sub(self.last_save_unix());
        let due = self
            .save_rules
            .read()
            .iter()
            .any(|&(secs, need)| elapsed >= secs && changes >= need);
        if !due {
            return false;
        }
        self.request_bgsave().is_ok()
    }

    fn write_snapshot_locked(&self, db: &Db) -> Result<(), String> {
        let started = std::time::Instant::now();
        let epoch = self.epoch.fetch_add(1, AcqRel) + 1;
        let path = self.snapshot_path();
        if let Some(dir) = path.parent() {
            ensure_secure_dir(dir)?;
        }
        match snapshot::write_snapshot(db, &path, epoch) {
            Ok(report) => {
                tracing::debug!(
                    keys = report.keys,
                    bytes = report.bytes,
                    epoch,
                    "snapshot written"
                );
                self.changes.store(0, Relaxed);
                self.last_save_unix.store(unix_secs(), Relaxed);
                self.last_duration_ms
                    .store(started.elapsed().as_millis() as u64, Relaxed);
                self.last_status.store(0, Relaxed);
                Ok(())
            }
            Err(err) => {
                self.last_status.store(1, Relaxed);
                self.last_duration_ms
                    .store(started.elapsed().as_millis() as u64, Relaxed);
                Err(err)
            }
        }
    }

    fn wal_handle(&self) -> Option<Arc<wal::Wal>> {
        self.wal.read().as_ref().map(Arc::clone)
    }

    fn open_wal(&self) -> Result<(), String> {
        if self.wal.read().is_some() {
            return Ok(());
        }
        let mut slot = self.wal.write();
        if slot.is_some() {
            return Ok(());
        }
        match wal::Wal::open(
            self.wal_path(),
            AppendFsync::from_u8(self.fsync.load(Relaxed)),
        ) {
            Ok(wal) => {
                *slot = Some(Arc::new(wal));
                self.aof_open_error.store(false, Relaxed);
                self.aof_write_failed.store(false, Relaxed);
                Ok(())
            }
            Err(err) => {
                tracing::error!(%err, "failed to open wal");
                self.aof_open_error.store(true, Relaxed);
                Err(err)
            }
        }
    }

    fn snapshot_path(&self) -> PathBuf {
        self.dir.read().join(self.filename.read().as_str())
    }

    fn wal_path(&self) -> PathBuf {
        self.dir.read().join("appendonly.wal")
    }
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[cfg(unix)]
const fn o_nofollow_flag() -> i32 {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        0x0100
    }
    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "powerpc",
            target_arch = "powerpc64",
            target_arch = "m68k"
        )
    ))]
    {
        0x10000
    }
    #[cfg(all(
        target_os = "linux",
        not(any(
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "powerpc",
            target_arch = "powerpc64",
            target_arch = "m68k"
        ))
    ))]
    {
        0x20000
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
        target_os = "linux"
    )))]
    {
        0
    }
}

pub(crate) fn ensure_secure_dir(dir: &Path) -> Result<(), String> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) fn reject_symlink(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("refusing to follow symlink at {}", path.display()))
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn unique_tmp_path(target: &Path, tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Relaxed);
    let pid = std::process::id();
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("crab");
    target.with_file_name(format!(".{file_name}.{tag}.{pid}.{seq}.tmp"))
}

pub(crate) fn create_exclusive_temp(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

pub(crate) fn open_append_secure(path: &Path) -> Result<std::fs::File, String> {
    reject_symlink(path)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(o_nofollow_flag());
    }
    let file = opts.open(path).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let path_meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if path_meta.file_type().is_symlink() {
            return Err(format!("refusing to follow symlink at {}", path.display()));
        }
        let fd_meta = file.metadata().map_err(|e| e.to_string())?;
        if (path_meta.dev(), path_meta.ino()) != (fd_meta.dev(), fd_meta.ino()) {
            return Err(format!(
                "file replaced concurrently while opening {}",
                path.display()
            ));
        }
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    reject_symlink(path)?;
    Ok(file)
}

pub(crate) fn bounded_vec<T>(
    count: usize,
    remaining_bytes: usize,
    min_elem_wire_bytes: usize,
    label: &str,
) -> Result<Vec<T>, String> {
    let max_possible = remaining_bytes
        .checked_div(min_elem_wire_bytes)
        .unwrap_or(remaining_bytes);
    if count > max_possible {
        return Err(format!(
            "{label} element count {count} exceeds remaining payload ({remaining_bytes} bytes)"
        ));
    }
    let mut v = Vec::new();
    v.try_reserve(count)
        .map_err(|_| format!("allocation failed for {label}"))?;
    Ok(v)
}

pub fn parse_save(spec: &str) -> Result<Vec<(u64, u64)>, String> {
    let spec = spec.trim();
    if spec.is_empty() || spec.eq_ignore_ascii_case("\"\"") {
        return Ok(Vec::new());
    }
    let nums: Vec<&str> = spec.split_whitespace().collect();
    if !nums.len().is_multiple_of(2) {
        return Err("save rules must be pairs of seconds and changes".into());
    }
    let mut rules = Vec::with_capacity(nums.len() / 2);
    for pair in nums.chunks(2) {
        let secs: u64 = pair[0]
            .parse()
            .map_err(|_| format!("invalid save seconds '{}'", pair[0]))?;
        let changes: u64 = pair[1]
            .parse()
            .map_err(|_| format!("invalid save changes '{}'", pair[1]))?;
        rules.push((secs, changes));
    }
    Ok(rules)
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn snapshot_file(dir: &Path, filename: &str) -> PathBuf {
    dir.join(filename)
}
