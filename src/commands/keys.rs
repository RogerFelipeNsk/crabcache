//! Keyspace commands: DEL/EXISTS, expiry, TYPE, KEYS/SCAN, RENAME, DBSIZE/FLUSH.

use super::Ctx;
use crate::persistence::WalOp;
use crate::protocol::{Args, reply};
use crate::store::{Clock, ObjKind, Shard};
use crate::util::{MAX_GLOB_PATTERN_LEN, eq_ic, glob_match, parse_i64};

const LAZY_FREE_THRESHOLD: usize = 64;
/// `UNLINK` hands a String to the lazy-free thread when its stored value is at least this large.
const LAZY_FREE_STRING_BYTES: usize = 64 * 1024;

fn delete_keys(c: &mut Ctx, args: &Args, lazy: bool) {
    let mut n = 0;
    for key in args.iter().skip(1) {
        let (mut g, h) = c.db.lock_key(key);
        if let Some(i) = g.lookup(h, key, c.clock.ms) {
            let entry = g.remove_at(i, h);
            drop(g);
            if lazy && entry.stored().len() >= LAZY_FREE_STRING_BYTES {
                c.db.lazy_free_entry(entry);
            } else {
                drop(entry);
            }
            c.shared.persist.note(WalOp::Del { key: key.to_vec() });
            n += 1;
        } else if g.lookup_spilled(key, c.clock.ms) {
            g.remove_spilled(key);
            drop(g);
            c.shared.persist.note(WalOp::Del { key: key.to_vec() });
            n += 1;
        } else if let Some(i) = g.lookup_object(h, key, c.clock.ms) {
            let obj = g.remove_object_at(i, h);
            if lazy {
                drop(g);
                c.shared.persist.note(WalOp::Del { key: key.to_vec() });
                if obj.element_count() > LAZY_FREE_THRESHOLD {
                    c.db.lazy_free(obj);
                } else {
                    drop(obj);
                }
            } else {
                drop(obj);
                drop(g);
                c.shared.persist.note(WalOp::Del { key: key.to_vec() });
            }
            n += 1;
        }
    }
    reply::int(c.out, n);
}

pub fn del(c: &mut Ctx, args: &Args) {
    delete_keys(c, args, false);
}

pub fn unlink(c: &mut Ctx, args: &Args) {
    delete_keys(c, args, true);
}

fn count_existing(c: &mut Ctx, args: &Args, touch: bool) {
    let mut n = 0;
    for key in args.iter().skip(1) {
        let (mut g, h) = c.db.lock_key(key);
        if let Some(i) = g.lookup(h, key, c.clock.ms) {
            if touch {
                let p = g.policy();
                g.touch(i, p, c.clock);
            }
            n += 1;
        } else if g.lookup_spilled(key, c.clock.ms) {
            if touch {
                let p = g.policy();
                g.touch_spilled(key, p, c.clock);
            }
            n += 1;
        } else if let Some(i) = g.lookup_object(h, key, c.clock.ms) {
            if touch {
                let p = g.policy();
                g.touch_object(i, p, c.clock);
            }
            n += 1;
        }
    }
    reply::int(c.out, n);
}

pub fn exists(c: &mut Ctx, args: &Args) {
    count_existing(c, args, false);
}

pub fn touch(c: &mut Ctx, args: &Args) {
    count_existing(c, args, true);
}

/// EXPIRE/PEXPIRE/EXPIREAT/PEXPIREAT with NX|XX|GT|LT, following Redis `expireGenericCommand`.
fn expire_generic(c: &mut Ctx, args: &Args, millis: bool, absolute: bool, cmd: &str) {
    let (mut nx, mut xx, mut gt, mut lt) = (false, false, false, false);
    for a in args.iter().skip(3) {
        match a.to_ascii_uppercase().as_slice() {
            b"NX" => nx = true,
            b"XX" => xx = true,
            b"GT" => gt = true,
            b"LT" => lt = true,
            _ => {
                return reply::error(
                    c.out,
                    &format!("ERR Unsupported option {}", String::from_utf8_lossy(a)),
                );
            }
        }
    }
    if nx && (xx || gt || lt) {
        return reply::error(
            c.out,
            "ERR NX and XX, GT or LT options at the same time are not compatible",
        );
    }
    if gt && lt {
        return reply::error(
            c.out,
            "ERR GT and LT options at the same time are not compatible",
        );
    }
    let Some(n) = parse_i64(args.get(2)) else {
        return reply::not_integer(c.out);
    };
    let now = c.clock.ms as i64;
    let when = (if millis { Some(n) } else { n.checked_mul(1000) }).and_then(|ms| {
        if absolute {
            Some(ms)
        } else {
            ms.checked_add(now)
        }
    });
    let Some(when) = when else {
        return reply::invalid_expire(c.out, cmd);
    };

    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    enum Target {
        Str(usize),
        Spilled,
        Obj(usize),
    }
    let live = if let Some(i) = g.lookup(h, key, c.clock.ms) {
        Some(Target::Str(i))
    } else if g.lookup_spilled(key, c.clock.ms) {
        Some(Target::Spilled)
    } else {
        g.lookup_object(h, key, c.clock.ms).map(Target::Obj)
    };
    let Some(target) = live else {
        return reply::int(c.out, 0);
    };
    let current = match target {
        Target::Str(i) => g.entry(i).expire_at(),
        Target::Spilled => g.spilled_loc(key).map_or(0, |l| l.expire_at),
        Target::Obj(i) => g.object_expire_at(i),
    };
    let has_ttl = current != 0;
    let blocked = (nx && has_ttl)
        || (xx && !has_ttl)
        || (gt && (!has_ttl || when <= current as i64))
        || (lt && has_ttl && when >= current as i64);
    if blocked {
        return reply::int(c.out, 0);
    }
    if when <= now {
        match target {
            Target::Str(i) => {
                g.remove_at(i, h);
            }
            Target::Spilled => {
                g.remove_spilled(key);
            }
            Target::Obj(_) => {
                g.discard_object(h, key);
            }
        }
        drop(g);
        c.shared.persist.note(WalOp::Del { key: key.to_vec() });
    } else {
        match target {
            Target::Str(i) => {
                g.set_expire(i, h, when as u64);
                g.clear_swr(key);
            }
            Target::Spilled => {
                g.set_spilled_expire(h, key, when as u64);
                g.clear_swr(key);
            }
            Target::Obj(i) => g.set_object_expire(i, h, when as u64),
        }
        drop(g);
        c.shared.persist.note(WalOp::Expire {
            key: key.to_vec(),
            expire_at: when as u64,
        });
    }
    reply::int(c.out, 1);
}

pub fn expire(c: &mut Ctx, args: &Args) {
    expire_generic(c, args, false, false, "expire");
}

pub fn pexpire(c: &mut Ctx, args: &Args) {
    expire_generic(c, args, true, false, "pexpire");
}

pub fn expireat(c: &mut Ctx, args: &Args) {
    expire_generic(c, args, false, true, "expireat");
}

pub fn pexpireat(c: &mut Ctx, args: &Args) {
    expire_generic(c, args, true, true, "pexpireat");
}

/// Returns -2 for a missing key, -1 for no expiry, otherwise the absolute deadline in ms.
fn expire_of(c: &mut Ctx, key: &[u8]) -> i64 {
    let (mut g, h) = c.db.lock_key(key);
    if let Some(i) = g.lookup(h, key, c.clock.ms) {
        let at = g.entry(i).expire_at();
        return if at == 0 { -1 } else { at as i64 };
    }
    if g.lookup_spilled(key, c.clock.ms)
        && let Some(loc) = g.spilled_loc(key)
    {
        return if loc.expire_at == 0 {
            -1
        } else {
            loc.expire_at as i64
        };
    }
    match g.lookup_object(h, key, c.clock.ms) {
        None => -2,
        Some(i) if g.object_expire_at(i) == 0 => -1,
        Some(i) => g.object_expire_at(i) as i64,
    }
}

fn ttl_generic(c: &mut Ctx, args: &Args, millis: bool) {
    let at = expire_of(c, args.get(1));
    if at < 0 {
        return reply::int(c.out, at);
    }
    let left = (at - c.clock.ms as i64).max(0);
    reply::int(c.out, if millis { left } else { (left + 500) / 1000 });
}

pub fn ttl(c: &mut Ctx, args: &Args) {
    ttl_generic(c, args, false);
}

pub fn pttl(c: &mut Ctx, args: &Args) {
    ttl_generic(c, args, true);
}

pub fn expiretime(c: &mut Ctx, args: &Args) {
    let at = expire_of(c, args.get(1));
    reply::int(c.out, if at < 0 { at } else { at / 1000 });
}

pub fn pexpiretime(c: &mut Ctx, args: &Args) {
    let at = expire_of(c, args.get(1));
    reply::int(c.out, at);
}

pub fn persist(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    if let Some(i) = g.lookup(h, key, c.clock.ms) {
        if g.entry(i).expire_at() != 0 {
            g.set_expire(i, h, 0);
            g.clear_swr(key);
            drop(g);
            c.shared.persist.note(WalOp::Expire {
                key: key.to_vec(),
                expire_at: 0,
            });
            return reply::int(c.out, 1);
        }
        return reply::int(c.out, 0);
    }
    if g.lookup_spilled(key, c.clock.ms) && g.spilled_loc(key).is_some_and(|l| l.expire_at != 0) {
        g.set_spilled_expire(h, key, 0);
        g.clear_swr(key);
        drop(g);
        c.shared.persist.note(WalOp::Expire {
            key: key.to_vec(),
            expire_at: 0,
        });
        return reply::int(c.out, 1);
    }
    if let Some(i) = g.lookup_object(h, key, c.clock.ms)
        && g.object_expire_at(i) != 0
    {
        g.set_object_expire(i, h, 0);
        drop(g);
        c.shared.persist.note(WalOp::Expire {
            key: key.to_vec(),
            expire_at: 0,
        });
        return reply::int(c.out, 1);
    }
    reply::int(c.out, 0);
}

pub fn type_(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let t: &[u8] = match g.value_kind(h, key, c.clock.ms) {
        Some("hash") => b"hash",
        Some("zset") => b"zset",
        Some("list") => b"list",
        Some("set") => b"set",
        Some("stream") => b"stream",
        Some(_) => b"string",
        None => b"none",
    };
    reply::simple(c.out, t);
}

pub fn keys(c: &mut Ctx, args: &Args) {
    let pattern = args.get(1);
    if pattern.len() > MAX_GLOB_PATTERN_LEN {
        return reply::error(c.out, "ERR pattern exceeds maximum length");
    }
    let match_all = pattern == b"*";
    let all_keys = c.shared.acl.user_has_all_keys(&c.session.username);
    let mut body = Vec::new();
    let mut n = 0;
    for s in 0..c.db.shard_count() {
        let mut g = c.db.lock(s);
        for idx in 0..g.entries().len() {
            if g.is_entry_invalidated(idx) {
                continue;
            }
            let e = g.entry(idx);
            if !e.is_expired(c.clock.ms)
                && (match_all || glob_match(pattern, e.key(), false))
                && (all_keys || c.shared.acl.allows_key(&c.session.username, e.key()))
            {
                reply::bulk(&mut body, e.key());
                n += 1;
            }
        }
        let now = c.clock.ms;
        for idx in 0..g.object_len() {
            if g.is_object_invalidated(idx) {
                continue;
            }
            let expire = g.object_expire_at(idx);
            let key = g.object_key(idx);
            if (expire == 0 || expire > now)
                && (match_all || glob_match(pattern, key, false))
                && (all_keys || c.shared.acl.allows_key(&c.session.username, key))
            {
                reply::bulk(&mut body, key);
                n += 1;
            }
        }
        if g.has_spilled() {
            for key in g.spilled_keys_snapshot() {
                if g.lookup_spilled(&key, now)
                    && (match_all || glob_match(pattern, &key, false))
                    && (all_keys || c.shared.acl.allows_key(&c.session.username, &key))
                {
                    reply::bulk(&mut body, &key);
                    n += 1;
                }
            }
        }
    }
    reply::array(c.out, n);
    c.out.extend_from_slice(&body);
}

/// SCAN cursor [MATCH pattern] [COUNT count] [TYPE type].
///
/// The cursor is `(shard << 32) | position`. Keys present for the whole iteration are returned unless
/// a deletion moved them to an already visited position (deletes use swap-remove); a key may then be
/// missed, a weaker guarantee than Redis' reverse-binary cursor.
pub fn scan(c: &mut Ctx, args: &Args) {
    let Some(cursor) = std::str::from_utf8(args.get(1))
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return reply::error(c.out, "ERR invalid cursor");
    };
    let mut pattern: Option<&[u8]> = None;
    let mut count: usize = 10;
    let mut type_filter: Option<Vec<u8>> = None;
    let mut j = 2;
    while j < args.len() {
        let a = args.get(j);
        if j + 1 >= args.len() {
            return reply::syntax_error(c.out);
        }
        let v = args.get(j + 1);
        if eq_ic(a, "MATCH") {
            if v.len() > MAX_GLOB_PATTERN_LEN {
                return reply::error(c.out, "ERR pattern exceeds maximum length");
            }
            pattern = Some(v).filter(|p| *p != b"*");
        } else if eq_ic(a, "COUNT") {
            match parse_i64(v) {
                Some(n) if n >= 1 => count = n as usize,
                Some(_) => return reply::syntax_error(c.out),
                None => return reply::not_integer(c.out),
            }
        } else if eq_ic(a, "TYPE") {
            let name = v.to_ascii_lowercase();
            if !matches!(
                name.as_slice(),
                b"string" | b"hash" | b"zset" | b"list" | b"set" | b"stream"
            ) {
                return reply::error(c.out, "ERR unknown type name");
            }
            type_filter = Some(name);
        } else {
            return reply::syntax_error(c.out);
        }
        j += 2;
    }

    let all_keys = c.shared.acl.user_has_all_keys(&c.session.username);
    let shards = c.db.shard_count();
    let mut s = (cursor >> 32) as usize;
    let mut phase = ((cursor >> 30) & 3) as usize;
    let mut pos = (cursor & 0x3FFF_FFFF) as usize;
    let mut body = Vec::new();
    let mut found = 0;
    let mut visited = 0;
    let want = |filter: &Option<Vec<u8>>, kind: &[u8]| {
        filter.as_ref().is_none_or(|t| t.as_slice() == kind)
    };
    while s < shards && visited < count {
        let mut g = c.db.lock(s);
        if phase == 0 {
            let n = g.entries().len();
            while pos < n && visited < count {
                let idx = pos;
                pos += 1;
                visited += 1;
                if g.is_entry_invalidated(idx) {
                    continue;
                }
                let e = g.entry(idx);
                if want(&type_filter, b"string")
                    && !e.is_expired(c.clock.ms)
                    && pattern.is_none_or(|p| glob_match(p, e.key(), false))
                    && (all_keys || c.shared.acl.allows_key(&c.session.username, e.key()))
                {
                    reply::bulk(&mut body, e.key());
                    found += 1;
                }
            }
            if pos >= n {
                phase = if g.object_len() > 0 {
                    1
                } else if g.has_spilled() {
                    2
                } else {
                    s += 1;
                    0
                };
                pos = 0;
            }
        }
        if phase == 1 && visited < count {
            let now = c.clock.ms;
            let obj_len = g.object_len();
            while pos < obj_len && visited < count {
                let idx = pos;
                pos += 1;
                visited += 1;
                if g.is_object_invalidated(idx) {
                    continue;
                }
                let expire = g.object_expire_at(idx);
                let name: &[u8] = match g.object_kind(idx) {
                    ObjKind::Hash => b"hash",
                    ObjKind::ZSet => b"zset",
                    ObjKind::List => b"list",
                    ObjKind::Set => b"set",
                    ObjKind::Stream => b"stream",
                };
                let key = g.object_key(idx);
                if want(&type_filter, name)
                    && (expire == 0 || expire > now)
                    && pattern.is_none_or(|p| glob_match(p, key, false))
                    && (all_keys || c.shared.acl.allows_key(&c.session.username, key))
                {
                    reply::bulk(&mut body, key);
                    found += 1;
                }
            }
            if pos >= obj_len {
                phase = if g.has_spilled() {
                    2
                } else {
                    s += 1;
                    0
                };
                pos = 0;
            }
        }
        if phase == 2 && visited < count {
            let sp_keys = g.spilled_keys_snapshot();
            while pos < sp_keys.len() && visited < count {
                let key = &sp_keys[pos];
                pos += 1;
                visited += 1;
                if want(&type_filter, b"string")
                    && g.lookup_spilled(key, c.clock.ms)
                    && pattern.is_none_or(|p| glob_match(p, key, false))
                    && (all_keys || c.shared.acl.allows_key(&c.session.username, key))
                {
                    reply::bulk(&mut body, key);
                    found += 1;
                }
            }
            if pos >= sp_keys.len() {
                s += 1;
                pos = 0;
                phase = 0;
            }
        }
    }
    let next = if s >= shards {
        0
    } else {
        ((s as u64) << 32) | ((phase as u64) << 30) | (pos as u64)
    };
    reply::array(c.out, 2);
    reply::bulk_int(c.out, next as i64);
    reply::array(c.out, found);
    c.out.extend_from_slice(&body);
}

pub fn randomkey(c: &mut Ctx, _args: &Args) {
    let all_keys = c.shared.acl.user_has_all_keys(&c.session.username);
    let shards = c.db.shard_count();
    let start = c.session.next_rand() as usize;
    for k in 0..shards {
        let mut g = c.db.lock((start + k) % shards);
        for _ in 0..8 {
            if let Some(i) = g.random_index()
                && !g.entry(i).is_expired(c.clock.ms)
                && !g.is_entry_invalidated(i)
                && (all_keys
                    || c.shared
                        .acl
                        .allows_key(&c.session.username, g.entry(i).key()))
            {
                return reply::bulk(c.out, g.entry(i).key());
            }
            if let Some(i) = g.random_object_index() {
                let expire = g.object_expire_at(i);
                if (expire == 0 || expire > c.clock.ms) && !g.is_object_invalidated(i) {
                    let key = g.object_key(i).to_vec();
                    if all_keys || c.shared.acl.allows_key(&c.session.username, &key) {
                        return reply::bulk(c.out, &key);
                    }
                }
            }
            if let Some(key) = g.random_spilled_key()
                && g.lookup_spilled(&key, c.clock.ms)
                && (all_keys || c.shared.acl.allows_key(&c.session.username, &key))
            {
                return reply::bulk(c.out, &key);
            }
            if g.random_index().is_none() && g.random_object_index().is_none() && !g.has_spilled() {
                break;
            }
        }
        if !all_keys {
            for idx in 0..g.entries().len() {
                if !g.is_entry_invalidated(idx)
                    && !g.entry(idx).is_expired(c.clock.ms)
                    && c.shared
                        .acl
                        .allows_key(&c.session.username, g.entry(idx).key())
                {
                    return reply::bulk(c.out, g.entry(idx).key());
                }
            }
            for idx in 0..g.object_len() {
                let expire = g.object_expire_at(idx);
                if !g.is_object_invalidated(idx) && (expire == 0 || expire > c.clock.ms) {
                    let key = g.object_key(idx).to_vec();
                    if c.shared.acl.allows_key(&c.session.username, &key) {
                        return reply::bulk(c.out, &key);
                    }
                }
            }
            if g.has_spilled() {
                for key in g.spilled_keys_snapshot() {
                    if g.lookup_spilled(&key, c.clock.ms)
                        && c.shared.acl.allows_key(&c.session.username, &key)
                    {
                        return reply::bulk(c.out, &key);
                    }
                }
            }
        }
    }
    reply::null(c.out, c.session.resp3);
}

fn rename_generic(c: &mut Ctx, args: &Args, nx: bool) {
    let (src, dst) = (args.get(1), args.get(2));
    let (hs, hd) = (c.db.hash(src), c.db.hash(dst));
    let (ss, sd) = (c.db.shard_index(hs), c.db.shard_index(hd));
    let result: Result<Option<Option<ObjKind>>, &str> = if ss == sd {
        let mut g = c.db.lock(ss);
        rename_same_shard(&mut g, (src, hs), (dst, hd), c.clock, nx)
    } else {
        let mut guards = c.db.lock_many(&[ss.min(sd), ss.max(sd)]);
        let (a, b) = guards.split_at_mut(1);
        let (gs, gd) = if ss < sd {
            (&mut a[0], &mut b[0])
        } else {
            (&mut b[0], &mut a[0])
        };
        rename_across(gs, gd, (src, hs), (dst, hd), c.clock, nx)
    };
    match result {
        Err(e) => reply::error(c.out, e),
        Ok(Some(kind)) => {
            c.shared.persist.note(WalOp::Rename {
                from: src.to_vec(),
                to: dst.to_vec(),
            });
            match kind {
                Some(ObjKind::List) => c.db.list_waiters.notify(dst, usize::MAX),
                Some(ObjKind::Stream) => c.db.stream_waiters.notify_all(dst),
                _ => {}
            }
            if nx {
                reply::int(c.out, 1);
            } else {
                reply::ok(c.out);
            }
        }
        Ok(None) => reply::int(c.out, 0),
    }
}

fn held_obj_kind(held: &crate::store::Held) -> Option<ObjKind> {
    match held {
        crate::store::Held::Obj(o) => Some(o.kind()),
        crate::store::Held::Str(_) => None,
    }
}

fn rename_same_shard(
    g: &mut Shard,
    (src, hs): (&[u8], u64),
    (dst, hd): (&[u8], u64),
    clock: Clock,
    nx: bool,
) -> Result<Option<Option<ObjKind>>, &'static str> {
    if g.value_kind(hs, src, clock.ms).is_none() {
        return Err("ERR no such key");
    }
    if src == dst {
        return Ok(if nx { None } else { Some(None) });
    }
    if g.value_kind(hd, dst, clock.ms).is_some() {
        if nx {
            return Ok(None);
        }
        let _ = g.take_key(hd, dst, clock.ms);
    }
    let Some(held) = g.take_key(hs, src, clock.ms) else {
        return Err("ERR no such key");
    };
    let kind = held_obj_kind(&held);
    g.put_held(hd, held.with_key(dst), clock.secs);
    Ok(Some(kind))
}

fn rename_across(
    gs: &mut Shard,
    gd: &mut Shard,
    (src, hs): (&[u8], u64),
    (dst, hd): (&[u8], u64),
    clock: Clock,
    nx: bool,
) -> Result<Option<Option<ObjKind>>, &'static str> {
    if gs.value_kind(hs, src, clock.ms).is_none() {
        return Err("ERR no such key");
    }
    if gd.value_kind(hd, dst, clock.ms).is_some() {
        if nx {
            return Ok(None);
        }
        let _ = gd.take_key(hd, dst, clock.ms);
    }
    let Some(held) = gs.take_key(hs, src, clock.ms) else {
        return Err("ERR no such key");
    };
    let kind = held_obj_kind(&held);
    gd.put_held(hd, held.with_key(dst), clock.secs);
    Ok(Some(kind))
}

pub fn rename(c: &mut Ctx, args: &Args) {
    rename_generic(c, args, false);
}

pub fn renamenx(c: &mut Ctx, args: &Args) {
    rename_generic(c, args, true);
}

pub fn dbsize(c: &mut Ctx, _args: &Args) {
    reply::int(c.out, c.db.dbsize() as i64);
}

/// `FLUSHALL`/`FLUSHDB [ASYNC|SYNC]`. As in Redis, the default is SYNC. With ASYNC the keyspace is empty (and
/// `used_memory` is zero) when the reply is sent, and the memory is released by the `crab-lazyfree` thread.
pub fn flush(c: &mut Ctx, args: &Args) {
    let asynchronous = match args.len() {
        1 => false,
        2 if eq_ic(args.get(1), "ASYNC") => true,
        2 if eq_ic(args.get(1), "SYNC") => false,
        _ => return reply::syntax_error(c.out),
    };
    if asynchronous {
        c.db.flush_async();
    } else {
        c.db.flush();
    }
    c.shared.persist.note(WalOp::Flush);
    reply::ok(c.out);
}
