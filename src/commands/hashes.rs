//! Hash commands. Field TTL follows Redis 7.4: expiry is lazy on read, and an empty hash is removed.

use super::Ctx;
use crate::persistence::WalOp;
use crate::protocol::{Args, reply};
use crate::store::{ObjAccess, OutOfMemory, ShardGuard, object::FieldExpire};
use crate::util::{MAX_GLOB_PATTERN_LEN, eq_ic, parse_i64};

fn wrong(c: &mut Ctx) {
    reply::wrong_type(c.out);
}

fn oom(c: &mut Ctx, err: OutOfMemory) {
    reply::error(c.out, &err.message());
}

fn access(g: &ShardGuard, c: &Ctx, create: bool) -> ObjAccess {
    ObjAccess {
        now_ms: c.clock.ms,
        meta: g.policy().initial_meta(c.clock),
        policy: g.policy(),
        clock: c.clock,
        create,
    }
}

fn note_fields(c: &Ctx, key: &[u8], fields: Vec<(Vec<u8>, Vec<u8>, u64)>) {
    if !fields.is_empty() {
        c.shared.persist.note(WalOp::HashSet {
            key: key.to_vec(),
            fields,
        });
    }
}

fn note_dels(c: &Ctx, key: &[u8], fields: Vec<Vec<u8>>) {
    if !fields.is_empty() {
        c.shared.persist.note(WalOp::HashDel {
            key: key.to_vec(),
            fields,
        });
    }
}

pub fn hset(c: &mut Ctx, args: &Args) {
    hset_generic(c, args, false);
}

pub fn hmset(c: &mut Ctx, args: &Args) {
    hset_generic(c, args, true);
}

fn hset_generic(c: &mut Ctx, args: &Args, ok_reply: bool) {
    if !(args.len() - 2).is_multiple_of(2) {
        return reply::wrong_arity(c.out, if ok_reply { "hmset" } else { "hset" });
    }
    let key = args.get(1);
    let pairs = (args.len() - 2) / 2;
    let mut bytes = key.len() + 64;
    for i in 0..pairs {
        bytes += args.get(2 + 2 * i).len() + args.get(3 + 2 * i).len() + 48;
    }
    if let Err(err) = c.db.admit_prefix(key, bytes, c.clock) {
        return oom(c, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(bytes, c.clock) {
        return oom(c, err);
    }
    let acc = access(&g, c, true);
    let log_wal = c.shared.persist.wants_wal();
    let result = g.with_hash(h, key, acc, |obj| {
        let mut added = 0i64;
        let mut logged = if log_wal {
            Vec::with_capacity(pairs)
        } else {
            Vec::new()
        };
        for i in 0..pairs {
            let field = args.get(2 + 2 * i);
            let value = args.get(3 + 2 * i);
            if obj.hset(field, value, c.clock.ms) {
                added += 1;
            }
            if log_wal && let Some((value, expire_at)) = obj.field_record(field) {
                logged.push((field.to_vec(), value, expire_at));
            }
        }
        (added, logged)
    });
    if result.as_ref().is_ok_and(|r| r.is_some()) {
        g.bump_key_version(key);
    }
    drop(g);
    match result {
        Err(_) => wrong(c),
        Ok(Some((added, logged))) => {
            if log_wal {
                note_fields(c, key, logged);
            } else {
                c.shared.persist.note_change();
            }
            if ok_reply {
                reply::ok(c.out);
            } else {
                reply::int(c.out, added);
            }
        }
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn hget(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let field = args.get(2);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_hash(h, key, acc, |obj| obj.hget(field, c.clock.ms));
    match result {
        Err(_) => wrong(c),
        Ok(Some(Some(value))) => reply::bulk(c.out, &value),
        Ok(_) => reply::null(c.out, c.session.resp3),
    }
}

pub fn hmget(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_hash(h, key, acc, |obj| {
        args.iter()
            .skip(2)
            .map(|field| obj.hget(field, c.clock.ms))
            .collect::<Vec<_>>()
    });
    match result {
        Err(_) => wrong(c),
        Ok(Some(values)) => {
            reply::array(c.out, values.len());
            for value in values {
                match value {
                    Some(v) => reply::bulk(c.out, &v),
                    None => reply::null(c.out, c.session.resp3),
                }
            }
        }
        Ok(None) => {
            reply::array(c.out, args.len() - 2);
            for _ in 2..args.len() {
                reply::null(c.out, c.session.resp3);
            }
        }
    }
}

pub fn hdel(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_hash(h, key, acc, |obj| {
        let mut removed = Vec::new();
        for field in args.iter().skip(2) {
            if obj.hdel(field, c.clock.ms) {
                removed.push(field.to_vec());
            }
        }
        removed
    });
    if let Ok(Some(removed)) = &result
        && !removed.is_empty()
    {
        g.bump_key_version(key);
    }
    drop(g);
    match result {
        Err(_) => wrong(c),
        Ok(Some(removed)) => {
            let n = removed.len() as i64;
            note_dels(c, key, removed);
            reply::int(c.out, n);
        }
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn hexists(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let field = args.get(2);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_hash(h, key, acc, |obj| obj.hexists(field, c.clock.ms));
    match result {
        Err(_) => wrong(c),
        Ok(Some(true)) => reply::int(c.out, 1),
        Ok(_) => reply::int(c.out, 0),
    }
}

pub fn hlen(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_hash(h, key, acc, |obj| obj.hlen(c.clock.ms));
    match result {
        Err(_) => wrong(c),
        Ok(Some(n)) => reply::int(c.out, n as i64),
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn hgetall(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_hash(h, key, acc, |obj| obj.hpairs(c.clock.ms));
    match result {
        Err(_) => wrong(c),
        Ok(Some(pairs)) => write_map(c, &pairs),
        Ok(None) => write_map(c, &[]),
    }
}

pub fn hkeys(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_hash(h, key, acc, |obj| obj.hkeys(c.clock.ms));
    match result {
        Err(_) => wrong(c),
        Ok(Some(keys)) => {
            reply::array(c.out, keys.len());
            for k in keys {
                reply::bulk(c.out, &k);
            }
        }
        Ok(None) => reply::array(c.out, 0),
    }
}

pub fn hvals(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_hash(h, key, acc, |obj| obj.hvals(c.clock.ms));
    match result {
        Err(_) => wrong(c),
        Ok(Some(vals)) => {
            reply::array(c.out, vals.len());
            for v in vals {
                reply::bulk(c.out, &v);
            }
        }
        Ok(None) => reply::array(c.out, 0),
    }
}

pub fn hincrby(c: &mut Ctx, args: &Args) {
    let Some(delta) = parse_i64(args.get(3)) else {
        return reply::not_integer(c.out);
    };
    let key = args.get(1);
    let field = args.get(2);
    let bytes = key.len() + field.len() + 32 + 64;
    if let Err(err) = c.db.admit_prefix(key, bytes, c.clock) {
        return oom(c, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(bytes, c.clock) {
        return oom(c, err);
    }
    let acc = access(&g, c, true);
    let result = g.with_hash(h, key, acc, |obj| {
        match obj.hincrby(field, delta, c.clock.ms) {
            Ok(n) => Ok((n, obj.field_record(field))),
            Err(err) => Err(err),
        }
    });
    if let Ok(Some(Ok(_))) = &result {
        g.bump_key_version(key);
    }
    drop(g);
    match result {
        Err(_) => wrong(c),
        Ok(Some(Ok((n, Some((value, expire_at)))))) => {
            note_fields(c, key, vec![(field.to_vec(), value, expire_at)]);
            reply::int(c.out, n);
        }
        Ok(Some(Err(crate::store::object::NumErr::NotInteger))) => {
            reply::error(c.out, "ERR hash value is not an integer");
        }
        Ok(Some(Err(_))) => reply::error(c.out, "ERR increment or decrement would overflow"),
        Ok(_) => reply::int(c.out, delta),
    }
}

pub fn hscan(c: &mut Ctx, args: &Args) {
    let Some(cursor) = std::str::from_utf8(args.get(2))
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return reply::error(c.out, "ERR invalid cursor");
    };
    let mut pattern = None;
    let mut count = 10usize;
    let mut i = 3;
    while i < args.len() {
        if i + 1 >= args.len() {
            return reply::syntax_error(c.out);
        }
        let opt = args.get(i);
        let val = args.get(i + 1);
        if eq_ic(opt, "MATCH") {
            if val.len() > MAX_GLOB_PATTERN_LEN {
                return reply::error(c.out, "ERR pattern exceeds maximum length");
            }
            pattern = Some(val).filter(|p| *p != b"*");
        } else if eq_ic(opt, "COUNT") {
            match parse_i64(val) {
                Some(n) if n >= 1 => count = n as usize,
                Some(_) => return reply::syntax_error(c.out),
                None => return reply::not_integer(c.out),
            }
        } else {
            return reply::syntax_error(c.out);
        }
        i += 2;
    }
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_hash(h, key, acc, |obj| {
        obj.hscan(cursor, pattern, count, c.clock.ms)
    });
    match result {
        Err(_) => wrong(c),
        Ok(Some((next, pairs))) => write_scan(c, next, &pairs),
        Ok(None) => write_scan(c, 0, &[]),
    }
}

pub fn hexpire(c: &mut Ctx, args: &Args) {
    let Some(seconds) = parse_i64(args.get(2)) else {
        return reply::not_integer(c.out);
    };
    if seconds < 0 {
        return reply::error(c.out, "ERR invalid expire time, must be >= 0");
    }
    let (mut nx, mut xx, mut gt, mut lt) = (false, false, false, false);
    let mut i = 3;
    let mut saw_fields = false;
    while i < args.len() {
        let tok = args.get(i);
        if eq_ic(tok, "FIELDS") {
            saw_fields = true;
            i += 1;
            break;
        }
        match tok.to_ascii_uppercase().as_slice() {
            b"NX" => nx = true,
            b"XX" => xx = true,
            b"GT" => gt = true,
            b"LT" => lt = true,
            _ => return reply::syntax_error(c.out),
        }
        i += 1;
    }
    if !saw_fields || i >= args.len() {
        return reply::syntax_error(c.out);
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
    let Some(nfields) = parse_i64(args.get(i)) else {
        return reply::not_integer(c.out);
    };
    i += 1;
    if nfields < 1 || nfields as usize != args.len() - i {
        return reply::error(c.out, "ERR wrong number of arguments");
    }
    let now = c.clock.ms as i64;
    let deadline = if seconds == 0 {
        0
    } else {
        match seconds.checked_mul(1000).and_then(|ms| ms.checked_add(now)) {
            Some(at) if at > 0 => at as u64,
            _ => return reply::error(c.out, "ERR invalid expire time, must be >= 0"),
        }
    };
    let spec = FieldExpire {
        deadline,
        nx,
        xx,
        gt,
        lt,
    };
    let key = args.get(1);
    let fields: Vec<&[u8]> = (i..args.len()).map(|j| args.get(j)).collect();
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_hash(h, key, acc, |obj| {
        let codes = obj.hexpire(&fields, spec, c.clock.ms);
        let mut sets = Vec::new();
        let mut dels = Vec::new();
        for (field, code) in fields.iter().zip(codes.iter().copied()) {
            if code == 2 {
                dels.push(field.to_vec());
            } else if code == 1
                && let Some((value, expire_at)) = obj.field_record(field)
            {
                sets.push((field.to_vec(), value, expire_at));
            }
        }
        (codes, sets, dels)
    });
    if let Ok(Some((_, sets, dels))) = &result
        && (!sets.is_empty() || !dels.is_empty())
    {
        g.bump_key_version(key);
    }
    drop(g);
    match result {
        Err(_) => wrong(c),
        Ok(Some((codes, sets, dels))) => {
            note_fields(c, key, sets);
            note_dels(c, key, dels);
            reply::array(c.out, codes.len());
            for code in codes {
                reply::int(c.out, code);
            }
        }
        Ok(None) => {
            reply::array(c.out, fields.len());
            for _ in &fields {
                reply::int(c.out, -2);
            }
        }
    }
}

pub fn hpttl(c: &mut Ctx, args: &Args) {
    if args.len() < 5 || !eq_ic(args.get(2), "FIELDS") {
        return reply::syntax_error(c.out);
    }
    let Some(nfields) = parse_i64(args.get(3)) else {
        return reply::not_integer(c.out);
    };
    if nfields < 1 || nfields as usize != args.len() - 4 {
        return reply::error(c.out, "ERR wrong number of arguments");
    }
    let key = args.get(1);
    let fields: Vec<&[u8]> = (4..args.len()).map(|j| args.get(j)).collect();
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_hash(h, key, acc, |obj| obj.hpttl(&fields, c.clock.ms));
    match result {
        Err(_) => wrong(c),
        Ok(Some(codes)) => {
            reply::array(c.out, codes.len());
            for code in codes {
                reply::int(c.out, code);
            }
        }
        Ok(None) => {
            reply::array(c.out, fields.len());
            for _ in &fields {
                reply::int(c.out, -2);
            }
        }
    }
}

fn write_map(c: &mut Ctx, pairs: &[(Vec<u8>, Vec<u8>)]) {
    reply::map(c.out, pairs.len(), c.session.resp3);
    for (field, value) in pairs {
        reply::bulk(c.out, field);
        reply::bulk(c.out, value);
    }
}

fn write_scan(c: &mut Ctx, cursor: u64, pairs: &[(Vec<u8>, Vec<u8>)]) {
    reply::array(c.out, 2);
    reply::bulk(c.out, cursor.to_string().as_bytes());
    reply::array(c.out, pairs.len() * 2);
    for (field, value) in pairs {
        reply::bulk(c.out, field);
        reply::bulk(c.out, value);
    }
}
