//! Redis Stream commands, consumer groups, and shard-lock-free `XREAD`/`XREADGROUP` blocking.

use super::{BlockReq, Ctx, Session, Shared};
use crate::persistence::WalOp;
use crate::protocol::{Args, reply};
use crate::store::stream::{
    GroupReadId, NoGroup, StreamEntryOut, StreamHistoryOut, StreamId, XClaimOpts, format_stream_id,
    parse_group_start_id, parse_range_bound, parse_stream_id, parse_xadd_id,
};
use crate::store::{Clock, Db, ObjAccess, OutOfMemory, ShardGuard};
use crate::util::{eq_ic, parse_i64};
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

fn write_stream_id_bulk(out: &mut Vec<u8>, id: StreamId) {
    let mut b1 = itoa::Buffer::new();
    let mut b2 = itoa::Buffer::new();
    let s1 = b1.format(id.0);
    let s2 = b2.format(id.1);
    reply::bulk_header(out, s1.len() + 1 + s2.len());
    out.extend_from_slice(s1.as_bytes());
    out.push(b'-');
    out.extend_from_slice(s2.as_bytes());
    out.extend_from_slice(b"\r\n");
}

fn write_entry(out: &mut Vec<u8>, id: StreamId, fields: &[(Vec<u8>, Vec<u8>)]) {
    reply::array(out, 2);
    write_stream_id_bulk(out, id);
    reply::array(out, fields.len() * 2);
    for (f, v) in fields {
        reply::bulk(out, f);
        reply::bulk(out, v);
    }
}

fn write_history_entry(
    out: &mut Vec<u8>,
    resp3: bool,
    id: StreamId,
    fields: Option<&[(Vec<u8>, Vec<u8>)]>,
) {
    reply::array(out, 2);
    write_stream_id_bulk(out, id);
    match fields {
        Some(f) => {
            reply::array(out, f.len() * 2);
            for (k, v) in f {
                reply::bulk(out, k);
                reply::bulk(out, v);
            }
        }
        None => reply::null(out, resp3),
    }
}

fn write_read_reply(out: &mut Vec<u8>, resp3: bool, streams: &[(Vec<u8>, Vec<StreamHistoryOut>)]) {
    if resp3 {
        reply::map(out, streams.len(), true);
    } else {
        reply::array(out, streams.len());
    }
    for (key, entries) in streams {
        if !resp3 {
            reply::array(out, 2);
        }
        reply::bulk(out, key);
        reply::array(out, entries.len());
        for (id, fields) in entries {
            write_history_entry(out, resp3, *id, fields.as_deref());
        }
    }
}

fn missing_key_xgroup_err(out: &mut Vec<u8>) {
    reply::error(
        out,
        "ERR The XGROUP subcommand requires the key to exist. Note that for CREATE you may want to use the MKSTREAM option to create an empty stream automatically.",
    );
}

fn nogroup_err(out: &mut Vec<u8>, key: &[u8], group: &[u8], suffix: &str) {
    reply::error(
        out,
        &format!(
            "NOGROUP No such key '{}' or consumer group '{}'{}",
            String::from_utf8_lossy(key),
            String::from_utf8_lossy(group),
            suffix
        ),
    );
}

/// Deferred blocking request for `XREAD` or `XREADGROUP`.
pub enum BlockStreamMode {
    Read {
        streams: Vec<(Vec<u8>, StreamId)>,
    },
    ReadGroup {
        group: Vec<u8>,
        consumer: Vec<u8>,
        streams: Vec<(Vec<u8>, GroupReadId)>,
        noack: bool,
    },
}

pub struct BlockStreamReq {
    pub mode: BlockStreamMode,
    pub count: Option<usize>,
    pub timeout: Option<Duration>,
}

impl BlockStreamReq {
    fn keys(&self) -> Vec<&[u8]> {
        match &self.mode {
            BlockStreamMode::Read { streams } => {
                streams.iter().map(|(k, _)| k.as_slice()).collect()
            }
            BlockStreamMode::ReadGroup { streams, .. } => {
                streams.iter().map(|(k, _)| k.as_slice()).collect()
            }
        }
    }
}

/// `XADD key [NOMKSTREAM] [MAXLEN [= | ~] threshold [LIMIT count]] (* | id) field value ...`
pub fn xadd(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let mut i = 2;
    let mut nomkstream = false;
    let mut maxlen: Option<(usize, bool)> = None;

    while i < args.len() {
        let tok = args.get(i);
        if eq_ic(tok, "NOMKSTREAM") {
            nomkstream = true;
            i += 1;
        } else if eq_ic(tok, "MAXLEN") {
            if i + 1 >= args.len() {
                return reply::syntax_error(c.out);
            }
            let mut approx = false;
            let next = args.get(i + 1);
            let thresh_idx = if next == b"=" {
                i + 2
            } else if next == b"~" {
                approx = true;
                i + 2
            } else {
                i + 1
            };
            if thresh_idx >= args.len() {
                return reply::syntax_error(c.out);
            }
            let Some(thresh) = parse_i64(args.get(thresh_idx)) else {
                return reply::not_integer(c.out);
            };
            if thresh < 0 {
                return reply::error(c.out, "ERR The MAXLEN argument must be >= 0.");
            }
            maxlen = Some((thresh as usize, approx));
            i = thresh_idx + 1;
            if i < args.len() && eq_ic(args.get(i), "LIMIT") {
                if !approx {
                    return reply::error(
                        c.out,
                        "ERR syntax error, LIMIT cannot be used without the special ~ option",
                    );
                }
                if i + 1 >= args.len() {
                    return reply::syntax_error(c.out);
                }
                let Some(lim) = parse_i64(args.get(i + 1)) else {
                    return reply::not_integer(c.out);
                };
                if lim < 0 {
                    return reply::error(c.out, "ERR The LIMIT argument must be >= 0.");
                }
                i += 2;
            }
        } else {
            break;
        }
    }

    if i >= args.len() {
        return reply::wrong_arity(c.out, "xadd");
    }
    let id_raw = args.get(i);
    i += 1;
    let rem = args.len() - i;
    if rem == 0 || !rem.is_multiple_of(2) {
        return reply::wrong_arity(c.out, "xadd");
    }
    let id_spec = match parse_xadd_id(id_raw) {
        Ok(id) => id,
        Err(msg) => return reply::error(c.out, msg),
    };

    let mut fields = Vec::with_capacity(rem / 2);
    let mut bytes = key.len() + 128;
    while i < args.len() {
        let f = args.get(i);
        let v = args.get(i + 1);
        bytes += 16 + f.len() + v.len();
        fields.push((f, v));
        i += 2;
    }

    if !nomkstream && let Err(err) = c.db.admit_prefix(key, bytes, c.clock) {
        return oom(c, err);
    }

    let (mut g, h) = c.db.lock_key(key);
    if !nomkstream && let Err(err) = g.admit(bytes, c.clock) {
        return oom(c, err);
    }
    let acc = access(&g, c.clock, !nomkstream);
    let maxlen_val = maxlen.map(|(m, _)| m);
    let now_ms = c.clock.ms;
    let res = g.with_stream(h, key, acc, |obj| {
        obj.with_stream_mut(|s| s.xadd(id_spec, &fields, maxlen_val, now_ms))
    });
    drop(g);

    match res {
        Err(_) => wrong(c),
        Ok(None) => reply::null(c.out, c.session.resp3),
        Ok(Some(Err(msg))) => reply::error(c.out, msg),
        Ok(Some(Ok(id))) => {
            if c.shared.persist.wants_wal() {
                let owned_fields = fields
                    .iter()
                    .map(|(f, v)| (f.to_vec(), v.to_vec()))
                    .collect();
                c.shared.persist.note(WalOp::StreamAdd {
                    key: key.to_vec(),
                    id,
                    fields: owned_fields,
                    maxlen: maxlen_val,
                });
            } else {
                c.shared.persist.note_change();
            }
            c.db.stream_waiters.notify_all(key);
            write_stream_id_bulk(c.out, id);
        }
    }
}

pub fn xlen(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| obj.stream().xlen());
    match res {
        Err(_) => wrong(c),
        Ok(Some(n)) => reply::int(c.out, n as i64),
        Ok(None) => reply::int(c.out, 0),
    }
}

pub fn xrange(c: &mut Ctx, args: &Args) {
    xrange_generic(c, args, false);
}

pub fn xrevrange(c: &mut Ctx, args: &Args) {
    xrange_generic(c, args, true);
}

fn xrange_generic(c: &mut Ctx, args: &Args, rev: bool) {
    let count = match args.len() {
        4 => None,
        6 if eq_ic(args.get(4), "COUNT") => match parse_i64(args.get(5)) {
            Some(n) if n >= 0 => Some(n as usize),
            Some(_) => return reply::error(c.out, "ERR value is not an integer or out of range"),
            None => return reply::not_integer(c.out),
        },
        _ => return reply::syntax_error(c.out),
    };

    let (start_res, end_res) = if rev {
        (
            parse_range_bound(args.get(3), false),
            parse_range_bound(args.get(2), true),
        )
    } else {
        (
            parse_range_bound(args.get(2), false),
            parse_range_bound(args.get(3), true),
        )
    };
    let (start, start_excl) = match start_res {
        Ok(v) => v,
        Err(msg) => return reply::error(c.out, msg),
    };
    let (end, end_excl) = match end_res {
        Ok(v) => v,
        Err(msg) => return reply::error(c.out, msg),
    };

    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| {
        if rev {
            obj.stream()
                .xrevrange(end, end_excl, start, start_excl, count)
        } else {
            obj.stream().xrange(start, start_excl, end, end_excl, count)
        }
    });
    match res {
        Err(_) => wrong(c),
        Ok(None) => reply::array(c.out, 0),
        Ok(Some(entries)) => {
            reply::array(c.out, entries.len());
            for (id, fields) in entries {
                write_entry(c.out, id, &fields);
            }
        }
    }
}

pub fn xdel(c: &mut Ctx, args: &Args) {
    let mut ids = Vec::with_capacity(args.len() - 2);
    for a in args.iter().skip(2) {
        let Some(id) = parse_stream_id(a) else {
            return reply::error(
                c.out,
                "ERR Invalid stream ID specified as stream command argument",
            );
        };
        ids.push(id);
    }
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| obj.with_stream_mut(|s| s.xdel(&ids)));
    drop(g);
    match res {
        Err(_) => wrong(c),
        Ok(None) => reply::int(c.out, 0),
        Ok(Some(deleted)) => {
            if deleted > 0 {
                c.shared.persist.note(WalOp::StreamDel {
                    key: key.to_vec(),
                    ids,
                });
            }
            reply::int(c.out, deleted as i64);
        }
    }
}

pub fn xtrim(c: &mut Ctx, args: &Args) {
    if !eq_ic(args.get(2), "MAXLEN") {
        return reply::syntax_error(c.out);
    }
    let mut approx = false;
    let next = args.get(3);
    let thresh_idx = if next == b"=" {
        4
    } else if next == b"~" {
        approx = true;
        4
    } else {
        3
    };
    if thresh_idx >= args.len() {
        return reply::syntax_error(c.out);
    }
    let Some(thresh) = parse_i64(args.get(thresh_idx)) else {
        return reply::not_integer(c.out);
    };
    if thresh < 0 {
        return reply::error(c.out, "ERR The MAXLEN argument must be >= 0.");
    }
    let mut i = thresh_idx + 1;
    if i < args.len() {
        if eq_ic(args.get(i), "LIMIT") && i + 2 == args.len() {
            if !approx {
                return reply::error(
                    c.out,
                    "ERR syntax error, LIMIT cannot be used without the special ~ option",
                );
            }
            let Some(lim) = parse_i64(args.get(i + 1)) else {
                return reply::not_integer(c.out);
            };
            if lim < 0 {
                return reply::error(c.out, "ERR The LIMIT argument must be >= 0.");
            }
            i += 2;
        }
        if i != args.len() {
            return reply::syntax_error(c.out);
        }
    }
    let maxlen = thresh as usize;
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| {
        obj.with_stream_mut(|s| s.xtrim_maxlen(maxlen))
    });
    drop(g);
    match res {
        Err(_) => wrong(c),
        Ok(None) => reply::int(c.out, 0),
        Ok(Some(deleted)) => {
            if deleted > 0 {
                c.shared.persist.note(WalOp::StreamTrim {
                    key: key.to_vec(),
                    maxlen,
                });
            }
            reply::int(c.out, deleted as i64);
        }
    }
}

#[derive(Clone, Copy)]
enum XReadIdSpec {
    Dollar,
    Plus,
    Exact(StreamId),
}

/// `XREAD [COUNT count] [BLOCK ms] STREAMS key [key ...] id [id ...]`
pub fn xread(c: &mut Ctx, args: &Args) {
    let mut i = 1;
    let mut count: Option<usize> = None;
    let mut block: Option<Option<Duration>> = None;
    let mut saw_streams = false;

    while i < args.len() {
        let tok = args.get(i);
        if eq_ic(tok, "COUNT") {
            if i + 1 >= args.len() {
                return reply::syntax_error(c.out);
            }
            let Some(n) = parse_i64(args.get(i + 1)) else {
                return reply::not_integer(c.out);
            };
            if n < 0 {
                return reply::error(c.out, "ERR value is not an integer or out of range");
            }
            count = Some(n as usize);
            i += 2;
        } else if eq_ic(tok, "BLOCK") {
            if i + 1 >= args.len() {
                return reply::syntax_error(c.out);
            }
            let Some(ms) = parse_i64(args.get(i + 1)) else {
                return reply::not_integer(c.out);
            };
            if ms < 0 {
                return reply::error(c.out, "ERR timeout is negative");
            }
            block = Some(if ms == 0 {
                None
            } else {
                Some(Duration::from_millis(ms as u64))
            });
            i += 2;
        } else if eq_ic(tok, "STREAMS") {
            i += 1;
            saw_streams = true;
            break;
        } else {
            return reply::syntax_error(c.out);
        }
    }

    if !saw_streams {
        return reply::syntax_error(c.out);
    }
    let rem = args.len() - i;
    if rem < 2 || !rem.is_multiple_of(2) {
        return reply::error(
            c.out,
            "ERR Unbalanced 'xread' list of streams: for each stream key an ID or '$' must be specified.",
        );
    }
    let n = rem / 2;
    let mut specs = Vec::with_capacity(n);
    for k in 0..n {
        let key = args.get(i + k).to_vec();
        let raw_id = args.get(i + n + k);
        let id_spec = if raw_id == b"$" {
            XReadIdSpec::Dollar
        } else if raw_id == b"+" {
            XReadIdSpec::Plus
        } else if let Some(id) = parse_stream_id(raw_id) {
            XReadIdSpec::Exact(id)
        } else {
            return reply::error(
                c.out,
                "ERR Invalid stream ID specified as stream command argument",
            );
        };
        specs.push((key, id_spec));
    }

    let mut resolved = Vec::with_capacity(n);
    let mut results: Vec<(Vec<u8>, Vec<StreamHistoryOut>)> = Vec::new();
    for (key, id_spec) in &specs {
        let (mut g, h) = c.db.lock_key(key);
        let acc = access(&g, c.clock, false);
        let res = g.with_stream(h, key, acc, |obj| {
            let s = obj.stream();
            let after_id = match *id_spec {
                XReadIdSpec::Dollar => s.last_generated_id,
                XReadIdSpec::Plus => s
                    .entries
                    .last_key_value()
                    .map(|(&id, _)| id)
                    .unwrap_or((0, 0)),
                XReadIdSpec::Exact(id) => id,
            };
            let entries = match *id_spec {
                XReadIdSpec::Plus => s
                    .entries
                    .last_key_value()
                    .map(|(&id, _)| {
                        let before = (id.0, id.1.saturating_sub(1));
                        if id.1 > 0 {
                            s.xread_after(before, Some(1))
                        } else {
                            s.xrange(id, false, id, false, Some(1))
                        }
                    })
                    .unwrap_or_default(),
                _ => s.xread_after(after_id, count),
            };
            (after_id, entries)
        });
        drop(g);
        match res {
            Err(_) => return wrong(c),
            Ok(None) => {
                resolved.push((key.clone(), (0, 0)));
            }
            Ok(Some((after_id, entries))) => {
                resolved.push((key.clone(), after_id));
                if !entries.is_empty() {
                    let wrapped = entries.into_iter().map(|(id, f)| (id, Some(f))).collect();
                    results.push((key.clone(), wrapped));
                }
            }
        }
    }

    if !results.is_empty() {
        return write_read_reply(c.out, c.session.resp3, &results);
    }
    if let Some(timeout) = block
        && !c.session.in_exec
    {
        c.block = Some(BlockReq::Stream(BlockStreamReq {
            mode: BlockStreamMode::Read { streams: resolved },
            count,
            timeout,
        }));
    } else {
        reply::null_array(c.out, c.session.resp3);
    }
}

pub fn xgroup(c: &mut Ctx, args: &Args) {
    let sub = args.get(1).to_ascii_uppercase();
    match sub.as_slice() {
        b"CREATE" => xgroup_create(c, args),
        b"SETID" => xgroup_setid(c, args),
        b"DESTROY" => xgroup_destroy(c, args),
        b"CREATECONSUMER" => xgroup_createconsumer(c, args),
        b"DELCONSUMER" => xgroup_delconsumer(c, args),
        _ => reply::error(
            c.out,
            &format!(
                "ERR unknown subcommand or wrong number of arguments for '{}'. Try XGROUP HELP.",
                String::from_utf8_lossy(args.get(1))
            ),
        ),
    }
}

fn xgroup_create(c: &mut Ctx, args: &Args) {
    if args.len() < 5 {
        return reply::wrong_arity(c.out, "xgroup");
    }
    let key = args.get(2);
    let group = args.get(3);
    let id_spec = match parse_group_start_id(args.get(4)) {
        Ok(id) => id,
        Err(msg) => return reply::error(c.out, msg),
    };
    let mut mkstream = false;
    let mut i = 5;
    while i < args.len() {
        if eq_ic(args.get(i), "MKSTREAM") {
            mkstream = true;
            i += 1;
        } else if eq_ic(args.get(i), "ENTRIESREAD") && i + 1 < args.len() {
            if parse_i64(args.get(i + 1)).is_none() {
                return reply::not_integer(c.out);
            }
            i += 2;
        } else {
            return reply::syntax_error(c.out);
        }
    }

    if mkstream && let Err(err) = c.db.admit_prefix(key, key.len() + 128, c.clock) {
        return oom(c, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if mkstream && let Err(err) = g.admit(key.len() + 128, c.clock) {
        return oom(c, err);
    }
    let acc = access(&g, c.clock, mkstream);
    let res = g.with_stream(h, key, acc, |obj| {
        obj.with_stream_mut(|s| s.xgroup_create(group, id_spec))
    });
    drop(g);

    match res {
        Err(_) => wrong(c),
        Ok(None) => missing_key_xgroup_err(c.out),
        Ok(Some(Err(msg))) => reply::error(c.out, msg),
        Ok(Some(Ok(last_delivered_id))) => {
            c.shared.persist.note(WalOp::StreamGroupCreate {
                key: key.to_vec(),
                group: group.to_vec(),
                last_delivered_id,
                mkstream,
            });
            reply::ok(c.out);
        }
    }
}

fn xgroup_setid(c: &mut Ctx, args: &Args) {
    if args.len() < 5 {
        return reply::wrong_arity(c.out, "xgroup");
    }
    let key = args.get(2);
    let group = args.get(3);
    let id_spec = match parse_group_start_id(args.get(4)) {
        Ok(id) => id,
        Err(msg) => return reply::error(c.out, msg),
    };
    let mut i = 5;
    while i < args.len() {
        if eq_ic(args.get(i), "ENTRIESREAD") && i + 1 < args.len() {
            if parse_i64(args.get(i + 1)).is_none() {
                return reply::not_integer(c.out);
            }
            i += 2;
        } else {
            return reply::syntax_error(c.out);
        }
    }

    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| {
        obj.with_stream_mut(|s| s.xgroup_setid(group, id_spec))
    });
    drop(g);
    match res {
        Err(_) => wrong(c),
        Ok(None) => missing_key_xgroup_err(c.out),
        Ok(Some(Err(_))) => reply::error(
            c.out,
            &format!(
                "NOGROUP No such consumer group '{}' for key name '{}'",
                String::from_utf8_lossy(group),
                String::from_utf8_lossy(key)
            ),
        ),
        Ok(Some(Ok(last_delivered_id))) => {
            c.shared.persist.note(WalOp::StreamGroupSetId {
                key: key.to_vec(),
                group: group.to_vec(),
                last_delivered_id,
            });
            reply::ok(c.out);
        }
    }
}

fn xgroup_destroy(c: &mut Ctx, args: &Args) {
    if args.len() != 4 {
        return reply::wrong_arity(c.out, "xgroup");
    }
    let key = args.get(2);
    let group = args.get(3);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| {
        obj.with_stream_mut(|s| s.xgroup_destroy(group))
    });
    drop(g);
    match res {
        Err(_) => wrong(c),
        Ok(None) => missing_key_xgroup_err(c.out),
        Ok(Some(destroyed)) => {
            if destroyed > 0 {
                c.shared.persist.note(WalOp::StreamGroupDestroy {
                    key: key.to_vec(),
                    group: group.to_vec(),
                });
            }
            reply::int(c.out, destroyed as i64);
        }
    }
}

fn xgroup_createconsumer(c: &mut Ctx, args: &Args) {
    if args.len() != 5 {
        return reply::wrong_arity(c.out, "xgroup");
    }
    let key = args.get(2);
    let group = args.get(3);
    let consumer = args.get(4);
    let now_ms = c.clock.ms;
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| {
        obj.with_stream_mut(|s| s.xgroup_createconsumer(group, consumer, now_ms))
    });
    drop(g);
    match res {
        Err(_) => wrong(c),
        Ok(None) => missing_key_xgroup_err(c.out),
        Ok(Some(Err(NoGroup))) => reply::error(
            c.out,
            &format!(
                "NOGROUP No such consumer group '{}' for key name '{}'",
                String::from_utf8_lossy(group),
                String::from_utf8_lossy(key)
            ),
        ),
        Ok(Some(Ok(created))) => {
            if created > 0 {
                c.shared.persist.note(WalOp::StreamGroupCreateConsumer {
                    key: key.to_vec(),
                    group: group.to_vec(),
                    consumer: consumer.to_vec(),
                    now_ms,
                });
            }
            reply::int(c.out, created as i64);
        }
    }
}

fn xgroup_delconsumer(c: &mut Ctx, args: &Args) {
    if args.len() != 5 {
        return reply::wrong_arity(c.out, "xgroup");
    }
    let key = args.get(2);
    let group = args.get(3);
    let consumer = args.get(4);
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| {
        obj.with_stream_mut(|s| s.xgroup_delconsumer(group, consumer))
    });
    drop(g);
    match res {
        Err(_) => wrong(c),
        Ok(None) => missing_key_xgroup_err(c.out),
        Ok(Some(Err(NoGroup))) => reply::error(
            c.out,
            &format!(
                "NOGROUP No such consumer group '{}' for key name '{}'",
                String::from_utf8_lossy(group),
                String::from_utf8_lossy(key)
            ),
        ),
        Ok(Some(Ok(deleted))) => {
            c.shared.persist.note(WalOp::StreamGroupDelConsumer {
                key: key.to_vec(),
                group: group.to_vec(),
                consumer: consumer.to_vec(),
            });
            reply::int(c.out, deleted as i64);
        }
    }
}

/// `XREADGROUP GROUP group consumer [COUNT count] [BLOCK ms] [NOACK] STREAMS key [key ...] (id | >) [...]`
pub fn xreadgroup(c: &mut Ctx, args: &Args) {
    if !eq_ic(args.get(1), "GROUP") {
        return reply::syntax_error(c.out);
    }
    let group = args.get(2).to_vec();
    let consumer = args.get(3).to_vec();
    let mut i = 4;
    let mut count: Option<usize> = None;
    let mut block: Option<Option<Duration>> = None;
    let mut noack = false;
    let mut saw_streams = false;

    while i < args.len() {
        let tok = args.get(i);
        if eq_ic(tok, "COUNT") {
            if i + 1 >= args.len() {
                return reply::syntax_error(c.out);
            }
            let Some(n) = parse_i64(args.get(i + 1)) else {
                return reply::not_integer(c.out);
            };
            if n < 0 {
                return reply::error(c.out, "ERR value is not an integer or out of range");
            }
            count = Some(n as usize);
            i += 2;
        } else if eq_ic(tok, "BLOCK") {
            if i + 1 >= args.len() {
                return reply::syntax_error(c.out);
            }
            let Some(ms) = parse_i64(args.get(i + 1)) else {
                return reply::not_integer(c.out);
            };
            if ms < 0 {
                return reply::error(c.out, "ERR timeout is negative");
            }
            block = Some(if ms == 0 {
                None
            } else {
                Some(Duration::from_millis(ms as u64))
            });
            i += 2;
        } else if eq_ic(tok, "NOACK") {
            noack = true;
            i += 1;
        } else if eq_ic(tok, "STREAMS") {
            i += 1;
            saw_streams = true;
            break;
        } else {
            return reply::syntax_error(c.out);
        }
    }

    if !saw_streams {
        return reply::syntax_error(c.out);
    }
    let rem = args.len() - i;
    if rem < 2 || !rem.is_multiple_of(2) {
        return reply::error(
            c.out,
            "ERR Unbalanced 'xreadgroup' list of streams: for each stream key an ID or '>' must be specified.",
        );
    }
    let n = rem / 2;
    let mut streams = Vec::with_capacity(n);
    let mut has_new = false;
    for k in 0..n {
        let key = args.get(i + k).to_vec();
        let raw_id = args.get(i + n + k);
        let id_spec = if raw_id == b">" {
            has_new = true;
            GroupReadId::New
        } else if raw_id == b"$" {
            return reply::error(
                c.out,
                "ERR The $ ID is meaningless in the context of XREADGROUP: you want to read the history of this consumer by specifying a proper ID, or use the > ID to get new messages.",
            );
        } else if let Some(id) = parse_stream_id(raw_id) {
            GroupReadId::After(id)
        } else {
            return reply::error(
                c.out,
                "ERR Invalid stream ID specified as stream command argument",
            );
        };
        streams.push((key, id_spec));
    }

    match try_readgroup(c.shared, &group, &consumer, &streams, count, noack, c.clock) {
        ReadGroupAttempt::WrongType => wrong(c),
        ReadGroupAttempt::NoGroup(k) => {
            nogroup_err(c.out, &k, &group, " in XREADGROUP with GROUP option")
        }
        ReadGroupAttempt::Data(results) => write_read_reply(c.out, c.session.resp3, &results),
        ReadGroupAttempt::Empty => {
            if let Some(timeout) = block
                && has_new
                && !c.session.in_exec
            {
                c.block = Some(BlockReq::Stream(BlockStreamReq {
                    mode: BlockStreamMode::ReadGroup {
                        group,
                        consumer,
                        streams,
                        noack,
                    },
                    count,
                    timeout,
                }));
            } else {
                reply::null_array(c.out, c.session.resp3);
            }
        }
    }
}

enum ReadGroupAttempt {
    Data(Vec<(Vec<u8>, Vec<StreamHistoryOut>)>),
    Empty,
    WrongType,
    NoGroup(Vec<u8>),
}

fn try_readgroup(
    shared: &Shared,
    group: &[u8],
    consumer: &[u8],
    streams: &[(Vec<u8>, GroupReadId)],
    count: Option<usize>,
    noack: bool,
    clock: Clock,
) -> ReadGroupAttempt {
    let _repl_guard = shared.repl.enter_write();
    let mut results: Vec<(Vec<u8>, Vec<StreamHistoryOut>)> = Vec::new();
    let mut wal_ops: Vec<WalOp> = Vec::new();
    let now_ms = clock.ms;

    for (key, id_spec) in streams {
        let (mut g, h) = shared.db.lock_key(key);
        let acc = access(&g, clock, false);
        let res = g.with_stream(h, key, acc, |obj| match *id_spec {
            GroupReadId::New => obj
                .with_stream_mut(|s| s.xreadgroup_new(group, consumer, count, noack, now_ms))
                .map(|(entries, last_id)| {
                    (
                        true,
                        entries
                            .into_iter()
                            .map(|(id, f)| (id, Some(f)))
                            .collect::<Vec<_>>(),
                        last_id,
                    )
                }),
            GroupReadId::After(after_id) => obj
                .with_stream_mut(|s| s.xreadgroup_history(group, consumer, after_id, count, now_ms))
                .map(|entries| (false, entries, (0, 0))),
        });
        drop(g);
        match res {
            Err(_) => {
                for op in wal_ops {
                    shared.persist.note(op);
                }
                return ReadGroupAttempt::WrongType;
            }
            Ok(None) | Ok(Some(Err(NoGroup))) => {
                for op in wal_ops {
                    shared.persist.note(op);
                }
                return ReadGroupAttempt::NoGroup(key.clone());
            }
            Ok(Some(Ok((is_new, entries, last_id)))) => {
                if !is_new {
                    results.push((key.clone(), entries));
                } else if !entries.is_empty() {
                    let ids: Vec<StreamId> = entries.iter().map(|(id, _)| *id).collect();
                    wal_ops.push(WalOp::StreamGroupRead {
                        key: key.clone(),
                        group: group.to_vec(),
                        consumer: consumer.to_vec(),
                        ids,
                        last_delivered_id: last_id,
                        noack,
                        now_ms,
                    });
                    results.push((key.clone(), entries));
                }
            }
        }
    }

    for op in wal_ops {
        shared.persist.note(op);
    }

    if results.is_empty() {
        ReadGroupAttempt::Empty
    } else {
        ReadGroupAttempt::Data(results)
    }
}

pub fn xack(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let group = args.get(2);
    let mut ids = Vec::with_capacity(args.len() - 3);
    for a in args.iter().skip(3) {
        let Some(id) = parse_stream_id(a) else {
            return reply::error(
                c.out,
                "ERR Invalid stream ID specified as stream command argument",
            );
        };
        ids.push(id);
    }
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| {
        obj.with_stream_mut(|s| s.xack(group, &ids))
    });
    drop(g);
    match res {
        Err(_) => wrong(c),
        Ok(None) => reply::int(c.out, 0),
        Ok(Some(acked)) => {
            if acked > 0 {
                c.shared.persist.note(WalOp::StreamAck {
                    key: key.to_vec(),
                    group: group.to_vec(),
                    ids,
                });
            }
            reply::int(c.out, acked as i64);
        }
    }
}

pub fn xpending(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let group = args.get(2);

    if args.len() == 3 {
        let (mut g, h) = c.db.lock_key(key);
        let acc = access(&g, c.clock, false);
        let res = g.with_stream(h, key, acc, |obj| obj.stream().xpending_summary(group));
        return match res {
            Err(_) => wrong(c),
            Ok(None) | Ok(Some(Err(NoGroup))) => nogroup_err(c.out, key, group, ""),
            Ok(Some(Ok(sum))) => {
                reply::array(c.out, 4);
                reply::int(c.out, sum.count as i64);
                match sum.min_id {
                    Some(id) => write_stream_id_bulk(c.out, id),
                    None => reply::null(c.out, c.session.resp3),
                }
                match sum.max_id {
                    Some(id) => write_stream_id_bulk(c.out, id),
                    None => reply::null(c.out, c.session.resp3),
                }
                if sum.consumers.is_empty() {
                    reply::null_array(c.out, c.session.resp3);
                } else {
                    reply::array(c.out, sum.consumers.len());
                    for (name, cnt) in sum.consumers {
                        reply::array(c.out, 2);
                        reply::bulk(c.out, &name);
                        reply::bulk_int(c.out, cnt as i64);
                    }
                }
            }
        };
    }

    let mut i = 3;
    let mut min_idle_ms: Option<u64> = None;
    if i < args.len() && eq_ic(args.get(i), "IDLE") {
        if i + 1 >= args.len() {
            return reply::syntax_error(c.out);
        }
        let Some(ms) = parse_i64(args.get(i + 1)) else {
            return reply::not_integer(c.out);
        };
        if ms < 0 {
            return reply::error(c.out, "ERR value is not an integer or out of range");
        }
        min_idle_ms = Some(ms as u64);
        i += 2;
    }

    if args.len() != i + 3 && args.len() != i + 4 {
        return reply::syntax_error(c.out);
    }
    let (start, start_excl) = match parse_range_bound(args.get(i), false) {
        Ok(v) => v,
        Err(msg) => return reply::error(c.out, msg),
    };
    let (end, end_excl) = match parse_range_bound(args.get(i + 1), true) {
        Ok(v) => v,
        Err(msg) => return reply::error(c.out, msg),
    };
    let Some(count_i64) = parse_i64(args.get(i + 2)) else {
        return reply::not_integer(c.out);
    };
    let count = count_i64.max(0) as usize;
    let consumer = (args.len() == i + 4).then(|| args.get(i + 3));

    let now_ms = c.clock.ms;
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| {
        obj.stream().xpending_range(
            group,
            start,
            start_excl,
            end,
            end_excl,
            count,
            consumer,
            min_idle_ms,
            now_ms,
        )
    });
    match res {
        Err(_) => wrong(c),
        Ok(None) | Ok(Some(Err(NoGroup))) => nogroup_err(c.out, key, group, ""),
        Ok(Some(Ok(items))) => {
            reply::array(c.out, items.len());
            for item in items {
                reply::array(c.out, 4);
                write_stream_id_bulk(c.out, item.id);
                reply::bulk(c.out, &item.consumer);
                reply::int(c.out, item.idle_ms as i64);
                reply::int(c.out, item.delivery_count as i64);
            }
        }
    }
}

pub fn xclaim(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let group = args.get(2);
    let consumer = args.get(3);
    let Some(min_idle) = parse_i64(args.get(4)) else {
        return reply::error(c.out, "ERR Invalid min-idle-time argument for XCLAIM");
    };
    if min_idle < 0 {
        return reply::error(c.out, "ERR Invalid min-idle-time argument for XCLAIM");
    }
    let min_idle_ms = min_idle as u64;

    let mut ids = Vec::new();
    let mut i = 5;
    while i < args.len() {
        let tok = args.get(i);
        if eq_ic(tok, "IDLE")
            || eq_ic(tok, "TIME")
            || eq_ic(tok, "RETRYCOUNT")
            || eq_ic(tok, "FORCE")
            || eq_ic(tok, "JUSTID")
            || eq_ic(tok, "LASTID")
        {
            break;
        }
        let Some(id) = parse_stream_id(tok) else {
            return reply::error(
                c.out,
                "ERR Invalid stream ID specified as stream command argument",
            );
        };
        ids.push(id);
        i += 1;
    }
    if ids.is_empty() {
        return reply::wrong_arity(c.out, "xclaim");
    }

    let mut opts = XClaimOpts::default();
    while i < args.len() {
        let tok = args.get(i);
        if eq_ic(tok, "IDLE") {
            if i + 1 >= args.len() {
                return reply::syntax_error(c.out);
            }
            let Some(v) = parse_i64(args.get(i + 1)).filter(|&x| x >= 0) else {
                return reply::error(c.out, "ERR Invalid IDLE option argument for XCLAIM");
            };
            opts.idle_ms = Some(v as u64);
            i += 2;
        } else if eq_ic(tok, "TIME") {
            if i + 1 >= args.len() {
                return reply::syntax_error(c.out);
            }
            let Some(v) = parse_i64(args.get(i + 1)).filter(|&x| x >= 0) else {
                return reply::error(c.out, "ERR Invalid TIME option argument for XCLAIM");
            };
            opts.time_ms = Some(v as u64);
            i += 2;
        } else if eq_ic(tok, "RETRYCOUNT") {
            if i + 1 >= args.len() {
                return reply::syntax_error(c.out);
            }
            let Some(v) = parse_i64(args.get(i + 1)).filter(|&x| x >= 0) else {
                return reply::error(c.out, "ERR Invalid RETRYCOUNT option argument for XCLAIM");
            };
            opts.retrycount = Some(v as u64);
            i += 2;
        } else if eq_ic(tok, "FORCE") {
            opts.force = true;
            i += 1;
        } else if eq_ic(tok, "JUSTID") {
            opts.justid = true;
            i += 1;
        } else if eq_ic(tok, "LASTID") && i + 1 < args.len() {
            if parse_stream_id(args.get(i + 1)).is_none() {
                return reply::error(
                    c.out,
                    "ERR Invalid stream ID specified as stream command argument",
                );
            }
            i += 2;
        } else {
            return reply::syntax_error(c.out);
        }
    }

    let now_ms = c.clock.ms;
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| {
        obj.with_stream_mut(|s| s.xclaim(group, consumer, min_idle_ms, &ids, opts, now_ms))
    });
    drop(g);

    match res {
        Err(_) => wrong(c),
        Ok(None) | Ok(Some(Err(NoGroup))) => nogroup_err(c.out, key, group, ""),
        Ok(Some(Ok(out))) => {
            if !out.wal_updates.is_empty() || !out.wal_deletes.is_empty() {
                c.shared.persist.note(WalOp::StreamClaim {
                    key: key.to_vec(),
                    group: group.to_vec(),
                    consumer: consumer.to_vec(),
                    updates: out.wal_updates,
                    deletes: out.wal_deletes,
                    now_ms,
                });
            }
            reply::array(c.out, out.claimed.len());
            for (id, fields) in out.claimed {
                if opts.justid {
                    write_stream_id_bulk(c.out, id);
                } else {
                    write_entry(c.out, id, &fields);
                }
            }
        }
    }
}

pub fn xinfo(c: &mut Ctx, args: &Args) {
    let sub = args.get(1).to_ascii_uppercase();
    match (sub.as_slice(), args.len()) {
        (b"STREAM", 3) => xinfo_stream(c, args.get(2)),
        (b"GROUPS", 3) => xinfo_groups(c, args.get(2)),
        (b"CONSUMERS", 4) => xinfo_consumers(c, args.get(2), args.get(3)),
        _ => reply::error(
            c.out,
            &format!(
                "ERR unknown subcommand or wrong number of arguments for '{}'. Try XINFO HELP.",
                String::from_utf8_lossy(args.get(1))
            ),
        ),
    }
}

fn xinfo_stream(c: &mut Ctx, key: &[u8]) {
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| obj.stream().xinfo_stream());
    match res {
        Err(_) => wrong(c),
        Ok(None) => reply::error(c.out, "ERR no such key"),
        Ok(Some(info)) => {
            reply::map(c.out, 10, c.session.resp3);
            reply::bulk(c.out, b"length");
            reply::int(c.out, info.length as i64);
            reply::bulk(c.out, b"radix-tree-keys");
            reply::int(c.out, i64::from(info.length > 0));
            reply::bulk(c.out, b"radix-tree-nodes");
            reply::int(c.out, 1);
            reply::bulk(c.out, b"last-generated-id");
            reply::bulk(c.out, format_stream_id(info.last_generated_id).as_bytes());
            reply::bulk(c.out, b"max-deleted-entry-id");
            reply::bulk(
                c.out,
                format_stream_id(info.max_deleted_entry_id).as_bytes(),
            );
            reply::bulk(c.out, b"entries-added");
            reply::int(c.out, info.entries_added as i64);
            reply::bulk(c.out, b"recorded-first-entry-id");
            reply::bulk(
                c.out,
                format_stream_id(info.recorded_first_entry_id).as_bytes(),
            );
            reply::bulk(c.out, b"groups");
            reply::int(c.out, info.groups as i64);
            reply::bulk(c.out, b"first-entry");
            match info.first_entry {
                Some((id, f)) => write_entry(c.out, id, &f),
                None => reply::null(c.out, c.session.resp3),
            }
            reply::bulk(c.out, b"last-entry");
            match info.last_entry {
                Some((id, f)) => write_entry(c.out, id, &f),
                None => reply::null(c.out, c.session.resp3),
            }
        }
    }
}

fn xinfo_groups(c: &mut Ctx, key: &[u8]) {
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| obj.stream().xinfo_groups());
    match res {
        Err(_) => wrong(c),
        Ok(None) => reply::error(c.out, "ERR no such key"),
        Ok(Some(groups)) => {
            reply::array(c.out, groups.len());
            for grp in groups {
                reply::map(c.out, 6, c.session.resp3);
                reply::bulk(c.out, b"name");
                reply::bulk(c.out, &grp.name);
                reply::bulk(c.out, b"consumers");
                reply::int(c.out, grp.consumers as i64);
                reply::bulk(c.out, b"pending");
                reply::int(c.out, grp.pending as i64);
                reply::bulk(c.out, b"last-delivered-id");
                reply::bulk(c.out, format_stream_id(grp.last_delivered_id).as_bytes());
                reply::bulk(c.out, b"entries-read");
                reply::int(c.out, grp.entries_read as i64);
                reply::bulk(c.out, b"lag");
                reply::int(c.out, grp.lag as i64);
            }
        }
    }
}

fn xinfo_consumers(c: &mut Ctx, key: &[u8], group: &[u8]) {
    let now_ms = c.clock.ms;
    let (mut g, h) = c.db.lock_key(key);
    let acc = access(&g, c.clock, false);
    let res = g.with_stream(h, key, acc, |obj| {
        obj.stream().xinfo_consumers(group, now_ms)
    });
    match res {
        Err(_) => wrong(c),
        Ok(None) => reply::error(c.out, "ERR no such key"),
        Ok(Some(Err(NoGroup))) => nogroup_err(c.out, key, group, ""),
        Ok(Some(Ok(consumers))) => {
            reply::array(c.out, consumers.len());
            for cons in consumers {
                reply::map(c.out, 4, c.session.resp3);
                reply::bulk(c.out, b"name");
                reply::bulk(c.out, &cons.name);
                reply::bulk(c.out, b"pending");
                reply::int(c.out, cons.pending as i64);
                reply::bulk(c.out, b"idle");
                reply::int(c.out, cons.idle_ms as i64);
                reply::bulk(c.out, b"inactive");
                reply::int(c.out, cons.inactive_ms as i64);
            }
        }
    }
}

struct StreamWaitGuard<'a> {
    db: &'a Db,
    keys: Vec<Vec<u8>>,
    waiter_id: u64,
    registered: bool,
}

impl Drop for StreamWaitGuard<'_> {
    fn drop(&mut self) {
        if !self.registered {
            return;
        }
        for key in &self.keys {
            self.db.stream_waiters.unregister(key, self.waiter_id);
        }
    }
}

type StreamReadBatch = Vec<(Vec<u8>, Vec<StreamHistoryOut>)>;

enum ReadAttempt {
    Data(StreamReadBatch),
    Empty,
    WrongType,
}

fn try_read_blocking(
    shared: &Shared,
    streams: &[(Vec<u8>, StreamId)],
    count: Option<usize>,
    clock: Clock,
) -> ReadAttempt {
    let mut results: StreamReadBatch = Vec::new();
    for (key, after_id) in streams {
        let (mut g, h) = shared.db.lock_key(key);
        let acc = access(&g, clock, false);
        let res: Result<Option<Vec<StreamEntryOut>>, _> = g.with_stream(h, key, acc, |obj| {
            obj.stream().xread_after(*after_id, count)
        });
        drop(g);
        match res {
            Err(_) => return ReadAttempt::WrongType,
            Ok(None) => {}
            Ok(Some(entries)) if !entries.is_empty() => {
                let wrapped = entries.into_iter().map(|(id, f)| (id, Some(f))).collect();
                results.push((key.clone(), wrapped));
            }
            Ok(Some(_)) => {}
        }
    }
    if results.is_empty() {
        ReadAttempt::Empty
    } else {
        ReadAttempt::Data(results)
    }
}

/// Suspends a connection waiting on `XREAD BLOCK` / `XREADGROUP BLOCK` without holding shard locks.
pub async fn wait_block_stream(
    shared: &Shared,
    session: &Session,
    req: BlockStreamReq,
    out: &mut Vec<u8>,
) {
    let deadline = req.timeout.map(|d| tokio::time::Instant::now() + d);
    let (waiter_id, wake) = shared.db.stream_waiters.alloc();
    let keys: Vec<Vec<u8>> = req.keys().into_iter().map(|k| k.to_vec()).collect();
    let mut guard = StreamWaitGuard {
        db: &shared.db,
        keys,
        waiter_id,
        registered: false,
    };
    loop {
        for key in &guard.keys {
            shared.db.stream_waiters.register(key, waiter_id, &wake);
        }
        guard.registered = true;
        let clock = shared.db.clock();
        match &req.mode {
            BlockStreamMode::Read { streams } => {
                match try_read_blocking(shared, streams, req.count, clock) {
                    ReadAttempt::Data(results) => {
                        write_read_reply(out, session.resp3, &results);
                        return;
                    }
                    ReadAttempt::WrongType => {
                        reply::wrong_type(out);
                        return;
                    }
                    ReadAttempt::Empty => {}
                }
            }
            BlockStreamMode::ReadGroup {
                group,
                consumer,
                streams,
                noack,
            } => match try_readgroup(shared, group, consumer, streams, req.count, *noack, clock) {
                ReadGroupAttempt::Data(results) => {
                    write_read_reply(out, session.resp3, &results);
                    return;
                }
                ReadGroupAttempt::WrongType => {
                    reply::wrong_type(out);
                    return;
                }
                ReadGroupAttempt::NoGroup(k) => {
                    nogroup_err(out, &k, group, " in XREADGROUP with GROUP option");
                    return;
                }
                ReadGroupAttempt::Empty => {}
            },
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
