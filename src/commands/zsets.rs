//! Sorted-set commands. Equal scores break ties by member byte order. NaN is rejected.

use super::Ctx;
use crate::persistence::WalOp;
use crate::protocol::{Args, reply};
use crate::store::object::{self, ZAddEffect, ZAddOpts};
use crate::store::{ObjAccess, OutOfMemory, ShardGuard};
use crate::util::{eq_ic, parse_i64};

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

fn note_add(c: &Ctx, key: &[u8], members: Vec<(Vec<u8>, u64)>) {
    if !members.is_empty() {
        c.shared.persist.note(WalOp::ZAdd {
            key: key.to_vec(),
            members,
        });
    }
}

fn note_rem(c: &Ctx, key: &[u8], members: Vec<Vec<u8>>) {
    if !members.is_empty() {
        c.shared.persist.note(WalOp::ZRem {
            key: key.to_vec(),
            members,
        });
    }
}

fn write_score(c: &mut Ctx, score: f64) {
    reply::double(c.out, &object::format_score(score), c.session.resp3);
}

fn write_range(c: &mut Ctx, items: &[(Vec<u8>, f64)], withscores: bool) {
    if withscores && c.session.resp3 {
        reply::array(c.out, items.len());
        for (member, score) in items {
            reply::array(c.out, 2);
            reply::bulk(c.out, member);
            write_score(c, *score);
        }
        return;
    }
    if withscores {
        reply::array(c.out, items.len() * 2);
        for (member, score) in items {
            reply::bulk(c.out, member);
            reply::bulk(c.out, object::format_score(*score).as_bytes());
        }
        return;
    }
    reply::array(c.out, items.len());
    for (member, _) in items {
        reply::bulk(c.out, member);
    }
}

pub fn zadd(c: &mut Ctx, args: &Args) {
    let mut opts = ZAddOpts::none();
    let mut ch = false;
    let mut i = 2;
    while i < args.len() {
        match args.get(i).to_ascii_uppercase().as_slice() {
            b"NX" => opts.nx = true,
            b"XX" => opts.xx = true,
            b"GT" => opts.gt = true,
            b"LT" => opts.lt = true,
            b"CH" => ch = true,
            _ => break,
        }
        i += 1;
    }
    if opts.nx && opts.xx {
        return reply::error(
            c.out,
            "ERR XX and NX options at the same time are not compatible",
        );
    }
    if opts.nx && (opts.gt || opts.lt) || (opts.gt && opts.lt) {
        return reply::error(
            c.out,
            "ERR GT, LT, and/or NX options at the same time are not compatible",
        );
    }
    if i >= args.len() || !(args.len() - i).is_multiple_of(2) {
        return reply::syntax_error(c.out);
    }
    let mut items = Vec::new();
    while i < args.len() {
        let Some(score) = object::parse_score(args.get(i)) else {
            return reply::error(c.out, "ERR value is not a valid float");
        };
        items.push((score, args.get(i + 1)));
        i += 2;
    }
    let key = args.get(1);
    let bytes = key.len() + items.iter().map(|(_, m)| m.len() + 48).sum::<usize>() + 64;
    if let Err(err) = c.db.admit_prefix(key, bytes, c.clock) {
        return oom(c, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(bytes, c.clock) {
        return oom(c, err);
    }
    let create = !opts.xx;
    let acc = access(&g, c, create);
    let result = g.with_zset(h, key, acc, |obj| {
        let mut added = 0i64;
        let mut changed = 0i64;
        let mut logged = Vec::new();
        for (score, member) in &items {
            match obj.zadd_one(opts, *score, member) {
                ZAddEffect::Added => {
                    added += 1;
                    changed += 1;
                    logged.push((member.to_vec(), score.to_bits()));
                }
                ZAddEffect::Updated => {
                    changed += 1;
                    logged.push((member.to_vec(), score.to_bits()));
                }
                ZAddEffect::Ignored => {}
            }
        }
        (if ch { changed } else { added }, logged)
    });
    if let Ok(Some((_, logged))) = &result
        && !logged.is_empty()
    {
        g.bump_key_version(key);
    }
    drop(g);
    match result {
        Err(_) => wrong(c),
        Ok(Some((n, logged))) => {
            note_add(c, key, logged);
            reply::int(c.out, n);
        }
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn zrem(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_zset(h, key, acc, |obj| {
        let mut removed = Vec::new();
        for member in args.iter().skip(2) {
            if obj.zrem(member) {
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
            note_rem(c, key, removed);
            reply::int(c.out, n);
        }
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn zscore(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let member = args.get(2);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_zset(h, key, acc, |obj| obj.zscore(member));
    match result {
        Err(_) => wrong(c),
        Ok(Some(Some(score))) => write_score(c, score),
        Ok(_) => reply::null(c.out, c.session.resp3),
    }
}

pub fn zrank(c: &mut Ctx, args: &Args) {
    rank(c, args, false);
}

pub fn zrevrank(c: &mut Ctx, args: &Args) {
    rank(c, args, true);
}

fn rank(c: &mut Ctx, args: &Args, rev: bool) {
    let key = args.get(1);
    let member = args.get(2);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_zset(h, key, acc, |obj| obj.zrank(member, rev));
    match result {
        Err(_) => wrong(c),
        Ok(Some(Some(rank))) => reply::int(c.out, rank as i64),
        Ok(_) => reply::null(c.out, c.session.resp3),
    }
}

pub fn zcard(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_zset(h, key, acc, |obj| obj.zcard());
    match result {
        Err(_) => wrong(c),
        Ok(Some(n)) => reply::int(c.out, n as i64),
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn zrange(c: &mut Ctx, args: &Args) {
    range(c, args, false);
}

pub fn zrevrange(c: &mut Ctx, args: &Args) {
    range(c, args, true);
}

fn range(c: &mut Ctx, args: &Args, rev: bool) {
    let (Some(start), Some(stop)) = (parse_i64(args.get(2)), parse_i64(args.get(3))) else {
        return reply::not_integer(c.out);
    };
    let mut withscores = false;
    if args.len() == 5 {
        if !eq_ic(args.get(4), "WITHSCORES") {
            return reply::syntax_error(c.out);
        }
        withscores = true;
    } else if args.len() != 4 {
        return reply::syntax_error(c.out);
    }
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_zset(h, key, acc, |obj| obj.zrange(start, stop, rev));
    match result {
        Err(_) => wrong(c),
        Ok(Some(items)) => write_range(c, &items, withscores),
        Ok(None) => reply::array(c.out, 0),
    }
}

pub fn zrangebyscore(c: &mut Ctx, args: &Args) {
    let Some(min) = object::parse_bound(args.get(2)) else {
        return reply::error(c.out, "ERR min or max is not a float");
    };
    let Some(max) = object::parse_bound(args.get(3)) else {
        return reply::error(c.out, "ERR min or max is not a float");
    };
    let mut withscores = false;
    let mut offset = 0usize;
    let mut count = None;
    let mut i = 4;
    while i < args.len() {
        if eq_ic(args.get(i), "WITHSCORES") {
            withscores = true;
            i += 1;
        } else if eq_ic(args.get(i), "LIMIT") && i + 2 < args.len() {
            let Some(off) = parse_i64(args.get(i + 1)) else {
                return reply::not_integer(c.out);
            };
            let Some(cnt) = parse_i64(args.get(i + 2)) else {
                return reply::not_integer(c.out);
            };
            if off < 0 {
                return reply::error(c.out, "ERR LIMIT options must be non-negative");
            }
            offset = off as usize;
            count = if cnt < 0 { None } else { Some(cnt as usize) };
            i += 3;
        } else {
            return reply::syntax_error(c.out);
        }
    }
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_zset(h, key, acc, |obj| {
        obj.zrangebyscore(min, max, offset, count)
    });
    match result {
        Err(_) => wrong(c),
        Ok(Some(items)) => write_range(c, &items, withscores),
        Ok(None) => reply::array(c.out, 0),
    }
}

pub fn zremrangebyscore(c: &mut Ctx, args: &Args) {
    let Some(min) = object::parse_bound(args.get(2)) else {
        return reply::error(c.out, "ERR min or max is not a float");
    };
    let Some(max) = object::parse_bound(args.get(3)) else {
        return reply::error(c.out, "ERR min or max is not a float");
    };
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c, false);
    let result = g.with_zset(h, key, acc, |obj| obj.zremrangebyscore(min, max));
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
            note_rem(c, key, removed);
            reply::int(c.out, n);
        }
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn zincrby(c: &mut Ctx, args: &Args) {
    let Some(delta) = object::parse_score(args.get(2)) else {
        return reply::error(c.out, "ERR value is not a valid float");
    };
    let key = args.get(1);
    let member = args.get(3);
    let bytes = key.len() + member.len() + 64;
    if let Err(err) = c.db.admit_prefix(key, bytes, c.clock) {
        return oom(c, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(bytes, c.clock) {
        return oom(c, err);
    }
    let acc = access(&g, c, true);
    let result = g.with_zset(h, key, acc, |obj| {
        obj.zincrby(member, delta)
            .map(|score| (score, score.to_bits()))
    });
    if let Ok(Some(Ok(_))) = &result {
        g.bump_key_version(key);
    }
    drop(g);
    match result {
        Err(_) => wrong(c),
        Ok(Some(Ok((score, bits)))) => {
            note_add(c, key, vec![(member.to_vec(), bits)]);
            write_score(c, score);
        }
        Ok(Some(Err(_))) => {
            reply::error(c.out, "ERR resulting score is not a number (NaN)");
        }
        Ok(None) => reply::null(c.out, c.session.resp3),
    }
}
