//! List commands, including non-blocking shard-lock-free `BLPOP`/`BRPOP`.

use super::{BlockListReq, BlockReq, Ctx, Session, Shared};
use crate::persistence::WalOp;
use crate::protocol::{Args, reply};
use crate::store::{Clock, Db, ObjAccess, OutOfMemory, ShardGuard};
use crate::util::parse_i64;
use std::time::Duration;

fn wrong(c: &mut Ctx) {
    reply::wrong_type(c.out);
}

fn oom(c: &mut Ctx, err: OutOfMemory) {
    reply::error(c.out, &err.message());
}

fn access(g: &ShardGuard, clock: Clock, create: bool) -> ObjAccess {
    ObjAccess {
        now_ms: clock.ms,
        meta: g.policy().initial_meta(clock),
        policy: g.policy(),
        clock,
        create,
    }
}

pub fn lpush(c: &mut Ctx, args: &Args) {
    push_generic(c, args, true);
}

pub fn rpush(c: &mut Ctx, args: &Args) {
    push_generic(c, args, false);
}

fn push_generic(c: &mut Ctx, args: &Args, left: bool) {
    let key = args.get(1);
    let count = args.len() - 2;
    let bytes = key.len() + args.iter().skip(2).map(|e| e.len() + 24).sum::<usize>() + 64;
    if let Err(err) = c.db.admit_prefix(key, bytes, c.clock) {
        return oom(c, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(bytes, c.clock) {
        return oom(c, err);
    }
    let acc = access(&g, c.clock, true);
    let log_wal = c.shared.persist.wants_wal();
    let result = g.with_list(h, key, acc, |obj| {
        let mut len = 0usize;
        for elem in args.iter().skip(2) {
            len = if left {
                obj.lpush(elem)
            } else {
                obj.rpush(elem)
            };
        }
        len
    });
    if result.is_ok_and(|r| r.is_some()) {
        g.bump_key_version(key);
    }
    drop(g);
    match result {
        Err(_) => wrong(c),
        Ok(Some(len)) => {
            if log_wal {
                let elements = args.iter().skip(2).map(|e| e.to_vec()).collect();
                c.shared.persist.note(WalOp::ListPush {
                    key: key.to_vec(),
                    left,
                    elements,
                });
            } else {
                c.shared.persist.note_change();
            }
            c.db.list_waiters.notify(key, count);
            reply::int(c.out, len as i64);
        }
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn lpop(c: &mut Ctx, args: &Args) {
    pop_generic(c, args, true, "lpop");
}

pub fn rpop(c: &mut Ctx, args: &Args) {
    pop_generic(c, args, false, "rpop");
}

fn pop_generic(c: &mut Ctx, args: &Args, left: bool, cmd: &str) {
    if args.len() > 3 {
        return reply::wrong_arity(c.out, cmd);
    }
    let key = args.get(1);
    if args.len() == 2 {
        let (mut g, h) = c.db.lock_key(key);
        let acc = access(&g, c.clock, false);
        let result = g.with_list(h, key, acc, |obj| {
            if left { obj.lpop_one() } else { obj.rpop_one() }
        });
        if let Ok(Some(Some(_))) = &result {
            g.bump_key_version(key);
        }
        drop(g);
        match result {
            Err(_) => wrong(c),
            Ok(Some(Some(val))) => {
                c.shared.persist.note(WalOp::ListPop {
                    key: key.to_vec(),
                    left,
                    count: 1,
                });
                reply::bulk(c.out, &val);
            }
            Ok(_) => reply::null(c.out, c.session.resp3),
        }
        return;
    }

    let Some(count) = parse_i64(args.get(2)).filter(|&n| n >= 0) else {
        return reply::error(c.out, "ERR value is out of range, must be positive");
    };
    let count = count as usize;
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let result = g.with_list(h, key, acc, |obj| {
        if left {
            obj.lpop_many(count)
        } else {
            obj.rpop_many(count)
        }
    });
    if let Ok(Some(vals)) = &result
        && !vals.is_empty()
    {
        g.bump_key_version(key);
    }
    drop(g);
    match result {
        Err(_) => wrong(c),
        Ok(Some(vals)) => {
            if !vals.is_empty() {
                c.shared.persist.note(WalOp::ListPop {
                    key: key.to_vec(),
                    left,
                    count: vals.len(),
                });
            }
            reply::array(c.out, vals.len());
            for v in vals {
                reply::bulk(c.out, &v);
            }
        }
        Ok(None) => reply::null_array(c.out, c.session.resp3),
    }
}

pub fn llen(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let result = g.with_list(h, key, acc, |obj| obj.llen());
    match result {
        Err(_) => wrong(c),
        Ok(Some(n)) => reply::int(c.out, n as i64),
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn lrange(c: &mut Ctx, args: &Args) {
    let (Some(start), Some(stop)) = (parse_i64(args.get(2)), parse_i64(args.get(3))) else {
        return reply::not_integer(c.out);
    };
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let result = g.with_list(h, key, acc, |obj| obj.lrange(start, stop));
    match result {
        Err(_) => wrong(c),
        Ok(Some(items)) => {
            reply::array(c.out, items.len());
            for item in items {
                reply::bulk(c.out, &item);
            }
        }
        Ok(None) => reply::array(c.out, 0),
    }
}

pub fn lindex(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let result = g.with_list(h, key, acc, |obj| {
        parse_i64(args.get(2)).map(|index| obj.lindex(index))
    });
    match result {
        Err(_) => wrong(c),
        Ok(Some(None)) => reply::not_integer(c.out),
        Ok(Some(Some(Some(val)))) => reply::bulk(c.out, &val),
        Ok(_) => reply::null(c.out, c.session.resp3),
    }
}

pub fn lset(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let elem = args.get(3);
    if let Err(err) = c.db.admit_prefix(key, elem.len(), c.clock) {
        return oom(c, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(elem.len(), c.clock) {
        return oom(c, err);
    }
    let acc = access(&g, c.clock, false);
    let result = g.with_list(h, key, acc, |obj| {
        parse_i64(args.get(2)).map(|index| (index, obj.lset(index, elem)))
    });
    if let Ok(Some(Some((_, true)))) = &result {
        g.bump_key_version(key);
    }
    drop(g);
    match result {
        Err(_) => wrong(c),
        Ok(None) => reply::error(c.out, "ERR no such key"),
        Ok(Some(None)) => reply::not_integer(c.out),
        Ok(Some(Some((_, false)))) => reply::error(c.out, "ERR index out of range"),
        Ok(Some(Some((index, true)))) => {
            c.shared.persist.note(WalOp::ListSet {
                key: key.to_vec(),
                index,
                element: elem.to_vec(),
            });
            reply::ok(c.out);
        }
    }
}

pub fn lrem(c: &mut Ctx, args: &Args) {
    let Some(count) = parse_i64(args.get(2)) else {
        return reply::not_integer(c.out);
    };
    if count == i64::MIN {
        return reply::error(
            c.out,
            "ERR value is out of range, value must between -9223372036854775807 and 9223372036854775807",
        );
    }
    let key = args.get(1);
    let elem = args.get(3);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let result = g.with_list(h, key, acc, |obj| obj.lrem(count, elem));
    if let Ok(Some(removed)) = &result
        && *removed > 0
    {
        g.bump_key_version(key);
    }
    drop(g);
    match result {
        Err(_) => wrong(c),
        Ok(Some(removed)) => {
            if removed > 0 {
                c.shared.persist.note(WalOp::ListRem {
                    key: key.to_vec(),
                    count,
                    element: elem.to_vec(),
                });
            }
            reply::int(c.out, removed as i64);
        }
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn ltrim(c: &mut Ctx, args: &Args) {
    let (Some(start), Some(stop)) = (parse_i64(args.get(2)), parse_i64(args.get(3))) else {
        return reply::not_integer(c.out);
    };
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let result = g.with_list(h, key, acc, |obj| obj.ltrim(start, stop));
    if let Ok(Some(())) = &result {
        g.bump_key_version(key);
    }
    drop(g);
    match result {
        Err(_) => wrong(c),
        Ok(Some(())) => {
            c.shared.persist.note(WalOp::ListTrim {
                key: key.to_vec(),
                start,
                stop,
            });
            reply::ok(c.out);
        }
        Ok(None) => reply::ok(c.out),
    }
}

pub fn blpop(c: &mut Ctx, args: &Args) {
    bpop_generic(c, args, true);
}

pub fn brpop(c: &mut Ctx, args: &Args) {
    bpop_generic(c, args, false);
}

fn parse_timeout(raw: &[u8]) -> Result<Option<Duration>, &'static str> {
    let Ok(s) = std::str::from_utf8(raw) else {
        return Err("ERR timeout is not a float or out of range");
    };
    if s.is_empty() || s.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err("ERR timeout is not a float or out of range");
    }
    let Ok(val) = s.parse::<f64>() else {
        return Err("ERR timeout is not a float or out of range");
    };
    if val.is_nan() {
        return Err("ERR timeout is not a float or out of range");
    }
    if val < 0.0 {
        return Err("ERR timeout is negative");
    }
    if val == 0.0 {
        return Ok(None);
    }
    // Redis rejects timeouts whose millisecond representation overflows signed 64-bit (~9e15s).
    if !val.is_finite() || val > 9_223_372_036_854.0 {
        return Err("ERR timeout is out of range");
    }
    Duration::try_from_secs_f64(val)
        .map(Some)
        .map_err(|_| "ERR timeout is out of range")
}

fn bpop_generic(c: &mut Ctx, args: &Args, left: bool) {
    let timeout = match parse_timeout(args.get(args.len() - 1)) {
        Ok(t) => t,
        Err(msg) => return reply::error(c.out, msg),
    };
    let keys: Vec<Vec<u8>> = (1..args.len() - 1).map(|i| args.get(i).to_vec()).collect();
    match try_pop_blocking(c.shared, &keys, left, c.clock) {
        PopBlock::Popped(key, val) => {
            reply::array(c.out, 2);
            reply::bulk(c.out, &key);
            reply::bulk(c.out, &val);
        }
        PopBlock::WrongType => wrong(c),
        PopBlock::Empty => {
            if c.session.in_exec {
                reply::null_array(c.out, c.session.resp3);
            } else {
                c.block = Some(BlockReq::List(BlockListReq {
                    keys,
                    left,
                    timeout,
                }));
            }
        }
    }
}

enum PopBlock {
    Popped(Vec<u8>, Vec<u8>),
    Empty,
    WrongType,
}

/// Checks each key in order under a single shard lock at a time, returning the popped `(key, val)`.
fn try_pop_blocking(shared: &Shared, keys: &[Vec<u8>], left: bool, clock: Clock) -> PopBlock {
    let _repl_guard = shared.repl.enter_write();
    for key in keys {
        let (mut g, h) = shared.db.lock_key(key);
        let acc = access(&g, clock, false);
        let res = g.with_list(h, key, acc, |obj| {
            if left { obj.lpop_one() } else { obj.rpop_one() }
        });
        if let Ok(Some(Some(_))) = &res {
            g.bump_key_version(key);
        }
        drop(g);
        match res {
            Err(_) => return PopBlock::WrongType,
            Ok(Some(Some(val))) => {
                shared.persist.note(WalOp::ListPop {
                    key: key.clone(),
                    left,
                    count: 1,
                });
                return PopBlock::Popped(key.clone(), val);
            }
            Ok(_) => {}
        }
    }
    PopBlock::Empty
}

struct ListWaitGuard<'a> {
    db: &'a Db,
    keys: &'a [Vec<u8>],
    waiter_id: u64,
    registered: bool,
    popped: bool,
}

impl Drop for ListWaitGuard<'_> {
    fn drop(&mut self) {
        if !self.registered {
            return;
        }
        for key in self.keys {
            let was_queued = self.db.list_waiters.unregister(key, self.waiter_id);
            // If a producer already popped us from this key's queue before we timed out or dropped,
            // pass the wakeup to the next waiter so a pushed item is not stranded.
            if !self.popped && !was_queued {
                self.db.list_waiters.notify(key, 1);
            }
        }
    }
}

/// Suspends a connection waiting on `BLPOP`/`BRPOP` without holding any shard locks.
pub async fn wait_block_list(
    shared: &Shared,
    session: &Session,
    req: BlockListReq,
    out: &mut Vec<u8>,
) {
    let deadline = req.timeout.map(|d| tokio::time::Instant::now() + d);
    let (waiter_id, wake) = shared.db.list_waiters.alloc();
    let mut guard = ListWaitGuard {
        db: &shared.db,
        keys: &req.keys,
        waiter_id,
        registered: false,
        popped: false,
    };
    loop {
        for key in &req.keys {
            shared.db.list_waiters.register(key, waiter_id, &wake);
        }
        guard.registered = true;
        let clock = shared.db.clock();
        match try_pop_blocking(shared, &req.keys, req.left, clock) {
            PopBlock::Popped(key, val) => {
                guard.popped = true;
                reply::array(out, 2);
                reply::bulk(out, &key);
                reply::bulk(out, &val);
                return;
            }
            PopBlock::WrongType => {
                guard.popped = true;
                reply::wrong_type(out);
                return;
            }
            PopBlock::Empty => {}
        }
        match deadline {
            Some(dl) => {
                if tokio::time::Instant::now() >= dl {
                    reply::null_array(out, session.resp3);
                    return;
                }
                tokio::select! {
                    biased;
                    _ = wake.notified() => {}
                    _ = tokio::time::sleep_until(dl) => {
                        reply::null_array(out, session.resp3);
                        return;
                    }
                }
            }
            None => {
                wake.notified().await;
            }
        }
    }
}
