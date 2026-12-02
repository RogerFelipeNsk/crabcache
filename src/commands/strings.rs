//! String commands: GET/SET family, counters, MGET/MSET, APPEND, GETRANGE.

use super::Ctx;
use crate::persistence::WalOp;
use crate::protocol::{Args, reply};
use crate::store::{Clock, Db, Entry, OutOfMemory, ShardGuard, entry::ENTRY_OVERHEAD};
use crate::util::{eq_ic, parse_i64};

/// Logical post-state of `key` after a successful mutation. `now_ms` is 0 so this read does not expire it.
pub(super) fn capture(c: &Ctx, g: &mut ShardGuard, hash: u64, key: &[u8]) -> WalOp {
    if let Some(i) = g.lookup(hash, key, 0) {
        let expire_at = g.entry(i).expire_at();
        let value =
            c.db.codec
                .with_value(g.entry(i), |v| v.to_vec())
                .unwrap_or_default();
        return WalOp::Set {
            key: key.to_vec(),
            value,
            expire_at,
        };
    }
    if g.lookup_spilled(key, 0)
        && let Some(loc) = g.spilled_loc(key).cloned()
        && let Ok(rec) = g.read_spilled_loc(&loc, key)
    {
        let value = match loc.packed {
            Some(p) => {
                c.db.codec
                    .with_packed_value(p, &rec.stored, |v| v.to_vec())
                    .unwrap_or_default()
            }
            None => rec.stored,
        };
        return WalOp::Set {
            key: key.to_vec(),
            value,
            expire_at: loc.expire_at,
        };
    }
    WalOp::Del { key: key.to_vec() }
}

pub(super) fn commit(c: &Ctx, op: WalOp) {
    c.shared.persist.note(op);
}

#[inline]
fn note_mutation(c: &Ctx, mut g: ShardGuard<'_>, h: u64, key: &[u8]) {
    if c.shared.persist.aof_enabled() {
        let op = capture(c, &mut g, h, key);
        drop(g);
        commit(c, op);
    } else {
        drop(g);
        c.shared.persist.note_change();
    }
}

const MAX_STRING: usize = 512 * 1024 * 1024;

pub(super) const CORRUPT: &str = "ERR stored value could not be decompressed";

/// Writes the value of `e` as a bulk reply, decompressing it if it is stored packed.
pub(super) fn reply_packed(
    db: &Db,
    out: &mut Vec<u8>,
    p: crate::store::entry::Packed,
    stored: &[u8],
) -> bool {
    let start = out.len();
    reply::bulk_header(out, p.original_len as usize);
    if db.codec.append_packed(p, stored, out).is_err() {
        out.truncate(start);
        reply::error(out, CORRUPT);
        false
    } else {
        out.extend_from_slice(b"\r\n");
        true
    }
}

pub(super) fn reply_value(db: &Db, out: &mut Vec<u8>, e: &Entry) {
    if let Some(p) = e.packed() {
        reply_packed(db, out, p, e.stored());
    } else {
        reply::bulk(out, e.stored());
    }
}

// Copying a short compressed representation is cheaper than holding the mutex
// throughout large decompression/output. Small GETs keep the allocation-free path.
const UNLOCK_PACKED_ABOVE: usize = 64 * 1024;

pub(super) fn reply_read_value(
    db: &Db,
    out: &mut Vec<u8>,
    mut g: ShardGuard<'_>,
    i: usize,
    clock: Clock,
) {
    let promote = g.wants_hot_promotion(i);
    let e = g.entry(i);
    if let Some(p) = e
        .packed()
        .filter(|p| p.original_len as usize >= UNLOCK_PACKED_ABOVE && !promote)
    {
        let stored = e.stored().to_vec();
        drop(g);
        reply_packed(db, out, p, &stored);
    } else if promote {
        let p = e.packed().expect("promotion needs a packed entry");
        let start = out.len();
        reply::bulk_header(out, p.original_len as usize);
        let body = out.len();
        if db.codec.append_packed(p, e.stored(), out).is_err() {
            out.truncate(start);
            reply::error(out, CORRUPT);
        } else {
            g.promote_hot(i, &out[body..], clock);
            out.extend_from_slice(b"\r\n");
        }
    } else {
        reply_value(db, out, e);
    }
}

pub(super) fn oom(out: &mut Vec<u8>, err: OutOfMemory) {
    reply::error(out, &err.message());
}

/// Stores a prebuilt entry, overwriting any existing value. `keep_ttl` keeps the current expiry.
pub(super) fn store(g: &mut ShardGuard, h: u64, mut e: Entry, keep_ttl: bool, clock: Clock) {
    match g.lookup(h, e.key(), clock.ms) {
        Some(i) => {
            if keep_ttl {
                e.set_expire_at(g.entry(i).expire_at());
            }
            e.meta = g.entry(i).meta;
            g.replace(i, h, e);
            let p = g.policy();
            g.touch(i, p, clock);
        }
        None => {
            if g.lookup_spilled(e.key(), clock.ms) {
                if keep_ttl && let Some(loc) = g.spilled_loc(e.key()) {
                    e.set_expire_at(loc.expire_at);
                }
                g.remove_spilled(e.key());
            }
            g.discard_object(h, e.key());
            e.meta = g.policy().initial_meta(clock);
            g.insert(h, e, clock.secs);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ExpireUnit {
    Ex,
    Px,
    ExAt,
    PxAt,
}

impl ExpireUnit {
    fn parse(a: &[u8]) -> Option<Self> {
        Some(match a.to_ascii_uppercase().as_slice() {
            b"EX" => Self::Ex,
            b"PX" => Self::Px,
            b"EXAT" => Self::ExAt,
            b"PXAT" => Self::PxAt,
            _ => return None,
        })
    }
}

/// Expiry derived from an EX/PX/EXAT/PXAT argument.
#[derive(Clone, Copy)]
enum Deadline {
    At(u64),
    /// Already in the past: the write succeeds and the key is deleted immediately.
    Past,
}

/// Parses an EX/PX/EXAT/PXAT argument with Redis semantics, replying on error. A relative deadline that
/// overflows when added to the current time is rejected as an invalid expire time. Redis detects that
/// case through signed overflow, which is undefined behavior in C: Linux (gcc) builds reject it as
/// intended, while clang builds such as Homebrew's on macOS drop the check and accept the command.
fn deadline(
    unit: ExpireUnit,
    arg: &[u8],
    now: u64,
    cmd: &str,
    out: &mut Vec<u8>,
) -> Option<Deadline> {
    let Some(n) = parse_i64(arg) else {
        reply::not_integer(out);
        return None;
    };
    let secs = matches!(unit, ExpireUnit::Ex | ExpireUnit::ExAt);
    if n <= 0 || (secs && n > i64::MAX / 1000) {
        reply::invalid_expire(out, cmd);
        return None;
    }
    let ms = if secs { n * 1000 } else { n };
    let at = match unit {
        ExpireUnit::Ex | ExpireUnit::Px => match ms.checked_add(now as i64) {
            Some(at) => at,
            None => {
                reply::invalid_expire(out, cmd);
                return None;
            }
        },
        _ => ms,
    };
    Some(if at <= now as i64 {
        Deadline::Past
    } else {
        Deadline::At(at as u64)
    })
}

/// Writes `e`, or deletes the key when the requested deadline is already past.
fn put(
    g: &mut ShardGuard,
    h: u64,
    e: Entry,
    keep_ttl: bool,
    deadline: Option<Deadline>,
    clock: Clock,
) {
    if let Some(Deadline::Past) = deadline {
        if let Some(i) = g.lookup(h, e.key(), clock.ms) {
            g.remove_at(i, h);
        }
        if g.lookup_spilled(e.key(), clock.ms) {
            g.remove_spilled(e.key());
        }
        g.discard_object(h, e.key());
    } else {
        store(g, h, e, keep_ttl, clock);
    }
}

fn expire_ms(d: Option<Deadline>) -> u64 {
    match d {
        Some(Deadline::At(at)) => at,
        _ => 0,
    }
}

fn reply_spilled_record(
    db: &Db,
    out: &mut Vec<u8>,
    packed: Option<crate::store::entry::Packed>,
    stored: &[u8],
) -> bool {
    if let Some(p) = packed {
        reply_packed(db, out, p, stored)
    } else {
        reply::bulk(out, stored);
        true
    }
}

fn handle_spilled_get(c: &mut Ctx, g: &mut ShardGuard<'_>, h: u64, key: &[u8]) -> bool {
    if !g.lookup_spilled(key, c.clock.ms) {
        return false;
    }
    let Some(loc) = g.spilled_loc(key).cloned() else {
        return false;
    };
    let Ok(rec) = g.read_spilled_loc(&loc, key) else {
        reply::error(c.out, CORRUPT);
        return true;
    };
    g.stats.hits += 1;
    g.record_prefix_hit(key);
    let p = g.policy();
    g.touch_spilled(key, p, c.clock);
    let ok = reply_spilled_record(c.db, c.out, loc.packed, &rec.stored);
    if ok {
        let est_mem = key.len() + rec.stored.len() + ENTRY_OVERHEAD + 20;
        if g.can_promote_spilled(key, est_mem) {
            g.promote_spilled(h, key, rec, c.clock);
        }
    }
    true
}

pub fn get(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    match g.lookup(h, key, c.clock.ms) {
        Some(i) => {
            g.stats.hits += 1;
            g.record_prefix_hit(key);
            let p = g.policy();
            g.touch(i, p, c.clock);
            reply_read_value(c.db, c.out, g, i, c.clock);
        }
        None => {
            if g.has_spilled() && handle_spilled_get(c, &mut g, h, key) {
                return;
            }
            g.stats.misses += 1;
            g.record_prefix_miss(key);
            if g.lookup_object(h, key, c.clock.ms).is_some() {
                reply::wrong_type(c.out);
            } else {
                reply::null(c.out, c.session.resp3);
            }
        }
    }
}

pub fn set(c: &mut Ctx, args: &Args) {
    let (mut nx, mut xx, mut get, mut keep_ttl) = (false, false, false, false);
    let mut expire: Option<(ExpireUnit, &[u8])> = None;
    let mut j = 3;
    while j < args.len() {
        let a = args.get(j);
        if eq_ic(a, "NX") && !xx {
            nx = true;
        } else if eq_ic(a, "XX") && !nx {
            xx = true;
        } else if eq_ic(a, "GET") {
            get = true;
        } else if eq_ic(a, "KEEPTTL") && expire.is_none() {
            keep_ttl = true;
        } else if let Some(unit) = ExpireUnit::parse(a).filter(|&u| {
            !keep_ttl && expire.is_none_or(|(prev, _)| prev == u) && j + 1 < args.len()
        }) {
            expire = Some((unit, args.get(j + 1)));
            j += 1;
        } else {
            reply::syntax_error(c.out);
            return;
        }
        j += 1;
    }
    let dl = match expire {
        Some((unit, arg)) => match deadline(unit, arg, c.clock.ms, "set", c.out) {
            Some(d) => Some(d),
            None => return,
        },
        None => None,
    };

    let (key, value) = (args.get(1), args.get(2));
    let e = Entry::new(key, value, expire_ms(dl), 0);
    if let Err(err) = c.db.admit_prefix(key, e.mem_usage(), c.clock) {
        oom(c.out, err);
        return;
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(e.mem_usage(), c.clock) {
        oom(c.out, err);
        return;
    }
    if nx || xx || get {
        let existing = g.lookup(h, key, c.clock.ms);
        let spilled = existing.is_none() && g.lookup_spilled(key, c.clock.ms);
        let other = existing.is_none() && !spilled && g.lookup_object(h, key, c.clock.ms).is_some();
        if get && other {
            return reply::wrong_type(c.out);
        }
        if get {
            if let Some(i) = existing {
                reply_value(c.db, c.out, g.entry(i));
            } else if spilled
                && let Some(loc) = g.spilled_loc(key).cloned()
                && let Ok(rec) = g.read_spilled_loc(&loc, key)
            {
                reply_spilled_record(c.db, c.out, loc.packed, &rec.stored);
            } else {
                reply::null(c.out, c.session.resp3);
            }
        }
        if (nx && (existing.is_some() || spilled || other))
            || (xx && existing.is_none() && !spilled && !other)
        {
            if !get {
                reply::null(c.out, c.session.resp3);
            }
            return;
        }
    }
    put(&mut g, h, e, keep_ttl, dl, c.clock);
    note_mutation(c, g, h, key);
    if !get {
        reply::ok(c.out);
    }
}

pub fn setnx(c: &mut Ctx, args: &Args) {
    let (key, value) = (args.get(1), args.get(2));
    let e = Entry::new(key, value, 0, 0);
    if let Err(err) = c.db.admit_prefix(key, e.mem_usage(), c.clock) {
        return oom(c.out, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(e.mem_usage(), c.clock) {
        return oom(c.out, err);
    }
    if g.lookup(h, key, c.clock.ms).is_some()
        || g.lookup_spilled(key, c.clock.ms)
        || g.lookup_object(h, key, c.clock.ms).is_some()
    {
        reply::int(c.out, 0);
    } else {
        store(&mut g, h, e, false, c.clock);
        note_mutation(c, g, h, key);
        reply::int(c.out, 1);
    }
}

fn setex_generic(c: &mut Ctx, args: &Args, unit: ExpireUnit, cmd: &str) {
    let Some(dl) = deadline(unit, args.get(2), c.clock.ms, cmd, c.out) else {
        return;
    };
    let key = args.get(1);
    let e = Entry::new(key, args.get(3), expire_ms(Some(dl)), 0);
    if let Err(err) = c.db.admit_prefix(key, e.mem_usage(), c.clock) {
        return oom(c.out, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(e.mem_usage(), c.clock) {
        return oom(c.out, err);
    }
    put(&mut g, h, e, false, Some(dl), c.clock);
    note_mutation(c, g, h, key);
    reply::ok(c.out);
}

pub fn setex(c: &mut Ctx, args: &Args) {
    setex_generic(c, args, ExpireUnit::Ex, "setex");
}

pub fn psetex(c: &mut Ctx, args: &Args) {
    setex_generic(c, args, ExpireUnit::Px, "psetex");
}

pub fn getset(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let e = Entry::new(key, args.get(2), 0, 0);
    if let Err(err) = c.db.admit_prefix(key, e.mem_usage(), c.clock) {
        return oom(c.out, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(e.mem_usage(), c.clock) {
        return oom(c.out, err);
    }
    match g.lookup(h, key, c.clock.ms) {
        Some(i) => reply_value(c.db, c.out, g.entry(i)),
        None => {
            if g.lookup_spilled(key, c.clock.ms)
                && let Some(loc) = g.spilled_loc(key).cloned()
                && let Ok(rec) = g.read_spilled_loc(&loc, key)
            {
                reply_spilled_record(c.db, c.out, loc.packed, &rec.stored);
            } else if g.lookup_object(h, key, c.clock.ms).is_some() {
                return reply::wrong_type(c.out);
            } else {
                reply::null(c.out, c.session.resp3);
            }
        }
    }
    store(&mut g, h, e, false, c.clock);
    let op = capture(c, &mut g, h, key);
    drop(g);
    commit(c, op);
}

pub fn getdel(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    match g.lookup(h, key, c.clock.ms) {
        Some(i) => {
            g.stats.hits += 1;
            g.record_prefix_hit(key);
            let e = g.remove_at(i, h);
            drop(g);
            commit(c, WalOp::Del { key: key.to_vec() });
            reply_value(c.db, c.out, &e);
        }
        None => {
            if g.lookup_spilled(key, c.clock.ms)
                && let Some(loc) = g.spilled_loc(key).cloned()
                && let Ok(rec) = g.read_spilled_loc(&loc, key)
            {
                g.stats.hits += 1;
                g.record_prefix_hit(key);
                g.remove_spilled(key);
                drop(g);
                commit(c, WalOp::Del { key: key.to_vec() });
                reply_spilled_record(c.db, c.out, loc.packed, &rec.stored);
                return;
            }
            g.stats.misses += 1;
            g.record_prefix_miss(key);
            if g.lookup_object(h, key, c.clock.ms).is_some() {
                reply::wrong_type(c.out);
            } else {
                reply::null(c.out, c.session.resp3);
            }
        }
    }
}

pub fn getex(c: &mut Ctx, args: &Args) {
    let mut expire: Option<(ExpireUnit, &[u8])> = None;
    let mut persist = false;
    let mut j = 2;
    while j < args.len() {
        let a = args.get(j);
        if eq_ic(a, "PERSIST") && expire.is_none() {
            persist = true;
        } else if let Some(unit) = ExpireUnit::parse(a)
            .filter(|&u| !persist && expire.is_none_or(|(prev, _)| prev == u) && j + 1 < args.len())
        {
            expire = Some((unit, args.get(j + 1)));
            j += 1;
        } else {
            reply::syntax_error(c.out);
            return;
        }
        j += 1;
    }
    // Redis order: syntax errors, then a missing key replies nil, then the expiry is validated.
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let in_ram = g.lookup(h, key, c.clock.ms);
    let in_disk = in_ram.is_none() && g.lookup_spilled(key, c.clock.ms);
    if in_ram.is_none() && !in_disk {
        g.stats.misses += 1;
        g.record_prefix_miss(key);
        if g.lookup_object(h, key, c.clock.ms).is_some() {
            return reply::wrong_type(c.out);
        }
        return reply::null(c.out, c.session.resp3);
    }
    let at = match expire {
        Some((unit, arg)) => match deadline(unit, arg, c.clock.ms, "getex", c.out) {
            Some(at) => Some(at),
            None => return,
        },
        None => None,
    };
    g.stats.hits += 1;
    g.record_prefix_hit(key);
    if let Some(i) = in_ram {
        g.record_access(i, c.clock.secs);
        reply_value(c.db, c.out, g.entry(i));
        let changed = match at {
            Some(Deadline::Past) => {
                g.remove_at(i, h);
                true
            }
            Some(Deadline::At(at)) => {
                g.set_expire(i, h, at);
                g.clear_swr(key);
                true
            }
            None if persist => {
                g.set_expire(i, h, 0);
                g.clear_swr(key);
                true
            }
            None => false,
        };
        if changed {
            let op = capture(c, &mut g, h, key);
            drop(g);
            commit(c, op);
        }
    } else if let Some(loc) = g.spilled_loc(key).cloned()
        && let Ok(rec) = g.read_spilled_loc(&loc, key)
    {
        reply_spilled_record(c.db, c.out, loc.packed, &rec.stored);
        let changed = match at {
            Some(Deadline::Past) => {
                g.remove_spilled(key);
                true
            }
            Some(Deadline::At(at)) => {
                g.set_spilled_expire(h, key, at);
                g.clear_swr(key);
                true
            }
            None if persist => {
                g.set_spilled_expire(h, key, 0);
                g.clear_swr(key);
                true
            }
            None => false,
        };
        if changed {
            let op = capture(c, &mut g, h, key);
            drop(g);
            commit(c, op);
        }
    }
}

pub fn mget(c: &mut Ctx, args: &Args) {
    reply::array(c.out, args.len() - 1);
    for key in args.iter().skip(1) {
        let (mut g, h) = c.db.lock_key(key);
        match g.lookup(h, key, c.clock.ms) {
            Some(i) => {
                g.stats.hits += 1;
                g.record_prefix_hit(key);
                let p = g.policy();
                g.touch(i, p, c.clock);
                reply_read_value(c.db, c.out, g, i, c.clock);
            }
            None => {
                if g.has_spilled() && handle_spilled_get(c, &mut g, h, key) {
                    continue;
                }
                g.stats.misses += 1;
                g.record_prefix_miss(key);
                reply::null(c.out, c.session.resp3);
            }
        }
    }
}

/// Locks every shard touched by the key/value pairs (ascending order) and runs `f` atomically.
fn with_pairs_locked(
    c: &mut Ctx,
    args: &Args,
    f: impl FnOnce(&mut Ctx, &mut [ShardGuard], &[(usize, u64)]),
) {
    let db = c.db;
    // (index into guards, hash) per pair
    let hashed: Vec<(usize, u64)> = (1..args.len())
        .step_by(2)
        .map(|j| {
            let h = db.hash(args.get(j));
            (db.shard_index(h), h)
        })
        .collect();
    let mut shards: Vec<usize> = hashed.iter().map(|&(s, _)| s).collect();
    shards.sort_unstable();
    shards.dedup();
    let mut guards = db.lock_many(&shards);
    let located: Vec<(usize, u64)> = hashed
        .iter()
        .map(|&(s, h)| (shards.binary_search(&s).unwrap(), h))
        .collect();
    f(c, &mut guards, &located);
}

pub fn mset(c: &mut Ctx, args: &Args) {
    if args.len().is_multiple_of(2) {
        return reply::wrong_arity(c.out, "mset");
    }
    for j in (1..args.len()).step_by(2) {
        let (k, v) = (args.get(j), args.get(j + 1));
        if let Err(err) =
            c.db.admit_prefix(k, k.len() + v.len() + ENTRY_OVERHEAD, c.clock)
        {
            return oom(c.out, err);
        }
    }
    let incoming: usize =
        args.iter().skip(1).map(<[u8]>::len).sum::<usize>() + ENTRY_OVERHEAD * (args.len() / 2);
    let mut ops = Vec::new();
    with_pairs_locked(c, args, |c, guards, located| {
        if let Err(err) = guards[0].admit(incoming, c.clock) {
            return oom(c.out, err);
        }
        for (n, &(gi, h)) in located.iter().enumerate() {
            let (k, v) = (args.get(1 + 2 * n), args.get(2 + 2 * n));
            store(&mut guards[gi], h, Entry::new(k, v, 0, 0), false, c.clock);
            ops.push(capture(c, &mut guards[gi], h, k));
        }
        reply::ok(c.out);
    });
    for op in ops {
        commit(c, op);
    }
}

pub fn msetnx(c: &mut Ctx, args: &Args) {
    if args.len().is_multiple_of(2) {
        return reply::wrong_arity(c.out, "msetnx");
    }
    for j in (1..args.len()).step_by(2) {
        let (k, v) = (args.get(j), args.get(j + 1));
        if let Err(err) =
            c.db.admit_prefix(k, k.len() + v.len() + ENTRY_OVERHEAD, c.clock)
        {
            return oom(c.out, err);
        }
    }
    let incoming: usize =
        args.iter().skip(1).map(<[u8]>::len).sum::<usize>() + ENTRY_OVERHEAD * (args.len() / 2);
    let mut ops = Vec::new();
    with_pairs_locked(c, args, |c, guards, located| {
        if let Err(err) = guards[0].admit(incoming, c.clock) {
            return oom(c.out, err);
        }
        let any_exists = located.iter().enumerate().any(|(n, &(gi, h))| {
            let key = args.get(1 + 2 * n);
            guards[gi].lookup(h, key, c.clock.ms).is_some()
                || guards[gi].lookup_spilled(key, c.clock.ms)
                || guards[gi].lookup_object(h, key, c.clock.ms).is_some()
        });
        if any_exists {
            return reply::int(c.out, 0);
        }
        for (n, &(gi, h)) in located.iter().enumerate() {
            let (k, v) = (args.get(1 + 2 * n), args.get(2 + 2 * n));
            store(&mut guards[gi], h, Entry::new(k, v, 0, 0), false, c.clock);
            ops.push(capture(c, &mut guards[gi], h, k));
        }
        reply::int(c.out, 1);
    });
    for op in ops {
        commit(c, op);
    }
}

fn incr_by(c: &mut Ctx, key: &[u8], delta: i64) {
    let incoming = key.len() + 20 + ENTRY_OVERHEAD;
    if let Err(err) = c.db.admit_prefix(key, incoming, c.clock) {
        return oom(c.out, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(incoming, c.clock) {
        return oom(c.out, err);
    }
    let mut buf = itoa::Buffer::new();
    match g.lookup(h, key, c.clock.ms) {
        Some(i) => {
            let cur = match c.db.codec.with_value(g.entry(i), parse_i64) {
                Ok(Some(cur)) => cur,
                Ok(None) => return reply::not_integer(c.out),
                Err(_) => return reply::error(c.out, CORRUPT),
            };
            let Some(new) = cur.checked_add(delta) else {
                return reply::error(c.out, "ERR increment or decrement would overflow");
            };
            g.set_value(i, buf.format(new).as_bytes(), c.clock.secs);
            let op = capture(c, &mut g, h, key);
            drop(g);
            commit(c, op);
            reply::int(c.out, new);
        }
        None => {
            if g.lookup_spilled(key, c.clock.ms)
                && let Some(loc) = g.spilled_loc(key).cloned()
            {
                let Ok(rec) = g.read_spilled_loc(&loc, key) else {
                    return reply::error(c.out, CORRUPT);
                };
                let parsed = match loc.packed {
                    Some(p) => c.db.codec.with_packed_value(p, &rec.stored, parse_i64),
                    None => Ok(parse_i64(&rec.stored)),
                };
                let cur = match parsed {
                    Ok(Some(cur)) => cur,
                    Ok(None) => return reply::not_integer(c.out),
                    Err(_) => return reply::error(c.out, CORRUPT),
                };
                let Some(new) = cur.checked_add(delta) else {
                    return reply::error(c.out, "ERR increment or decrement would overflow");
                };
                let expire_at = loc.expire_at;
                g.remove_spilled(key);
                let meta = g.policy().initial_meta(c.clock);
                g.insert(
                    h,
                    Entry::new(key, buf.format(new).as_bytes(), expire_at, meta),
                    c.clock.secs,
                );
                let op = capture(c, &mut g, h, key);
                drop(g);
                commit(c, op);
                return reply::int(c.out, new);
            }
            if g.lookup_object(h, key, c.clock.ms).is_some() {
                return reply::wrong_type(c.out);
            }
            let meta = g.policy().initial_meta(c.clock);
            g.insert(
                h,
                Entry::new(key, buf.format(delta).as_bytes(), 0, meta),
                c.clock.secs,
            );
            let op = capture(c, &mut g, h, key);
            drop(g);
            commit(c, op);
            reply::int(c.out, delta);
        }
    }
}

pub fn incr(c: &mut Ctx, args: &Args) {
    incr_by(c, args.get(1), 1);
}

pub fn decr(c: &mut Ctx, args: &Args) {
    incr_by(c, args.get(1), -1);
}

pub fn incrby(c: &mut Ctx, args: &Args) {
    match parse_i64(args.get(2)) {
        Some(d) => incr_by(c, args.get(1), d),
        None => reply::not_integer(c.out),
    }
}

pub fn decrby(c: &mut Ctx, args: &Args) {
    match parse_i64(args.get(2)) {
        Some(i64::MIN) => reply::error(c.out, "ERR decrement would overflow"),
        Some(d) => incr_by(c, args.get(1), -d),
        None => reply::not_integer(c.out),
    }
}

pub fn append(c: &mut Ctx, args: &Args) {
    let (key, add) = (args.get(1), args.get(2));
    let incoming = key.len() + add.len() + ENTRY_OVERHEAD;
    if let Err(err) = c.db.admit_prefix(key, incoming, c.clock) {
        return oom(c.out, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(incoming, c.clock) {
        return oom(c.out, err);
    }
    match g.lookup(h, key, c.clock.ms) {
        Some(i) => {
            let old_len = g.entry(i).value_len();
            if old_len + add.len() > MAX_STRING {
                return reply::error(
                    c.out,
                    "ERR string exceeds maximum allowed size (proto-max-bulk-len)",
                );
            }
            let joined = c.db.codec.with_value(g.entry(i), |old| {
                let mut v = Vec::with_capacity(old.len() + add.len());
                v.extend_from_slice(old);
                v.extend_from_slice(add);
                v
            });
            let Ok(v) = joined else {
                return reply::error(c.out, CORRUPT);
            };
            g.set_value(i, &v, c.clock.secs);
            let op = capture(c, &mut g, h, key);
            drop(g);
            commit(c, op);
            reply::int(c.out, v.len() as i64);
        }
        None => {
            if g.lookup_spilled(key, c.clock.ms)
                && let Some(loc) = g.spilled_loc(key).cloned()
            {
                let old_len = loc
                    .packed
                    .map_or(loc.stored_len as usize, |p| p.original_len as usize);
                if old_len + add.len() > MAX_STRING {
                    return reply::error(
                        c.out,
                        "ERR string exceeds maximum allowed size (proto-max-bulk-len)",
                    );
                }
                let Ok(rec) = g.read_spilled_loc(&loc, key) else {
                    return reply::error(c.out, CORRUPT);
                };
                let joined = match loc.packed {
                    Some(p) => c.db.codec.with_packed_value(p, &rec.stored, |old| {
                        let mut v = Vec::with_capacity(old.len() + add.len());
                        v.extend_from_slice(old);
                        v.extend_from_slice(add);
                        v
                    }),
                    None => {
                        let mut v = Vec::with_capacity(rec.stored.len() + add.len());
                        v.extend_from_slice(&rec.stored);
                        v.extend_from_slice(add);
                        Ok(v)
                    }
                };
                let Ok(v) = joined else {
                    return reply::error(c.out, CORRUPT);
                };
                let expire_at = loc.expire_at;
                g.remove_spilled(key);
                let meta = g.policy().initial_meta(c.clock);
                g.insert(h, Entry::new(key, &v, expire_at, meta), c.clock.secs);
                let op = capture(c, &mut g, h, key);
                drop(g);
                commit(c, op);
                return reply::int(c.out, v.len() as i64);
            }
            if g.lookup_object(h, key, c.clock.ms).is_some() {
                return reply::wrong_type(c.out);
            }
            let meta = g.policy().initial_meta(c.clock);
            g.insert(h, Entry::new(key, add, 0, meta), c.clock.secs);
            let op = capture(c, &mut g, h, key);
            drop(g);
            commit(c, op);
            reply::int(c.out, add.len() as i64);
        }
    }
}

pub fn strlen(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    if let Some(i) = g.lookup(h, key, c.clock.ms) {
        return reply::int(c.out, g.entry(i).value_len() as i64);
    }
    if g.lookup_spilled(key, c.clock.ms)
        && let Some(loc) = g.spilled_loc(key)
    {
        let n = loc.packed.map_or(loc.stored_len, |p| p.original_len);
        return reply::int(c.out, i64::from(n));
    }
    if g.lookup_object(h, key, c.clock.ms).is_some() {
        return reply::wrong_type(c.out);
    }
    reply::int(c.out, 0);
}

pub fn getrange(c: &mut Ctx, args: &Args) {
    let (Some(mut start), Some(mut end)) = (parse_i64(args.get(2)), parse_i64(args.get(3))) else {
        return reply::not_integer(c.out);
    };
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let ram = g.lookup(h, key, c.clock.ms);
    let spilled_loc = if ram.is_none() && g.lookup_spilled(key, c.clock.ms) {
        g.spilled_loc(key).cloned()
    } else {
        None
    };
    if ram.is_none() && spilled_loc.is_none() {
        if g.lookup_object(h, key, c.clock.ms).is_some() {
            return reply::wrong_type(c.out);
        }
        return reply::bulk(c.out, b"");
    }
    let len = if let Some(i) = ram {
        g.entry(i).value_len() as i64
    } else {
        let loc = spilled_loc.as_ref().unwrap();
        i64::from(loc.packed.map_or(loc.stored_len, |p| p.original_len))
    };
    if start < 0 && end < 0 && start > end {
        return reply::bulk(c.out, b"");
    }
    if start < 0 {
        start += len;
    }
    if end < 0 {
        end += len;
    }
    start = start.max(0);
    end = end.max(0);
    if end >= len {
        end = len - 1;
    }
    if start > end || len == 0 {
        return reply::bulk(c.out, b"");
    }
    let range = start as usize..=end as usize;
    if let Some(i) = ram {
        g.record_access(i, c.clock.secs);
        if let Some(p) = g
            .entry(i)
            .packed()
            .filter(|p| p.original_len as usize >= UNLOCK_PACKED_ABOVE)
        {
            let stored = g.entry(i).stored().to_vec();
            drop(g);
            if c.db
                .codec
                .with_packed_value(p, &stored, |v| reply::bulk(c.out, &v[range]))
                .is_err()
            {
                reply::error(c.out, CORRUPT);
            }
            return;
        }
        if c.db
            .codec
            .with_value(g.entry(i), |v| reply::bulk(c.out, &v[range]))
            .is_err()
        {
            reply::error(c.out, CORRUPT);
        }
    } else if let Some(loc) = spilled_loc {
        let Ok(rec) = g.read_spilled_loc(&loc, key) else {
            return reply::error(c.out, CORRUPT);
        };
        drop(g);
        match loc.packed {
            Some(p) => {
                if c.db
                    .codec
                    .with_packed_value(p, &rec.stored, |v| reply::bulk(c.out, &v[range]))
                    .is_err()
                {
                    reply::error(c.out, CORRUPT);
                }
            }
            None => reply::bulk(c.out, &rec.stored[range]),
        }
    }
}
