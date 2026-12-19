//! Tiered Storage (RAM -> CrabPack -> Disk/NVMe): append-only CRC32C-verified spill segments.

use super::entry::Packed;
use crate::persistence::crc::Crc32c;
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const SPILL_MAGIC: &[u8; 4] = b"CSPL";
const FLAG_PACKED: u8 = 1;
/// Header layout: magic(4) + flags(1) + expire_at(8) + dict(4) + orig_len(4) + key_len(4) + stored_len(4) = 29.
const HEADER_LEN: usize = 29;
const CRC_LEN: usize = 4;
const SEGMENT_MAX_BYTES: u64 = 4 * 1024 * 1024;
const FRAGMENT_MIN_BYTES: u64 = 32 * 1024;
pub const SPILL_INDEX_OVERHEAD: usize = 64;
static SPILL_NAME_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub struct SpillStats {
    pub spilled_keys: AtomicU64,
    pub spilled_bytes: AtomicU64,
    pub disk_bytes: AtomicU64,
    pub spill_writes: AtomicU64,
    pub spill_reads: AtomicU64,
    pub promotions: AtomicU64,
    pub compactions: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SpillSnapshot {
    pub enabled: bool,
    pub spilled_keys: u64,
    pub spilled_bytes: u64,
    pub disk_bytes: u64,
    pub spill_writes: u64,
    pub spill_reads: u64,
    pub promotions: u64,
}

#[derive(Clone, Debug)]
pub struct SpillLoc {
    pub segment_id: u64,
    pub offset: u64,
    pub frame_bytes: u32,
    pub stored_len: u32,
    pub expire_at: u64,
    pub meta: u32,
    pub packed: Option<Packed>,
    pub generation: u64,
    pub index_mem: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct SpillWritten {
    pub segment_id: u64,
    pub offset: u64,
    pub frame_bytes: u32,
}

pub struct SpillRecord {
    pub expire_at: u64,
    pub packed: Option<Packed>,
    pub stored: Vec<u8>,
}

struct SegmentMeta {
    path: PathBuf,
    live_count: usize,
    total_bytes: u64,
    dead_bytes: u64,
}

struct SpillInner {
    next_seg_id: u64,
    active_id: Option<u64>,
    active_file: Option<File>,
    active_offset: u64,
    segments: HashMap<u64, SegmentMeta>,
}

pub struct SpillStore {
    dir: PathBuf,
    max_bytes: u64,
    min_size: usize,
    read_files: RwLock<HashMap<u64, Arc<File>>>,
    inner: Mutex<SpillInner>,
    pub stats: SpillStats,
}

impl Drop for SpillStore {
    fn drop(&mut self) {
        self.truncate_all();
    }
}

impl SpillStore {
    pub fn open(dir: impl AsRef<Path>, max_bytes: u64, min_size: usize) -> io::Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        crate::persistence::ensure_secure_dir(&dir).map_err(io::Error::other)?;
        cleanup_stale_files(&dir);
        Ok(Self {
            dir,
            max_bytes,
            min_size,
            read_files: RwLock::new(HashMap::new()),
            inner: Mutex::new(SpillInner {
                next_seg_id: 0,
                active_id: None,
                active_file: None,
                active_offset: 0,
                segments: HashMap::new(),
            }),
            stats: SpillStats::default(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn min_size(&self) -> usize {
        self.min_size
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    pub fn snapshot(&self) -> SpillSnapshot {
        SpillSnapshot {
            enabled: true,
            spilled_keys: self.stats.spilled_keys.load(Relaxed),
            spilled_bytes: self.stats.spilled_bytes.load(Relaxed),
            disk_bytes: self.stats.disk_bytes.load(Relaxed),
            spill_writes: self.stats.spill_writes.load(Relaxed),
            spill_reads: self.stats.spill_reads.load(Relaxed),
            promotions: self.stats.promotions.load(Relaxed),
        }
    }

    /// Writes `key` + `stored` bytes to the active append-only spill segment.
    /// Returns `Ok(None)` when the logical size is below `min_size` or when `--spill-max-bytes` would be exceeded.
    /// The logical size is `packed.original_len` for CrabPack entries and `stored.len()` otherwise, so whether a
    /// value spills does not depend on whether background compression shrank it first.
    pub fn write_record(
        &self,
        key: &[u8],
        stored: &[u8],
        expire_at: u64,
        packed: Option<Packed>,
    ) -> io::Result<Option<SpillWritten>> {
        let logical_len = packed.map_or(stored.len(), |p| p.original_len as usize);
        if logical_len < self.min_size {
            return Ok(None);
        }
        let frame_len = HEADER_LEN + key.len() + stored.len() + CRC_LEN;
        if frame_len > u32::MAX as usize {
            return Ok(None);
        }
        let mut buf = Vec::with_capacity(frame_len);
        buf.extend_from_slice(SPILL_MAGIC);
        buf.push(if packed.is_some() { FLAG_PACKED } else { 0 });
        buf.extend_from_slice(&expire_at.to_le_bytes());
        let (dict, orig) = packed.map_or((0, 0), |p| (p.dict, p.original_len));
        buf.extend_from_slice(&dict.to_le_bytes());
        buf.extend_from_slice(&orig.to_le_bytes());
        buf.extend_from_slice(&(key.len() as u32).to_le_bytes());
        buf.extend_from_slice(&(stored.len() as u32).to_le_bytes());
        buf.extend_from_slice(key);
        buf.extend_from_slice(stored);
        let mut crc = Crc32c::new();
        crc.update(&buf);
        buf.extend_from_slice(&crc.finish().to_le_bytes());

        let mut inner = self.inner.lock();
        if self.max_bytes > 0
            && self
                .stats
                .disk_bytes
                .load(Relaxed)
                .saturating_add(frame_len as u64)
                > self.max_bytes
        {
            return Ok(None);
        }

        let need_roll = match inner.active_id {
            None => true,
            Some(id) => {
                inner.active_offset.saturating_add(frame_len as u64) > SEGMENT_MAX_BYTES
                    || inner.segments.get(&id).is_some_and(|s| {
                        s.total_bytes >= FRAGMENT_MIN_BYTES && s.dead_bytes * 2 >= s.total_bytes
                    })
            }
        };
        if need_roll {
            inner.active_file = None;
            inner.active_id = None;
            inner.active_offset = 0;

            let seg_id = inner.next_seg_id;
            inner.next_seg_id += 1;
            let seq = SPILL_NAME_SEQ.fetch_add(1, Relaxed);
            let path = self.dir.join(format!(
                "spill-{seg_id:06}-{}-{seq}.dat",
                std::process::id()
            ));
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let wfile = opts.open(&path)?;
            crate::persistence::reject_symlink(&path).map_err(io::Error::other)?;
            let rfile = Arc::new(File::open(&path)?);
            self.read_files.write().insert(seg_id, rfile);
            inner.segments.insert(
                seg_id,
                SegmentMeta {
                    path,
                    live_count: 0,
                    total_bytes: 0,
                    dead_bytes: 0,
                },
            );
            inner.active_id = Some(seg_id);
            inner.active_file = Some(wfile);
            inner.active_offset = 0;
        }

        let seg_id = inner.active_id.expect("active segment opened");
        let offset = inner.active_offset;
        let file = inner.active_file.as_mut().expect("active file open");
        file.write_all(&buf)?;
        self.stats.disk_bytes.fetch_add(frame_len as u64, Relaxed);
        inner.active_offset += frame_len as u64;
        if let Some(seg) = inner.segments.get_mut(&seg_id) {
            seg.live_count += 1;
            seg.total_bytes += frame_len as u64;
        }
        drop(inner);

        self.stats.spilled_keys.fetch_add(1, Relaxed);
        self.stats
            .spilled_bytes
            .fetch_add(stored.len() as u64, Relaxed);
        self.stats.spill_writes.fetch_add(1, Relaxed);

        Ok(Some(SpillWritten {
            segment_id: seg_id,
            offset,
            frame_bytes: frame_len as u32,
        }))
    }

    pub fn read_record(&self, loc: &SpillLoc, expected_key: &[u8]) -> Result<SpillRecord, String> {
        let file = {
            let guard = self.read_files.read();
            guard
                .get(&loc.segment_id)
                .cloned()
                .ok_or_else(|| format!("missing spill segment {}", loc.segment_id))?
        };
        let frame_len = loc.frame_bytes as usize;
        let mut buf = vec![0u8; frame_len];
        read_exact_at(&file, loc.offset, &mut buf).map_err(|e| format!("spill read error: {e}"))?;

        if buf.len() < HEADER_LEN + CRC_LEN || &buf[..4] != SPILL_MAGIC {
            return Err("spill record corrupt magic".into());
        }
        let body = &buf[..buf.len() - CRC_LEN];
        let expected_crc = u32::from_le_bytes(buf[buf.len() - CRC_LEN..].try_into().unwrap());
        let mut crc = Crc32c::new();
        crc.update(body);
        if crc.finish() != expected_crc {
            return Err("spill record checksum mismatch".into());
        }
        let flags = buf[4];
        let expire_at = u64::from_le_bytes(buf[5..13].try_into().unwrap());
        let dict = u32::from_le_bytes(buf[13..17].try_into().unwrap());
        let orig_len = u32::from_le_bytes(buf[17..21].try_into().unwrap());
        let klen = u32::from_le_bytes(buf[21..25].try_into().unwrap()) as usize;
        let slen = u32::from_le_bytes(buf[25..29].try_into().unwrap()) as usize;
        if HEADER_LEN + klen + slen + CRC_LEN != buf.len() {
            return Err("spill record length mismatch".into());
        }
        let key_slice = &buf[HEADER_LEN..HEADER_LEN + klen];
        if key_slice != expected_key {
            return Err("spill record key mismatch".into());
        }
        let stored = buf[HEADER_LEN + klen..HEADER_LEN + klen + slen].to_vec();
        let packed = if (flags & FLAG_PACKED) != 0 {
            Some(Packed {
                dict,
                original_len: orig_len,
            })
        } else {
            None
        };
        self.stats.spill_reads.fetch_add(1, Relaxed);
        Ok(SpillRecord {
            expire_at,
            packed,
            stored,
        })
    }

    /// Marks one spilled entry dead and immediately deletes empty segments from disk.
    pub fn on_remove(&self, segment_id: u64, stored_len: u32, frame_bytes: u32) {
        sub_sat(&self.stats.spilled_keys, 1);
        sub_sat(&self.stats.spilled_bytes, u64::from(stored_len));

        let mut remove_path: Option<PathBuf> = None;
        let mut removed_disk = 0u64;
        {
            let mut inner = self.inner.lock();
            let is_active = inner.active_id == Some(segment_id);
            let mut should_remove = false;
            let mut retire_active = false;
            if let Some(seg) = inner.segments.get_mut(&segment_id) {
                seg.live_count = seg.live_count.saturating_sub(1);
                seg.dead_bytes = seg.dead_bytes.saturating_add(u64::from(frame_bytes));
                if seg.live_count == 0 {
                    should_remove = true;
                } else if is_active
                    && seg.total_bytes >= FRAGMENT_MIN_BYTES
                    && seg.dead_bytes * 2 >= seg.total_bytes
                {
                    retire_active = true;
                }
            }
            if should_remove {
                if is_active {
                    inner.active_file = None;
                    inner.active_id = None;
                    inner.active_offset = 0;
                }
                if let Some(seg) = inner.segments.remove(&segment_id) {
                    removed_disk = seg.total_bytes;
                    remove_path = Some(seg.path);
                }
            } else if retire_active {
                inner.active_file = None;
                inner.active_id = None;
                inner.active_offset = 0;
            }
        }
        if let Some(path) = remove_path {
            self.read_files.write().remove(&segment_id);
            let _ = fs::remove_file(path);
            sub_sat(&self.stats.disk_bytes, removed_disk);
        }
    }

    /// Reaps any closed empty segments and returns one closed fragmented segment id to compact.
    pub fn next_fragmented_segment(&self) -> Option<u64> {
        let mut dead_paths = Vec::new();
        let mut dead_ids = Vec::new();
        let mut reclaimed_disk = 0u64;
        let mut candidate = None;

        {
            let mut inner = self.inner.lock();
            let active_id = inner.active_id;
            for (&id, seg) in &inner.segments {
                if Some(id) == active_id {
                    continue;
                }
                if seg.live_count == 0 {
                    dead_ids.push(id);
                    reclaimed_disk += seg.total_bytes;
                } else if candidate.is_none()
                    && seg.total_bytes >= FRAGMENT_MIN_BYTES
                    && seg.dead_bytes * 2 >= seg.total_bytes
                {
                    candidate = Some(id);
                }
            }
            for id in &dead_ids {
                if let Some(seg) = inner.segments.remove(id) {
                    dead_paths.push(seg.path);
                }
            }
        }

        if !dead_ids.is_empty() {
            let mut rf = self.read_files.write();
            for id in dead_ids {
                rf.remove(&id);
            }
            for path in dead_paths {
                let _ = fs::remove_file(path);
            }
            sub_sat(&self.stats.disk_bytes, reclaimed_disk);
        }
        candidate
    }

    pub fn truncate_all(&self) {
        let paths: Vec<PathBuf> = {
            let mut inner = self.inner.lock();
            inner.active_file = None;
            inner.active_id = None;
            inner.active_offset = 0;
            self.read_files.write().clear();
            inner.segments.drain().map(|(_, s)| s.path).collect()
        };
        for p in paths {
            let _ = fs::remove_file(p);
        }
        cleanup_stale_files(&self.dir);
        self.stats.spilled_keys.store(0, Relaxed);
        self.stats.spilled_bytes.store(0, Relaxed);
        self.stats.disk_bytes.store(0, Relaxed);
    }
}

fn sub_sat(atom: &AtomicU64, delta: u64) {
    let mut cur = atom.load(Relaxed);
    loop {
        let next = cur.saturating_sub(delta);
        match atom.compare_exchange_weak(cur, next, Relaxed, Relaxed) {
            Ok(_) => break,
            Err(actual) => cur = actual,
        }
    }
}

fn cleanup_stale_files(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let name = entry.file_name();
        let s = name.to_string_lossy();
        if s.starts_with("spill-") && s.ends_with(".dat") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(unix)]
fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(buf, offset)
}

#[cfg(not(unix))]
fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut clone = file.try_clone()?;
    clone.seek(SeekFrom::Start(offset))?;
    clone.read_exact(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "crabcache-spill-unit-{name}-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let _ = fs::create_dir_all(&d);
        d
    }

    #[test]
    fn write_read_and_crc_verification() {
        let dir = tmp_dir("rw");
        let store = SpillStore::open(&dir, 0, 64).unwrap();
        let val = vec![b'a'; 512];
        let written = store
            .write_record(b"k:1", &val, 999_000, Some(Packed::lz4(1024)))
            .unwrap()
            .unwrap();
        let loc = SpillLoc {
            segment_id: written.segment_id,
            offset: written.offset,
            frame_bytes: written.frame_bytes,
            stored_len: val.len() as u32,
            expire_at: 999_000,
            meta: 1,
            packed: Some(Packed::lz4(1024)),
            generation: 0,
            index_mem: SPILL_INDEX_OVERHEAD + 3,
        };
        let rec = store.read_record(&loc, b"k:1").unwrap();
        assert_eq!(rec.expire_at, 999_000);
        assert_eq!(rec.packed, Some(Packed::lz4(1024)));
        assert_eq!(rec.stored, val);

        // Removing the only key on the active segment deletes the file immediately.
        store.on_remove(loc.segment_id, loc.stored_len, loc.frame_bytes);
        assert_eq!(store.stats.disk_bytes.load(Relaxed), 0);
        assert_eq!(store.stats.spilled_keys.load(Relaxed), 0);
        drop(store);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn min_size_uses_logical_size_for_packed_entries() {
        let dir = tmp_dir("packed-min");
        let store = SpillStore::open(&dir, 0, 128).unwrap();
        // A highly compressible 1 KB value stored as 13 bytes must still be eligible: whether it
        // spills must not depend on whether background compression got to it first.
        let packed = Packed::lz4(1024);
        let w = store
            .write_record(b"doc:packed", &[7u8; 13], 0, Some(packed))
            .unwrap();
        assert!(
            w.is_some(),
            "packed entry with original_len >= min_size must spill"
        );
        // A packed entry whose logical size is below min_size stays ineligible.
        let small = store
            .write_record(b"doc:small", &[7u8; 13], 0, Some(Packed::lz4(64)))
            .unwrap();
        assert!(small.is_none());
        // Plain entries keep using the stored length.
        assert!(
            store
                .write_record(b"plain", &[7u8; 13], 0, None)
                .unwrap()
                .is_none()
        );
        drop(store);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enforces_min_size_and_max_bytes() {
        let dir = tmp_dir("limits");
        let store = SpillStore::open(&dir, 700, 128).unwrap();
        assert!(
            store
                .write_record(b"small", b"tiny", 0, None)
                .unwrap()
                .is_none()
        );
        let w1 = store.write_record(b"big:1", &[b'x'; 400], 0, None).unwrap();
        assert!(w1.is_some());
        let w2 = store.write_record(b"big:2", &[b'y'; 400], 0, None).unwrap();
        assert!(w2.is_none(), "exceeds spill_max_bytes=700");
        drop(store);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_writes_never_exceed_max_bytes_and_use_0600_perms() {
        let dir = tmp_dir("concurrent-quota");
        let max_bytes = 2500u64;
        let store = Arc::new(SpillStore::open(&dir, max_bytes, 128).unwrap());
        let mut handles = Vec::new();
        for t in 0..8usize {
            let s = Arc::clone(&store);
            handles.push(std::thread::spawn(move || {
                for i in 0..20usize {
                    let key = format!("k:{t}:{i}");
                    let val = vec![b'z'; 300];
                    let _ = s.write_record(key.as_bytes(), &val, 0, None).unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let snap = store.snapshot();
        assert!(
            snap.disk_bytes <= max_bytes,
            "disk_bytes {} exceeded max_bytes {max_bytes}",
            snap.disk_bytes
        );
        assert!(snap.disk_bytes > 0);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for entry in fs::read_dir(&dir).unwrap().flatten() {
                if entry.file_name().to_string_lossy().ends_with(".dat") {
                    let mode = fs::metadata(entry.path()).unwrap().permissions().mode() & 0o777;
                    assert_eq!(mode, 0o600);
                }
            }
        }

        drop(store);
        let _ = fs::remove_dir_all(&dir);
    }
}
