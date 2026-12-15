//! Forkless point-in-time snapshot (`.crab` v2, still reads v1).
//!
//! There is no `fork()`. While a save is active each shard remembers keys it has already
//! published. A mutation of a key that is not yet published sends the previous image through the
//! same channel the scanner uses, so the file is the keyspace as of the epoch bump. Keys created
//! after that bump are marked seen and omitted. The file is written to `name.tmp.<pid>`,
//! `fsync`ed, then renamed into place, and the parent directory is `fsync`ed.

use super::crc::Crc32c;
use super::{bounded_vec, create_exclusive_temp, reject_symlink, unique_tmp_path};
use crate::store::compress::{MAX_PACKED_ORIGINAL_LEN, StoredDict};
use crate::store::entry::{MAX_KEY_LEN, Packed};
use crate::store::{Db, Entry, ObjAccess, SnapEntry, SnapKind, StreamGroupSnap, StreamSnap};
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAGIC: &[u8; 8] = b"CRABSNAP";
const VERSION: u16 = 3;
const VERSION_V2: u16 = 2;
const VERSION_V1: u16 = 1;

pub struct SaveReport {
    pub keys: u64,
    pub bytes: u64,
    pub epoch: u64,
    pub duration: Duration,
}

struct DisarmGuard<'a>(&'a Db);

impl Drop for DisarmGuard<'_> {
    fn drop(&mut self) {
        self.0.disarm_snapshot();
    }
}

pub fn write_snapshot(db: &Db, final_path: &Path, epoch: u64) -> Result<SaveReport, String> {
    let started = Instant::now();
    let at_ms = db.clock().ms;
    let unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let tmp = tmp_path(final_path);
    let (tx, rx) = mpsc::channel::<SnapEntry>();
    // Arm before copying dictionaries so a dict trained in this window cannot be referenced by an
    // entry that the scan publishes. The guard disarms on every return, including panic.
    db.arm_snapshot(tx);
    let guard = DisarmGuard(db);
    let dicts = db.codec.dict_images();
    let prefixes = db.prefixes.generation_snapshot();
    let path = final_path.to_path_buf();
    let tmp_for_writer = tmp.clone();
    let writer = std::thread::Builder::new()
        .name("crabcache-snapshot".into())
        .spawn(move || {
            write_file(
                tmp_for_writer,
                path,
                epoch,
                unix_ms,
                at_ms,
                dicts,
                prefixes,
                rx,
            )
        })
        .map_err(|e| e.to_string())?;
    export_all_shards(db, at_ms);
    drop(guard);
    let report = writer
        .join()
        .map_err(|_| "snapshot thread panicked".to_string())?;
    let mut report = report?;
    report.duration = started.elapsed();
    report.epoch = epoch;
    Ok(report)
}

/// Generates a forkless `.crab` snapshot directly in memory for replication full sync.
/// `arm` must arm `db` with `tx` (e.g. under a replication fence so the cut offset is exact).
pub fn write_snapshot_bytes(
    db: &Db,
    epoch: u64,
    arm: impl FnOnce(&Db, mpsc::Sender<SnapEntry>),
) -> Result<Vec<u8>, String> {
    let at_ms = db.clock().ms;
    let unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let (tx, rx) = mpsc::channel::<SnapEntry>();
    arm(db, tx);
    let guard = DisarmGuard(db);
    let dicts = db.codec.dict_images();
    let prefixes = db.prefixes.generation_snapshot();
    let writer = std::thread::Builder::new()
        .name("crabcache-repl-snap".into())
        .spawn(move || -> Result<Vec<u8>, String> {
            let mut out = Vec::with_capacity(64 * 1024);
            write_stream(&mut out, epoch, unix_ms, at_ms, dicts, prefixes, rx)?;
            Ok(out)
        })
        .map_err(|e| e.to_string())?;
    export_all_shards(db, at_ms);
    drop(guard);
    writer
        .join()
        .map_err(|_| "replication snapshot thread panicked".to_string())?
}

fn export_all_shards(db: &Db, at_ms: u64) {
    loop {
        let mut published = 0;
        for shard in 0..db.shard_count() {
            published += db.snap_export(shard, 64, at_ms);
        }
        if published == 0 {
            break;
        }
    }
}

pub fn load_snapshot(db: &Db, path: &Path) -> Result<u64, String> {
    reject_symlink(path)?;
    let mut file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    load_snapshot_bytes(db, &bytes).map_err(|e| format!("{} ({})", e, path.display()))
}

/// Full pre-flush structural validation (CRC32C, magic, version, dictionaries, prefixes, and every
/// record/footer) without mutating `db`.
pub(crate) fn validate_snapshot_full(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 8 + 2 + 2 + 8 + 8 + 4 + 8 + 4 {
        return Err("snapshot is truncated".into());
    }
    let (body, crc_bytes) = bytes.split_at(bytes.len() - 4);
    let expected = u32::from_le_bytes(crc_bytes.try_into().unwrap());
    let mut crc = Crc32c::new();
    crc.update(body);
    if crc.finish() != expected {
        return Err("snapshot checksum mismatch".into());
    }
    parse_into(None, body).map(|_| ())
}

pub fn load_snapshot_bytes(db: &Db, bytes: &[u8]) -> Result<u64, String> {
    if bytes.len() < 8 + 2 + 2 + 8 + 8 + 4 + 8 + 4 {
        return Err("snapshot is truncated".into());
    }
    let (body, crc_bytes) = bytes.split_at(bytes.len() - 4);
    let expected = u32::from_le_bytes(crc_bytes.try_into().unwrap());
    let mut crc = Crc32c::new();
    crc.update(body);
    if crc.finish() != expected {
        return Err("snapshot checksum mismatch".into());
    }
    parse_into(Some(db), body)
}

fn parse_into(db: Option<&Db>, mut buf: &[u8]) -> Result<u64, String> {
    if buf.len() < 8 || &buf[..8] != MAGIC {
        return Err("snapshot magic is not CRABSNAP".into());
    }
    buf = &buf[8..];
    let version = take_u16(&mut buf)?;
    if version != VERSION && version != VERSION_V2 && version != VERSION_V1 {
        return Err(format!("unsupported snapshot version {version}"));
    }
    let _flags = take_u16(&mut buf)?;
    let _unix_ms = take_u64(&mut buf)?;
    let epoch = take_u64(&mut buf)?;
    let dicts = take_u32(&mut buf)? as usize;
    let mut images = bounded_vec(dicts, buf.len(), 29, "snapshot dicts")?;
    for _ in 0..dicts {
        let id = take_u32(&mut buf)?;
        let version = take_u32(&mut buf)?;
        let level = take_i32(&mut buf)?;
        let retired = take_u8(&mut buf)? != 0;
        let ratio_bits = take_u64(&mut buf)?;
        let prefix = take_bytes(&mut buf)?;
        let raw = take_bytes(&mut buf)?;
        images.push(StoredDict {
            id,
            version,
            level,
            retired,
            trained_ratio: f64::from_bits(ratio_bits),
            prefix,
            raw,
        });
    }
    if let Some(db) = db {
        db.codec.restore_dicts(images)?;
    } else {
        crate::store::compress::validate_stored_dicts(&images)?;
    }
    if version >= VERSION {
        let count = take_u32(&mut buf)? as usize;
        let mut gens = bounded_vec(count, buf.len(), 12, "snapshot generations")?;
        for _ in 0..count {
            let name = take_bytes(&mut buf)?;
            let gen_id = take_u64(&mut buf)?;
            gens.push((name, gen_id));
        }
        if let Some(db) = db {
            db.prefixes.restore_generations(&gens);
        }
    }
    let now = db.map_or(0, |d| d.clock().ms);
    let mut keys = 0u64;
    let mut seen_entries = 0u64;
    loop {
        let tag = take_u8(&mut buf)?;
        if tag == 0 {
            break;
        }
        if tag == 6 {
            let key = take_key(&mut buf)?;
            let expire_at = take_u64(&mut buf)?;
            let meta = take_u32(&mut buf)?;
            let snap = read_stream_snap(&mut buf)?;
            seen_entries += 1;
            let Some(db) = db else {
                continue;
            };
            if expire_at != 0 && expire_at <= now {
                continue;
            }
            let hash = db.hash(&key);
            let clock = db.clock();
            let mut guard = db.lock(db.shard_index(hash));
            let access = ObjAccess {
                now_ms: 0,
                meta,
                policy: guard.policy(),
                clock,
                create: true,
            };
            let _ = guard.with_stream(hash, &key, access, |obj| {
                obj.restore_stream(&snap);
                obj.expire_at = expire_at;
            });
            keys += 1;
            continue;
        }
        if matches!(tag, 2..=5) {
            let key = take_key(&mut buf)?;
            let expire_at = take_u64(&mut buf)?;
            let meta = take_u32(&mut buf)?;
            let n = take_u32(&mut buf)? as usize;
            let min_elem = match tag {
                2 => 16,
                3 => 12,
                _ => 4,
            };
            if n > buf.len() / min_elem {
                return Err(format!(
                    "snapshot collection count {n} exceeds remaining payload ({} bytes)",
                    buf.len()
                ));
            }
            seen_entries += 1;
            if db.is_none() || (expire_at != 0 && expire_at <= now) {
                for _ in 0..n {
                    if tag == 2 {
                        let _ = take_bytes(&mut buf)?;
                        let _ = take_bytes(&mut buf)?;
                        let _ = take_u64(&mut buf)?;
                    } else if tag == 3 {
                        let _ = take_bytes(&mut buf)?;
                        let _ = take_u64(&mut buf)?;
                    } else {
                        let _ = take_bytes(&mut buf)?;
                    }
                }
                continue;
            }
            let db = db.unwrap();
            let hash = db.hash(&key);
            let clock = db.clock();
            let mut guard = db.lock(db.shard_index(hash));
            let access = ObjAccess {
                now_ms: 0,
                meta,
                policy: guard.policy(),
                clock,
                create: true,
            };
            match tag {
                2 => {
                    let mut fields = bounded_vec(n, buf.len(), 16, "snapshot hash fields")?;
                    for _ in 0..n {
                        let name = take_bytes(&mut buf)?;
                        let value = take_bytes(&mut buf)?;
                        let field_expire = take_u64(&mut buf)?;
                        if field_expire == 0 || field_expire > now {
                            fields.push((name, value, field_expire));
                        }
                    }
                    let _ = guard.with_hash(hash, &key, access, |obj| {
                        for (name, value, field_expire) in &fields {
                            obj.restore_field(name, value, *field_expire);
                        }
                        obj.expire_at = expire_at;
                    });
                }
                3 => {
                    let mut members = bounded_vec(n, buf.len(), 12, "snapshot zset members")?;
                    for _ in 0..n {
                        let member = take_bytes(&mut buf)?;
                        let bits = take_u64(&mut buf)?;
                        members.push((member, bits));
                    }
                    let _ = guard.with_zset(hash, &key, access, |obj| {
                        for (member, bits) in &members {
                            obj.restore_member(member, *bits);
                        }
                        obj.expire_at = expire_at;
                    });
                }
                4 => {
                    let mut elements = bounded_vec(n, buf.len(), 4, "snapshot list elements")?;
                    for _ in 0..n {
                        elements.push(take_bytes(&mut buf)?);
                    }
                    let _ = guard.with_list(hash, &key, access, |obj| {
                        obj.restore_list(&elements);
                        obj.expire_at = expire_at;
                    });
                }
                _ => {
                    let mut members = bounded_vec(n, buf.len(), 4, "snapshot set members")?;
                    for _ in 0..n {
                        members.push(take_bytes(&mut buf)?);
                    }
                    let _ = guard.with_set(hash, &key, access, |obj| {
                        obj.restore_set(&members);
                        obj.expire_at = expire_at;
                    });
                }
            }
            keys += 1;
            continue;
        }
        if tag != 1 {
            return Err(format!("snapshot unknown entry tag {tag}"));
        }
        let key = take_key(&mut buf)?;
        let expire_at = take_u64(&mut buf)?;
        let meta = take_u32(&mut buf)?;
        let packed_flag = take_u8(&mut buf)?;
        let packed = if packed_flag == 1 {
            let dict = take_u32(&mut buf)?;
            let original_len = take_u32(&mut buf)?;
            if original_len as usize > MAX_PACKED_ORIGINAL_LEN {
                return Err(format!(
                    "snapshot packed original_len {original_len} exceeds maximum"
                ));
            }
            Some(Packed { dict, original_len })
        } else if packed_flag == 0 {
            None
        } else {
            return Err(format!("snapshot bad packed flag {packed_flag}"));
        };
        let stored = take_bytes(&mut buf)?;
        if stored.len() > u32::MAX as usize {
            return Err("snapshot stored value exceeds maximum".into());
        }
        seen_entries += 1;
        let Some(db) = db else {
            continue;
        };
        if expire_at != 0 && expire_at <= now {
            continue;
        }
        let entry = match packed {
            Some(p) => Entry::new_packed(&key, &stored, expire_at, meta, p),
            None => Entry::new(&key, &stored, expire_at, meta),
        };
        let hash = db.hash(&key);
        let mut guard = db.lock(db.shard_index(hash));
        guard.insert(hash, entry, db.clock().secs);
        keys += 1;
    }
    let footer_keys = take_u64(&mut buf)?;
    if seen_entries != footer_keys {
        return Err(format!(
            "snapshot key count {seen_entries} does not match footer {footer_keys}"
        ));
    }
    if !buf.is_empty() {
        return Err("snapshot has trailing bytes".into());
    }
    let _ = keys;
    Ok(epoch)
}

#[allow(clippy::too_many_arguments)]
fn write_file(
    tmp: PathBuf,
    final_path: PathBuf,
    epoch: u64,
    unix_ms: u64,
    at_ms: u64,
    dicts: Vec<StoredDict>,
    prefixes: Vec<(Vec<u8>, u64)>,
    rx: mpsc::Receiver<SnapEntry>,
) -> Result<SaveReport, String> {
    let file = create_exclusive_temp(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
    let res = (|| {
        let mut file = BufWriter::with_capacity(256 * 1024, file);
        let keys = write_stream(&mut file, epoch, unix_ms, at_ms, dicts, prefixes, rx)?;
        file.flush().map_err(|e| e.to_string())?;
        let file = file.into_inner().map_err(|e| e.error().to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        std::fs::rename(&tmp, &final_path).map_err(|e| format!("rename snapshot: {e}"))?;
        if let Some(dir) = final_path.parent()
            && !dir.as_os_str().is_empty()
            && let Ok(dir_file) = File::open(dir)
        {
            let _ = dir_file.sync_all();
        }
        let bytes = std::fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
        Ok(SaveReport {
            keys,
            bytes,
            epoch,
            duration: Duration::ZERO,
        })
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

fn write_stream<W: Write>(
    out: &mut W,
    epoch: u64,
    unix_ms: u64,
    at_ms: u64,
    dicts: Vec<StoredDict>,
    prefixes: Vec<(Vec<u8>, u64)>,
    rx: mpsc::Receiver<SnapEntry>,
) -> Result<u64, String> {
    let mut crc = Crc32c::new();
    let write = |out: &mut W, crc: &mut Crc32c, bytes: &[u8]| -> Result<(), String> {
        out.write_all(bytes).map_err(|e| e.to_string())?;
        crc.update(bytes);
        Ok(())
    };
    write(out, &mut crc, MAGIC)?;
    write(out, &mut crc, &VERSION.to_le_bytes())?;
    write(out, &mut crc, &0u16.to_le_bytes())?;
    write(out, &mut crc, &unix_ms.to_le_bytes())?;
    write(out, &mut crc, &epoch.to_le_bytes())?;
    write(out, &mut crc, &(dicts.len() as u32).to_le_bytes())?;
    for dict in &dicts {
        write(out, &mut crc, &dict.id.to_le_bytes())?;
        write(out, &mut crc, &dict.version.to_le_bytes())?;
        write(out, &mut crc, &dict.level.to_le_bytes())?;
        write(out, &mut crc, &[u8::from(dict.retired)])?;
        write(out, &mut crc, &dict.trained_ratio.to_bits().to_le_bytes())?;
        put_bytes(out, &mut crc, &dict.prefix)?;
        put_bytes(out, &mut crc, &dict.raw)?;
    }
    write(out, &mut crc, &(prefixes.len() as u32).to_le_bytes())?;
    for (name, gen_id) in &prefixes {
        put_bytes(out, &mut crc, name)?;
        write(out, &mut crc, &gen_id.to_le_bytes())?;
    }
    let mut keys = 0u64;
    for entry in rx {
        if entry.expire_at != 0 && entry.expire_at <= at_ms {
            continue;
        }
        match &entry.kind {
            SnapKind::Hash(fields) => {
                let live: Vec<_> = fields
                    .iter()
                    .filter(|(_, _, expire)| *expire == 0 || *expire > at_ms)
                    .collect();
                if live.is_empty() {
                    continue;
                }
                write(out, &mut crc, &[2])?;
                put_bytes(out, &mut crc, &entry.key)?;
                write(out, &mut crc, &entry.expire_at.to_le_bytes())?;
                write(out, &mut crc, &entry.meta.to_le_bytes())?;
                write(out, &mut crc, &(live.len() as u32).to_le_bytes())?;
                for (name, value, expire) in live {
                    put_bytes(out, &mut crc, name)?;
                    put_bytes(out, &mut crc, value)?;
                    write(out, &mut crc, &expire.to_le_bytes())?;
                }
                keys += 1;
                continue;
            }
            SnapKind::ZSet(members) => {
                write(out, &mut crc, &[3])?;
                put_bytes(out, &mut crc, &entry.key)?;
                write(out, &mut crc, &entry.expire_at.to_le_bytes())?;
                write(out, &mut crc, &entry.meta.to_le_bytes())?;
                write(out, &mut crc, &(members.len() as u32).to_le_bytes())?;
                for (member, bits) in members {
                    put_bytes(out, &mut crc, member)?;
                    write(out, &mut crc, &bits.to_le_bytes())?;
                }
                keys += 1;
                continue;
            }
            SnapKind::List(elements) => {
                if elements.is_empty() {
                    continue;
                }
                write(out, &mut crc, &[4])?;
                put_bytes(out, &mut crc, &entry.key)?;
                write(out, &mut crc, &entry.expire_at.to_le_bytes())?;
                write(out, &mut crc, &entry.meta.to_le_bytes())?;
                write(out, &mut crc, &(elements.len() as u32).to_le_bytes())?;
                for elem in elements {
                    put_bytes(out, &mut crc, elem)?;
                }
                keys += 1;
                continue;
            }
            SnapKind::Set(members) => {
                if members.is_empty() {
                    continue;
                }
                write(out, &mut crc, &[5])?;
                put_bytes(out, &mut crc, &entry.key)?;
                write(out, &mut crc, &entry.expire_at.to_le_bytes())?;
                write(out, &mut crc, &entry.meta.to_le_bytes())?;
                write(out, &mut crc, &(members.len() as u32).to_le_bytes())?;
                for member in members {
                    put_bytes(out, &mut crc, member)?;
                }
                keys += 1;
                continue;
            }
            SnapKind::Stream(snap) => {
                write(out, &mut crc, &[6])?;
                put_bytes(out, &mut crc, &entry.key)?;
                write(out, &mut crc, &entry.expire_at.to_le_bytes())?;
                write(out, &mut crc, &entry.meta.to_le_bytes())?;
                write_stream_snap(out, &mut crc, snap)?;
                keys += 1;
                continue;
            }
            SnapKind::String => {}
        }
        write(out, &mut crc, &[1])?;
        put_bytes(out, &mut crc, &entry.key)?;
        write(out, &mut crc, &entry.expire_at.to_le_bytes())?;
        write(out, &mut crc, &entry.meta.to_le_bytes())?;
        if let Some(packed) = entry.packed {
            write(out, &mut crc, &[1])?;
            write(out, &mut crc, &packed.dict.to_le_bytes())?;
            write(out, &mut crc, &packed.original_len.to_le_bytes())?;
        } else {
            write(out, &mut crc, &[0])?;
        }
        put_bytes(out, &mut crc, &entry.stored)?;
        keys += 1;
    }
    write(out, &mut crc, &[0])?;
    write(out, &mut crc, &keys.to_le_bytes())?;
    let sum = crc.finish();
    out.write_all(&sum.to_le_bytes())
        .map_err(|e| e.to_string())?;
    Ok(keys)
}

fn put_bytes(file: &mut impl Write, crc: &mut Crc32c, bytes: &[u8]) -> Result<(), String> {
    file.write_all(&(bytes.len() as u32).to_le_bytes())
        .map_err(|e| e.to_string())?;
    crc.update(&(bytes.len() as u32).to_le_bytes());
    file.write_all(bytes).map_err(|e| e.to_string())?;
    crc.update(bytes);
    Ok(())
}

fn tmp_path(final_path: &Path) -> PathBuf {
    unique_tmp_path(final_path, "snap")
}

fn take_u8(buf: &mut &[u8]) -> Result<u8, String> {
    let b = *buf.first().ok_or("snapshot truncated")?;
    *buf = &buf[1..];
    Ok(b)
}

fn take_u16(buf: &mut &[u8]) -> Result<u16, String> {
    if buf.len() < 2 {
        return Err("snapshot truncated".into());
    }
    let n = u16::from_le_bytes(buf[..2].try_into().unwrap());
    *buf = &buf[2..];
    Ok(n)
}

fn take_u32(buf: &mut &[u8]) -> Result<u32, String> {
    if buf.len() < 4 {
        return Err("snapshot truncated".into());
    }
    let n = u32::from_le_bytes(buf[..4].try_into().unwrap());
    *buf = &buf[4..];
    Ok(n)
}

fn take_i32(buf: &mut &[u8]) -> Result<i32, String> {
    Ok(take_u32(buf)? as i32)
}

fn take_u64(buf: &mut &[u8]) -> Result<u64, String> {
    if buf.len() < 8 {
        return Err("snapshot truncated".into());
    }
    let n = u64::from_le_bytes(buf[..8].try_into().unwrap());
    *buf = &buf[8..];
    Ok(n)
}

fn take_bytes(buf: &mut &[u8]) -> Result<Vec<u8>, String> {
    let n = take_u32(buf)? as usize;
    if buf.len() < n {
        return Err("snapshot truncated".into());
    }
    let out = buf[..n].to_vec();
    *buf = &buf[n..];
    Ok(out)
}

fn take_key(buf: &mut &[u8]) -> Result<Vec<u8>, String> {
    let n = take_u32(buf)? as usize;
    if n > MAX_KEY_LEN {
        return Err(format!("snapshot key length {n} exceeds maximum"));
    }
    if buf.len() < n {
        return Err("snapshot truncated".into());
    }
    let out = buf[..n].to_vec();
    *buf = &buf[n..];
    Ok(out)
}

fn put_u32(file: &mut impl Write, crc: &mut Crc32c, v: u32) -> Result<(), String> {
    let bytes = v.to_le_bytes();
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    crc.update(&bytes);
    Ok(())
}

fn put_u64(file: &mut impl Write, crc: &mut Crc32c, v: u64) -> Result<(), String> {
    let bytes = v.to_le_bytes();
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    crc.update(&bytes);
    Ok(())
}

fn write_stream_snap(
    file: &mut impl Write,
    crc: &mut Crc32c,
    snap: &StreamSnap,
) -> Result<(), String> {
    put_u64(file, crc, snap.last_generated_id.0)?;
    put_u64(file, crc, snap.last_generated_id.1)?;
    put_u64(file, crc, snap.max_deleted_entry_id.0)?;
    put_u64(file, crc, snap.max_deleted_entry_id.1)?;
    put_u64(file, crc, snap.recorded_first_entry_id.0)?;
    put_u64(file, crc, snap.recorded_first_entry_id.1)?;
    put_u64(file, crc, snap.entries_added)?;
    put_u32(file, crc, snap.entries.len() as u32)?;
    for (id, fields) in &snap.entries {
        put_u64(file, crc, id.0)?;
        put_u64(file, crc, id.1)?;
        put_u32(file, crc, fields.len() as u32)?;
        for (f, v) in fields {
            put_bytes(file, crc, f)?;
            put_bytes(file, crc, v)?;
        }
    }
    put_u32(file, crc, snap.groups.len() as u32)?;
    for g in &snap.groups {
        put_bytes(file, crc, &g.name)?;
        put_u64(file, crc, g.last_delivered_id.0)?;
        put_u64(file, crc, g.last_delivered_id.1)?;
        put_u64(file, crc, g.entries_read)?;
        put_u32(file, crc, g.consumers.len() as u32)?;
        for (cname, seen, active) in &g.consumers {
            put_bytes(file, crc, cname)?;
            put_u64(file, crc, *seen)?;
            put_u64(file, crc, *active)?;
        }
        put_u32(file, crc, g.pel.len() as u32)?;
        for (id, cname, dtime, dcount) in &g.pel {
            put_u64(file, crc, id.0)?;
            put_u64(file, crc, id.1)?;
            put_bytes(file, crc, cname)?;
            put_u64(file, crc, *dtime)?;
            put_u64(file, crc, *dcount)?;
        }
    }
    Ok(())
}

fn read_stream_snap(buf: &mut &[u8]) -> Result<StreamSnap, String> {
    let last_generated_id = (take_u64(buf)?, take_u64(buf)?);
    let max_deleted_entry_id = (take_u64(buf)?, take_u64(buf)?);
    let recorded_first_entry_id = (take_u64(buf)?, take_u64(buf)?);
    let entries_added = take_u64(buf)?;
    let num_entries = take_u32(buf)? as usize;
    let mut entries = bounded_vec(num_entries, buf.len(), 20, "snapshot stream entries")?;
    for _ in 0..num_entries {
        let id = (take_u64(buf)?, take_u64(buf)?);
        let nf = take_u32(buf)? as usize;
        let mut fields = bounded_vec(nf, buf.len(), 8, "snapshot stream fields")?;
        for _ in 0..nf {
            fields.push((take_bytes(buf)?, take_bytes(buf)?));
        }
        entries.push((id, fields));
    }
    let num_groups = take_u32(buf)? as usize;
    let mut groups = bounded_vec(num_groups, buf.len(), 36, "snapshot stream groups")?;
    for _ in 0..num_groups {
        let name = take_bytes(buf)?;
        let last_delivered_id = (take_u64(buf)?, take_u64(buf)?);
        let entries_read = take_u64(buf)?;
        let nc = take_u32(buf)? as usize;
        let mut consumers = bounded_vec(nc, buf.len(), 20, "snapshot stream consumers")?;
        for _ in 0..nc {
            consumers.push((take_bytes(buf)?, take_u64(buf)?, take_u64(buf)?));
        }
        let np = take_u32(buf)? as usize;
        let mut pel = bounded_vec(np, buf.len(), 36, "snapshot stream pel")?;
        for _ in 0..np {
            let id = (take_u64(buf)?, take_u64(buf)?);
            let cname = take_bytes(buf)?;
            let dtime = take_u64(buf)?;
            let dcount = take_u64(buf)?;
            pel.push((id, cname, dtime, dcount));
        }
        groups.push(StreamGroupSnap {
            name,
            last_delivered_id,
            entries_read,
            consumers,
            pel,
        });
    }
    Ok(StreamSnap {
        last_generated_id,
        max_deleted_entry_id,
        recorded_first_entry_id,
        entries_added,
        entries,
        groups,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Policy;

    fn frame_with_crc(mut body: Vec<u8>) -> Vec<u8> {
        let mut crc = Crc32c::new();
        crc.update(&body);
        body.extend_from_slice(&crc.finish().to_le_bytes());
        body
    }

    fn header(dicts: u32, gens: u32) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(MAGIC);
        body.extend_from_slice(&VERSION.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&0u64.to_le_bytes());
        body.extend_from_slice(&1u64.to_le_bytes());
        body.extend_from_slice(&dicts.to_le_bytes());
        if dicts == 0 {
            body.extend_from_slice(&gens.to_le_bytes());
        }
        body
    }

    #[test]
    fn snapshot_rejects_crafted_vec_counts() {
        let db = Db::new(4, 0, Policy::NoEviction, 5);

        let raw = frame_with_crc(header(0x7fff_ffff, 0));
        assert!(load_snapshot_bytes(&db, &raw).is_err());

        let raw = frame_with_crc(header(0, 0x7fff_ffff));
        assert!(load_snapshot_bytes(&db, &raw).is_err());

        let mut body = header(0, 0);
        body.push(2);
        body.extend_from_slice(&1u32.to_le_bytes());
        body.push(b'k');
        body.extend_from_slice(&0u64.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&0x7fff_ffffu32.to_le_bytes());
        let raw = frame_with_crc(body);
        assert!(load_snapshot_bytes(&db, &raw).is_err());
    }

    #[test]
    fn snapshot_rejects_oversized_packed_original_len_and_oversized_key() {
        let db = Db::new(4, 0, Policy::NoEviction, 5);

        let mut body = header(0, 0);
        body.push(1);
        body.extend_from_slice(&1u32.to_le_bytes());
        body.push(b'k');
        body.extend_from_slice(&0u64.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.push(1);
        body.extend_from_slice(&crate::store::entry::LZ4_DICT_ID.to_le_bytes());
        body.extend_from_slice(&((MAX_PACKED_ORIGINAL_LEN as u32) + 1).to_le_bytes());
        body.extend_from_slice(&2u32.to_le_bytes());
        body.extend_from_slice(b"xx");
        let err = load_snapshot_bytes(&db, &frame_with_crc(body)).unwrap_err();
        assert!(err.contains("original_len"), "err={err}");

        let mut body = header(0, 0);
        body.push(1);
        body.extend_from_slice(&((MAX_KEY_LEN as u32) + 1).to_le_bytes());
        body.extend_from_slice(&[0u8; 24]);
        let err = load_snapshot_bytes(&db, &frame_with_crc(body)).unwrap_err();
        assert!(err.contains("key length"), "err={err}");
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_creates_0600_files_and_rejects_symlink() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("crabcache-snap-sec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        super::super::ensure_secure_dir(&dir).unwrap();
        let db = Db::new(4, 0, Policy::NoEviction, 5);
        let snap_path = dir.join("dump.crab");
        write_snapshot(&db, &snap_path, 1).unwrap();

        let mode = std::fs::metadata(&snap_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let link_path = dir.join("link.crab");
        std::os::unix::fs::symlink(&snap_path, &link_path).unwrap();
        let err = load_snapshot(&db, &link_path).unwrap_err();
        assert!(err.contains("symlink"), "err={err}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
