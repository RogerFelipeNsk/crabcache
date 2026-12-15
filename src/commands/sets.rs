//! Set commands (`SADD`, `SREM`, `SMEMBERS`, `SISMEMBER`, `SMISMEMBER`, `SCARD`, `SPOP`,
//! `SRANDMEMBER`, `SUNION`, `SINTER`, `SDIFF`, `SSCAN`), supporting RESP2 arrays and RESP3 sets.

use super::Ctx;
use crate::persistence::WalOp;
use crate::protocol::{Args, reply};
use crate::store::{ObjAccess, OutOfMemory, ShardGuard};
use crate::util::{MAX_GLOB_PATTERN_LEN, eq_ic, parse_i64};
use std::collections::HashSet;

fn wrong(c: &mut Ctx) {
    reply::wrong_type(c.out);
}

fn oom(c: &mut Ctx, err: OutOfMemory) {
    reply::error(c.out, &err.message());
}

fn access(g: &ShardGuard, clock: crate::store::Clock, create: bool) -> ObjAccess {
    ObjAccess {
        now_ms: clock.ms,
        meta: g.policy().initial_meta(clock),
        policy: g.policy(),
        clock,
        create,
    }
}

pub fn sadd(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let bytes = key.len() + args.iter().skip(2).map(|m| m.len() + 48).sum::<usize>() + 64;
    if let Err(err) = c.db.admit_prefix(key, bytes, c.clock) {
        return oom(c, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(bytes, c.clock) {
        return oom(c, err);
    }
    let acc = access(&g, c.clock, true);
    let log_wal = c.shared.persist.wants_wal();
    let result = g.with_set(h, key, acc, |obj| {
        let mut added_count = 0i64;
        let mut added_wal = Vec::new();
        for member in args.iter().skip(2) {
            if obj.sadd(member) {
                added_count += 1;
                if log_wal {
                    added_wal.push(member.to_vec());
                }
            }
        }
        (added_count, added_wal)
    });
    if let Ok(Some((added_count, _))) = &result
        && *added_count > 0
    {
        g.bump_key_version(key);
    }
    drop(g);
    match result {
        Err(_) => wrong(c),
        Ok(Some((added_count, added_wal))) => {
            if added_count > 0 {
                if log_wal {
                    c.shared.persist.note(WalOp::SetAdd {
                        key: key.to_vec(),
                        members: added_wal,
                    });
                } else {
                    c.shared.persist.note_change();
                }
            }
            reply::int(c.out, added_count);
        }
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn srem(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let result = g.with_set(h, key, acc, |obj| {
        let mut removed = Vec::new();
        for member in args.iter().skip(2) {
            if obj.srem(member) {
                removed.push(member.to_vec());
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
            if !removed.is_empty() {
                c.shared.persist.note(WalOp::SetRem {
                    key: key.to_vec(),
                    members: removed,
                });
            }
            reply::int(c.out, n);
        }
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn smembers(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let result = g.with_set(h, key, acc, |obj| obj.set_members());
    match result {
        Err(_) => wrong(c),
        Ok(Some(members)) => {
            reply::set(c.out, members.len(), c.session.resp3);
            for m in members {
                reply::bulk(c.out, &m);
            }
        }
        Ok(None) => reply::set(c.out, 0, c.session.resp3),
    }
}

pub fn sismember(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let member = args.get(2);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let result = g.with_set(h, key, acc, |obj| obj.sismember(member));
    match result {
        Err(_) => wrong(c),
        Ok(Some(true)) => reply::int(c.out, 1),
        Ok(_) => reply::int(c.out, 0),
    }
}

pub fn smismember(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let result = g.with_set(h, key, acc, |obj| {
        args.iter()
            .skip(2)
            .map(|m| obj.sismember(m))
            .collect::<Vec<_>>()
    });
    match result {
        Err(_) => wrong(c),
        Ok(Some(flags)) => {
            reply::array(c.out, flags.len());
            for flag in flags {
                reply::int(c.out, i64::from(flag));
            }
        }
        Ok(None) => {
            reply::array(c.out, args.len() - 2);
            for _ in 2..args.len() {
                reply::int(c.out, 0);
            }
        }
    }
}

pub fn scard(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let result = g.with_set(h, key, acc, |obj| obj.scard());
    match result {
        Err(_) => wrong(c),
        Ok(Some(n)) => reply::int(c.out, n as i64),
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn spop(c: &mut Ctx, args: &Args) {
    if args.len() > 3 {
        return reply::syntax_error(c.out);
    }
    let key = args.get(1);
    if args.len() == 2 {
        let seed = c.session.next_rand();
        let (mut g, h) = c.db.lock_key(key);
        let acc = access(&g, c.clock, false);
        let result = g.with_set(h, key, acc, |obj| obj.spop_one(seed));
        if let Ok(Some(Some(_))) = &result {
            g.bump_key_version(key);
        }
        drop(g);
        match result {
            Err(_) => wrong(c),
            Ok(Some(Some(member))) => {
                c.shared.persist.note(WalOp::SetRem {
                    key: key.to_vec(),
                    members: vec![member.clone()],
                });
                reply::bulk(c.out, &member);
            }
            Ok(_) => reply::null(c.out, c.session.resp3),
        }
        return;
    }

    let Some(count) = parse_i64(args.get(2)).filter(|&n| n >= 0) else {
        return reply::error(c.out, "ERR value is out of range, must be positive");
    };
    let count = count as usize;
    let mut rng = || c.session.next_rand();
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let result = g.with_set(h, key, acc, |obj| obj.spop_many(count, &mut rng));
    if let Ok(Some(popped)) = &result
        && !popped.is_empty()
    {
        g.bump_key_version(key);
    }
    drop(g);
    match result {
        Err(_) => wrong(c),
        Ok(Some(popped)) => {
            if !popped.is_empty() {
                c.shared.persist.note(WalOp::SetRem {
                    key: key.to_vec(),
                    members: popped.clone(),
                });
            }
            reply::set(c.out, popped.len(), c.session.resp3);
            for m in popped {
                reply::bulk(c.out, &m);
            }
        }
        Ok(None) => reply::set(c.out, 0, c.session.resp3),
    }
}

pub fn srandmember(c: &mut Ctx, args: &Args) {
    if args.len() > 3 {
        return reply::syntax_error(c.out);
    }
    let key = args.get(1);
    if args.len() == 2 {
        let seed = c.session.next_rand();
        let (mut g, h) = c.db.lock_key(key);
        let acc = access(&g, c.clock, false);
        let result = g.with_set(h, key, acc, |obj| obj.srand_one(seed));
        match result {
            Err(_) => wrong(c),
            Ok(Some(Some(member))) => reply::bulk(c.out, &member),
            Ok(_) => reply::null(c.out, c.session.resp3),
        }
        return;
    }

    let Some(count) = parse_i64(args.get(2)) else {
        return reply::not_integer(c.out);
    };
    if count == i64::MIN {
        return reply::error(
            c.out,
            "ERR value is out of range, value must between -9223372036854775807 and 9223372036854775807",
        );
    }
    let mut rng = || c.session.next_rand();
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let result = g.with_set(h, key, acc, |obj| obj.srand_many(count, &mut rng));
    match result {
        Err(_) => wrong(c),
        Ok(Some(items)) => {
            reply::array(c.out, items.len());
            for m in items {
                reply::bulk(c.out, &m);
            }
        }
        Ok(None) => reply::array(c.out, 0),
    }
}

pub fn sunion(c: &mut Ctx, args: &Args) {
    set_op(c, args, SetOp::Union);
}

pub fn sinter(c: &mut Ctx, args: &Args) {
    set_op(c, args, SetOp::Inter);
}

pub fn sdiff(c: &mut Ctx, args: &Args) {
    set_op(c, args, SetOp::Diff);
}

#[derive(Clone, Copy)]
enum SetOp {
    Union,
    Inter,
    Diff,
}

fn set_op(c: &mut Ctx, args: &Args, op: SetOp) {
    let mut shards: Vec<usize> = args
        .iter()
        .skip(1)
        .map(|k| c.db.shard_index(c.db.hash(k)))
        .collect();
    shards.sort_unstable();
    shards.dedup();
    let mut guards = c.db.lock_many(&shards);

    let mut sets: Vec<Option<HashSet<Vec<u8>>>> = Vec::with_capacity(args.len() - 1);
    for key in args.iter().skip(1) {
        let h = c.db.hash(key);
        let s = c.db.shard_index(h);
        let gi = shards.binary_search(&s).unwrap();
        let acc = access(&guards[gi], c.clock, false);
        let res = guards[gi].with_set(h, key, acc, |obj| {
            obj.set_members().into_iter().collect::<HashSet<Vec<u8>>>()
        });
        match res {
            Err(_) => return wrong(c),
            Ok(opt) => sets.push(opt),
        }
    }
    drop(guards);

    let out_members: Vec<Vec<u8>> = match op {
        SetOp::Union => {
            let mut acc = HashSet::new();
            for s in sets.into_iter().flatten() {
                acc.extend(s);
            }
            acc.into_iter().collect()
        }
        SetOp::Inter => {
            if sets.iter().any(Option::is_none) {
                Vec::new()
            } else {
                let mut concrete: Vec<HashSet<Vec<u8>>> = sets.into_iter().flatten().collect();
                concrete.sort_by_key(HashSet::len);
                let mut iter = concrete.into_iter();
                let mut first = iter.next().unwrap_or_default();
                let rest: Vec<_> = iter.collect();
                first.retain(|m| rest.iter().all(|other| other.contains(m)));
                first.into_iter().collect()
            }
        }
        SetOp::Diff => {
            let mut iter = sets.into_iter();
            let Some(Some(mut first)) = iter.next() else {
                reply::set(c.out, 0, c.session.resp3);
                return;
            };
            for other in iter.flatten() {
                first.retain(|m| !other.contains(m));
            }
            first.into_iter().collect()
        }
    };

    reply::set(c.out, out_members.len(), c.session.resp3);
    for m in out_members {
        reply::bulk(c.out, &m);
    }
}

pub fn sscan(c: &mut Ctx, args: &Args) {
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
    let acc = access(&g, c.clock, false);
    let result = g.with_set(h, key, acc, |obj| obj.sscan(cursor, pattern, count));
    match result {
        Err(_) => wrong(c),
        Ok(Some((next, members))) => {
            reply::array(c.out, 2);
            reply::bulk(c.out, next.to_string().as_bytes());
            reply::array(c.out, members.len());
            for m in members {
                reply::bulk(c.out, &m);
            }
        }
        Ok(None) => {
            reply::array(c.out, 2);
            reply::bulk(c.out, b"0");
            reply::array(c.out, 0);
        }
    }
}
