//! Replication commands: REPLICAOF / SLAVEOF, WAIT, REPLCONF, REPLSYNC.

use super::{BlockReq, Ctx, Shared};
use crate::protocol::{Args, reply};
use crate::util::{eq_ic, parse_i64};
use std::time::Duration;

/// Deferred blocking request returned by `WAIT <numreplicas> <timeout_ms>`.
pub struct BlockWaitReq {
    pub target_offset: u64,
    pub numreplicas: usize,
    pub timeout_ms: u64,
}

pub fn replicaof(c: &mut Ctx, args: &Args) {
    let arg1 = args.get(1);
    let arg2 = args.get(2);
    if eq_ic(arg1, "NO") && eq_ic(arg2, "ONE") {
        c.shared.repl.replicaof_no_one();
        return reply::ok(c.out);
    }
    let host = String::from_utf8_lossy(arg1).trim().to_string();
    if host.is_empty() {
        return reply::error(c.out, "ERR Invalid master host");
    }
    let Some(port) = parse_i64(arg2).filter(|&p| (1..=65535).contains(&p)) else {
        return reply::error(c.out, "ERR Invalid master port");
    };
    c.shared.repl.replicaof(host, port as u16);
    reply::ok(c.out);
}

pub fn replconf(c: &mut Ctx, args: &Args) {
    let mut i = 1;
    while i + 1 < args.len() {
        let key = args.get(i);
        let val = args.get(i + 1);
        if eq_ic(key, "listening-port") {
            let Some(port) = parse_i64(val).filter(|&p| (0..=65535).contains(&p)) else {
                return reply::error(c.out, "ERR Invalid listening-port");
            };
            if port > 0 {
                c.session.repl_port = Some(port as u16);
            }
        }
        i += 2;
    }
    reply::ok(c.out);
}

pub fn replsync(c: &mut Ctx, args: &Args) {
    if c.session.in_exec {
        return reply::error(c.out, "ERR REPLSYNC is not allowed inside MULTI");
    }
    let repl_id = String::from_utf8_lossy(args.get(1)).into_owned();
    let Some(offset) = parse_i64(args.get(2)) else {
        return reply::not_integer(c.out);
    };
    c.session.pending_replsync = Some((repl_id, offset));
}

pub fn wait(c: &mut Ctx, args: &Args) {
    let Some(numreplicas) = parse_i64(args.get(1)) else {
        return reply::not_integer(c.out);
    };
    let Some(timeout_ms) = parse_i64(args.get(2)) else {
        return reply::not_integer(c.out);
    };
    if numreplicas < 0 || timeout_ms < 0 {
        return reply::error(c.out, "ERR timeout is negative");
    }
    let numreplicas = numreplicas as usize;
    let target_offset = c.shared.repl.master_offset();
    let synced = c.shared.repl.count_acked(target_offset);
    if synced >= numreplicas || c.session.in_exec {
        return reply::int(c.out, synced as i64);
    }
    c.block = Some(BlockReq::Wait(BlockWaitReq {
        target_offset,
        numreplicas,
        timeout_ms: timeout_ms as u64,
    }));
}

pub async fn wait_block_wait(shared: &Shared, req: BlockWaitReq, out: &mut Vec<u8>) {
    let mut rx = shared.repl.ack_watch();
    rx.borrow_and_update();
    shared.repl.request_ack_all();

    let deadline = (req.timeout_ms > 0)
        .then(|| tokio::time::Instant::now() + Duration::from_millis(req.timeout_ms));

    loop {
        let count = shared.repl.count_acked(req.target_offset);
        if count >= req.numreplicas {
            reply::int(out, count as i64);
            return;
        }
        let changed = match deadline {
            Some(dl) => match tokio::time::timeout_at(dl, rx.changed()).await {
                Ok(res) => res.is_ok(),
                Err(_) => {
                    let final_count = shared.repl.count_acked(req.target_offset);
                    reply::int(out, final_count as i64);
                    return;
                }
            },
            None => rx.changed().await.is_ok(),
        };
        if !changed {
            let final_count = shared.repl.count_acked(req.target_offset);
            reply::int(out, final_count as i64);
            return;
        }
    }
}
