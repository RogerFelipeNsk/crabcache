//! Redis Cluster commands: CLUSTER ..., ASKING, READONLY, READWRITE, DUMP, RESTORE, MIGRATE.

use super::{BlockReq, Ctx, Shared};
use crate::cluster::FailoverMode;
use crate::cluster::slot::{SLOTS, key_slot};
use crate::persistence::crc::crc32c;
use crate::persistence::{WalOp, bounded_vec};
use crate::protocol::{Args, reply};
use crate::store::entry::{ENTRY_OVERHEAD, MAX_KEY_LEN};
use crate::store::{Clock, Db, Entry, ObjAccess, ObjKind, StreamGroupSnap, StreamSnap};
use crate::util::{eq_ic, parse_i64};
use bytes::{Buf, BytesMut};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const DUMP_MAGIC: &[u8; 4] = b"CRBD";
const DUMP_VER: u8 = 1;

pub struct BlockMigrateReq {
    pub host: String,
    pub port: u16,
    pub timeout_ms: u64,
    pub copy: bool,
    pub replace: bool,
    pub auth: Option<(Option<Vec<u8>>, Vec<u8>)>,
    /// `(key, ttl_ms, serialized_dump_payload)`.
    pub items: Vec<(Vec<u8>, u64, Vec<u8>)>,
}

pub fn cluster(c: &mut Ctx, args: &Args) {
    if !c.shared.cluster.is_enabled() {
        return reply::error(c.out, "ERR This instance has cluster support disabled");
    }
    let sub = args.get(1).to_ascii_uppercase();
    match (sub.as_slice(), args.len()) {
        (b"INFO", 2) => {
            let info = c.shared.cluster.format_info();
            reply::verbatim_text(c.out, info.as_bytes(), c.session.resp3);
        }
        (b"MYID", 2) => {
            reply::bulk(c.out, c.shared.cluster.my_id().as_bytes());
        }
        (b"KEYSLOT", 3) => {
            let slot = key_slot(args.get(2));
            reply::int(c.out, i64::from(slot));
        }
        (b"NODES", 2) => {
            let nodes = c.shared.cluster.format_nodes();
            reply::verbatim_text(c.out, nodes.as_bytes(), c.session.resp3);
        }
        (b"SLOTS", 2) => {
            let slots = c.shared.cluster.slots_snapshot();
            reply::array(c.out, slots.len());
            for (start, end, master, replicas) in slots {
                reply::array(c.out, 3 + replicas.len());
                reply::int(c.out, i64::from(start));
                reply::int(c.out, i64::from(end));
                reply::array(c.out, 3);
                reply::bulk(c.out, master.ip.as_bytes());
                reply::int(c.out, i64::from(master.port));
                reply::bulk(c.out, master.id.as_bytes());
                for rep in replicas {
                    reply::array(c.out, 3);
                    reply::bulk(c.out, rep.ip.as_bytes());
                    reply::int(c.out, i64::from(rep.port));
                    reply::bulk(c.out, rep.id.as_bytes());
                }
            }
        }
        (b"SHARDS", 2) => {
            let shards = c.shared.cluster.shards_snapshot();
            reply::array(c.out, shards.len());
            for (ranges, nodes) in shards {
                reply::map(c.out, 2, c.session.resp3);
                reply::bulk(c.out, b"slots");
                reply::array(c.out, ranges.len() * 2);
                for (s, e) in ranges {
                    reply::int(c.out, i64::from(s));
                    reply::int(c.out, i64::from(e));
                }
                reply::bulk(c.out, b"nodes");
                reply::array(c.out, nodes.len());
                for n in nodes {
                    reply::map(c.out, 7, c.session.resp3);
                    reply::bulk(c.out, b"id");
                    reply::bulk(c.out, n.id.as_bytes());
                    reply::bulk(c.out, b"port");
                    reply::int(c.out, i64::from(n.port));
                    reply::bulk(c.out, b"ip");
                    reply::bulk(c.out, n.ip.as_bytes());
                    reply::bulk(c.out, b"endpoint");
                    reply::bulk(c.out, n.ip.as_bytes());
                    reply::bulk(c.out, b"role");
                    reply::bulk(
                        c.out,
                        match n.role {
                            crate::cluster::NodeRole::Primary => b"master",
                            crate::cluster::NodeRole::Replica => b"replica",
                        },
                    );
                    reply::bulk(c.out, b"replication-offset");
                    reply::int(c.out, n.repl_offset as i64);
                    reply::bulk(c.out, b"health");
                    let health = if n.fail { "failed" } else { "online" };
                    reply::bulk(c.out, health.as_bytes());
                }
            }
        }
        (b"ADDSLOTS", n) if n >= 3 => {
            let mut slots = Vec::with_capacity(n - 2);
            for arg in args.iter().skip(2) {
                match parse_slot(arg) {
                    Some(s) => slots.push(s),
                    None => return reply::error(c.out, "ERR Invalid or out of range slot"),
                }
            }
            match c.shared.cluster.add_slots(&slots) {
                Ok(()) => reply::ok(c.out),
                Err(e) => reply::error(c.out, &e),
            }
        }
        (b"ADDSLOTSRANGE", n) if n >= 4 && n.is_multiple_of(2) => {
            let mut ranges = Vec::with_capacity((n - 2) / 2);
            for i in (2..n).step_by(2) {
                let Some(s) = parse_slot(args.get(i)) else {
                    return reply::error(c.out, "ERR Invalid or out of range slot");
                };
                let Some(e) = parse_slot(args.get(i + 1)) else {
                    return reply::error(c.out, "ERR Invalid or out of range slot");
                };
                if s > e {
                    return reply::error(
                        c.out,
                        &format!("ERR start slot number {s} is greater than end slot number {e}"),
                    );
                }
                ranges.push((s, e));
            }
            match c.shared.cluster.add_slot_ranges(&ranges) {
                Ok(()) => reply::ok(c.out),
                Err(e) => reply::error(c.out, &e),
            }
        }
        (b"DELSLOTS", n) if n >= 3 => {
            let mut slots = Vec::with_capacity(n - 2);
            for arg in args.iter().skip(2) {
                match parse_slot(arg) {
                    Some(s) => slots.push(s),
                    None => return reply::error(c.out, "ERR Invalid or out of range slot"),
                }
            }
            match c.shared.cluster.del_slots(&slots) {
                Ok(()) => reply::ok(c.out),
                Err(e) => reply::error(c.out, &e),
            }
        }
        (b"DELSLOTSRANGE", n) if n >= 4 && n.is_multiple_of(2) => {
            let mut slots = Vec::new();
            for i in (2..n).step_by(2) {
                let Some(s) = parse_slot(args.get(i)) else {
                    return reply::error(c.out, "ERR Invalid or out of range slot");
                };
                let Some(e) = parse_slot(args.get(i + 1)) else {
                    return reply::error(c.out, "ERR Invalid or out of range slot");
                };
                if s > e {
                    return reply::error(c.out, "ERR Invalid or out of range slot");
                }
                slots.extend(s..=e);
            }
            match c.shared.cluster.del_slots(&slots) {
                Ok(()) => reply::ok(c.out),
                Err(e) => reply::error(c.out, &e),
            }
        }
        (b"MEET", 4 | 5) => {
            let ip = String::from_utf8_lossy(args.get(2)).trim().to_string();
            let allow_loopback = c.shared.cluster.allow_loopback_peers();
            if !ip
                .parse::<std::net::IpAddr>()
                .is_ok_and(|addr| crate::cluster::is_valid_cluster_ip(addr, allow_loopback))
            {
                return reply::error(c.out, "ERR Invalid node address specified");
            }
            let Some(port) = parse_i64(args.get(3)).filter(|&p| (1..=65535).contains(&p)) else {
                return reply::error(c.out, "ERR Invalid node port specified");
            };
            let bus_port = if args.len() == 5 {
                let Some(bp) = parse_i64(args.get(4)).filter(|&p| (1..=65535).contains(&p)) else {
                    return reply::error(c.out, "ERR Invalid node bus port specified");
                };
                bp as u16
            } else {
                let Some(bp) = crate::cluster::default_bus_port(port as u16) else {
                    return reply::error(c.out, "ERR Invalid bus port (port + 10000 overflows)");
                };
                bp
            };
            c.shared.cluster.meet(ip, port as u16, bus_port);
            reply::ok(c.out);
        }
        (b"REPLICATE", 3) => {
            let master_id = String::from_utf8_lossy(args.get(2)).into_owned();
            match c.shared.cluster.replicate(c.shared, &master_id) {
                Ok(()) => reply::ok(c.out),
                Err(e) => reply::error(c.out, &e),
            }
        }
        (b"SETSLOT", 4 | 5) => {
            let Some(slot) = parse_slot(args.get(2)) else {
                return reply::error(c.out, "ERR Invalid or out of range slot");
            };
            let action = args.get(3).to_ascii_uppercase();
            match (action.as_slice(), args.len()) {
                (b"IMPORTING", 5) => {
                    let node_id = String::from_utf8_lossy(args.get(4)).into_owned();
                    match c.shared.cluster.set_slot_importing(slot, &node_id) {
                        Ok(()) => reply::ok(c.out),
                        Err(e) => reply::error(c.out, &e),
                    }
                }
                (b"MIGRATING", 5) => {
                    let node_id = String::from_utf8_lossy(args.get(4)).into_owned();
                    match c.shared.cluster.set_slot_migrating(slot, &node_id) {
                        Ok(()) => reply::ok(c.out),
                        Err(e) => reply::error(c.out, &e),
                    }
                }
                (b"STABLE", 4) => match c.shared.cluster.set_slot_stable(slot) {
                    Ok(()) => reply::ok(c.out),
                    Err(e) => reply::error(c.out, &e),
                },
                (b"NODE", 5) => {
                    let node_id = String::from_utf8_lossy(args.get(4)).into_owned();
                    match c.shared.cluster.set_slot_node(slot, &node_id) {
                        Ok(()) => reply::ok(c.out),
                        Err(e) => reply::error(c.out, &e),
                    }
                }
                _ => reply::error(c.out, "ERR Invalid CLUSTER SETSLOT action or arity"),
            }
        }
        (b"COUNTKEYSINSLOT", 3) => {
            let Some(slot) = parse_slot(args.get(2)) else {
                return reply::error(c.out, "ERR Invalid or out of range slot");
            };
            let mut count = 0i64;
            visit_slot_keys(c.db, c.clock.ms, slot, |_| {
                count += 1;
                true
            });
            reply::int(c.out, count);
        }
        (b"GETKEYSINSLOT", 4) => {
            let Some(slot) = parse_slot(args.get(2)) else {
                return reply::error(c.out, "ERR Invalid or out of range slot");
            };
            let Some(count) = parse_i64(args.get(3)).filter(|&n| n >= 0) else {
                return reply::not_integer(c.out);
            };
            let limit = count as usize;
            let mut keys = Vec::new();
            if limit > 0 {
                visit_slot_keys(c.db, c.clock.ms, slot, |k| {
                    keys.push(k.to_vec());
                    keys.len() < limit
                });
            }
            reply::array(c.out, keys.len());
            for k in keys {
                reply::bulk(c.out, &k);
            }
        }
        (b"FAILOVER", 2 | 3) => {
            let mode = if args.len() == 2 {
                FailoverMode::Graceful
            } else if eq_ic(args.get(2), "FORCE") {
                FailoverMode::Force
            } else if eq_ic(args.get(2), "TAKEOVER") {
                FailoverMode::Takeover
            } else {
                return reply::syntax_error(c.out);
            };
            match c.shared.cluster.start_manual_failover(c.shared, mode) {
                Ok(()) => reply::ok(c.out),
                Err(e) => reply::error(c.out, &e),
            }
        }
        (b"BUMPEPOCH", 2) => {
            let (bumped, epoch) = c.shared.cluster.bump_epoch();
            let prefix = if bumped { "BUMPED" } else { "STILL" };
            reply::simple(c.out, format!("{prefix} {epoch}").as_bytes());
        }
        _ => reply::error(
            c.out,
            &format!(
                "ERR unknown subcommand or wrong number of arguments for '{}'. Try CLUSTER HELP.",
                String::from_utf8_lossy(args.get(1))
            ),
        ),
    }
}

pub fn asking(c: &mut Ctx, _args: &Args) {
    if !c.shared.cluster.is_enabled() {
        return reply::error(c.out, "ERR This instance has cluster support disabled");
    }
    c.session.asking = true;
    reply::ok(c.out);
}

pub fn readonly(c: &mut Ctx, _args: &Args) {
    if !c.shared.cluster.is_enabled() {
        return reply::error(c.out, "ERR This instance has cluster support disabled");
    }
    c.session.read_only = true;
    reply::ok(c.out);
}

pub fn readwrite(c: &mut Ctx, _args: &Args) {
    if !c.shared.cluster.is_enabled() {
        return reply::error(c.out, "ERR This instance has cluster support disabled");
    }
    c.session.read_only = false;
    reply::ok(c.out);
}

pub fn dump(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    match serialize_key(c.db, key, c.clock.ms) {
        Some((_ttl_ms, payload)) => reply::bulk(c.out, &payload),
        None => reply::null(c.out, c.session.resp3),
    }
}

pub fn restore(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let Some(ttl) = parse_i64(args.get(2)).filter(|&t| t >= 0) else {
        return reply::error(c.out, "ERR Invalid TTL value, must be >= 0");
    };
    let payload = args.get(3);
    let mut replace = false;
    let mut absttl = false;
    for opt in args.iter().skip(4) {
        if eq_ic(opt, "REPLACE") {
            replace = true;
        } else if eq_ic(opt, "ABSTTL") {
            absttl = true;
        } else {
            return reply::syntax_error(c.out);
        }
    }
    let expire_at = if ttl == 0 {
        0
    } else if absttl {
        ttl as u64
    } else {
        c.clock.ms.saturating_add(ttl as u64)
    };
    match restore_key(c.db, key, expire_at, payload, replace, c.clock) {
        Ok(wal_ops) => {
            for op in wal_ops {
                c.shared.persist.note(op);
            }
            reply::ok(c.out);
        }
        Err(e) => reply::error(c.out, &e),
    }
}

pub fn migrate(c: &mut Ctx, args: &Args) {
    if c.session.in_exec {
        return reply::error(c.out, "ERR MIGRATE is not allowed inside MULTI");
    }
    let host = String::from_utf8_lossy(args.get(1)).trim().to_string();
    if host.is_empty() {
        return reply::error(c.out, "ERR Invalid host");
    }
    let Some(port) = parse_i64(args.get(2)).filter(|&p| (1..=65535).contains(&p)) else {
        return reply::error(c.out, "ERR Invalid port");
    };
    let key_arg = args.get(3);
    let Some(db_idx) = parse_i64(args.get(4)) else {
        return reply::not_integer(c.out);
    };
    if db_idx != 0 {
        return reply::error(c.out, "ERR DB index is out of range");
    }
    let Some(timeout_raw) = parse_i64(args.get(5)) else {
        return reply::not_integer(c.out);
    };
    let timeout_ms = if timeout_raw <= 0 {
        5000
    } else {
        timeout_raw as u64
    };

    let mut copy = false;
    let mut replace = false;
    let mut auth: Option<(Option<Vec<u8>>, Vec<u8>)> = None;
    let mut keys: Vec<Vec<u8>> = Vec::new();
    let mut has_keys_opt = false;

    let mut i = 6;
    while i < args.len() {
        let opt = args.get(i);
        if eq_ic(opt, "COPY") {
            copy = true;
            i += 1;
        } else if eq_ic(opt, "REPLACE") {
            replace = true;
            i += 1;
        } else if eq_ic(opt, "AUTH") && i + 1 < args.len() {
            auth = Some((None, args.get(i + 1).to_vec()));
            i += 2;
        } else if eq_ic(opt, "AUTH2") && i + 2 < args.len() {
            auth = Some((Some(args.get(i + 1).to_vec()), args.get(i + 2).to_vec()));
            i += 3;
        } else if eq_ic(opt, "KEYS") {
            has_keys_opt = true;
            if !key_arg.is_empty() {
                return reply::error(
                    c.out,
                    "ERR When using MIGRATE KEYS option, the key argument must be set to the empty string",
                );
            }
            for k in args.iter().skip(i + 1) {
                keys.push(k.to_vec());
            }
            break;
        } else {
            return reply::syntax_error(c.out);
        }
    }

    if !has_keys_opt && !key_arg.is_empty() {
        keys.push(key_arg.to_vec());
    }
    if keys.is_empty() {
        return reply::simple(c.out, b"NOKEY");
    }
    if c.shared.cluster.is_enabled() {
        let first_slot = key_slot(&keys[0]);
        for k in &keys[1..] {
            if key_slot(k) != first_slot {
                return reply::error(
                    c.out,
                    "CROSSSLOT Keys in request don't hash to the same slot",
                );
            }
        }
    }

    let mut items = Vec::new();
    for k in keys {
        if let Some((ttl_ms, payload)) = serialize_key(c.db, &k, c.clock.ms) {
            items.push((k, ttl_ms, payload));
        }
    }
    if items.is_empty() {
        return reply::simple(c.out, b"NOKEY");
    }

    c.block = Some(BlockReq::Migrate(BlockMigrateReq {
        host,
        port: port as u16,
        timeout_ms,
        copy,
        replace,
        auth,
        items,
    }));
}

pub async fn wait_block_migrate(shared: &Shared, req: BlockMigrateReq, out: &mut Vec<u8>) {
    let deadline = Duration::from_millis(req.timeout_ms);
    let res = tokio::time::timeout(deadline, execute_migrate(shared, &req)).await;
    match res {
        Ok(Ok(())) => {
            if !req.copy {
                let now_ms = shared.db.clock().ms;
                for (key, _, _) in &req.items {
                    let (mut g, h) = shared.db.lock_key(key);
                    let existed = g.take_key(h, key, now_ms).is_some();
                    drop(g);
                    if existed {
                        shared.persist.note(WalOp::Del { key: key.clone() });
                    }
                }
            }
            reply::ok(out);
        }
        Ok(Err(e)) => reply::error(out, &e),
        Err(_) => reply::error(out, "IOERR error or timeout reading from target instance"),
    }
}

async fn execute_migrate(shared: &Shared, req: &BlockMigrateReq) -> Result<(), String> {
    let mut stream = TcpStream::connect((req.host.as_str(), req.port))
        .await
        .map_err(|e| format!("IOERR failed to connect to target {}: {e}", req.host))?;
    stream
        .set_nodelay(true)
        .map_err(|e| format!("IOERR nodelay: {e}"))?;

    let mut buf = BytesMut::with_capacity(4096);

    if let Some((user, pass)) = &req.auth {
        let cmd = match user {
            Some(u) => encode_resp(&[b"AUTH", u.as_slice(), pass.as_slice()]),
            None => encode_resp(&[b"AUTH", pass.as_slice()]),
        };
        stream
            .write_all(&cmd)
            .await
            .map_err(|e| format!("IOERR write auth: {e}"))?;
        stream
            .flush()
            .await
            .map_err(|e| format!("IOERR flush auth: {e}"))?;
        let line = read_resp_line(&mut stream, &mut buf).await?;
        if !line.starts_with(b"+OK") {
            return Err(format!(
                "ERR target AUTH failed: {}",
                String::from_utf8_lossy(&line)
            ));
        }
    }

    let send_asking = shared.cluster.is_enabled();
    let mut wire = Vec::new();
    for (key, ttl_ms, payload) in &req.items {
        if send_asking {
            wire.extend_from_slice(&encode_resp(&[b"ASKING"]));
        }
        let ttl_str = ttl_ms.to_string();
        if req.replace {
            wire.extend_from_slice(&encode_resp(&[
                b"RESTORE",
                key.as_slice(),
                ttl_str.as_bytes(),
                payload.as_slice(),
                b"REPLACE",
            ]));
        } else {
            wire.extend_from_slice(&encode_resp(&[
                b"RESTORE",
                key.as_slice(),
                ttl_str.as_bytes(),
                payload.as_slice(),
            ]));
        }
    }

    stream
        .write_all(&wire)
        .await
        .map_err(|e| format!("IOERR write migrate payload: {e}"))?;
    stream
        .flush()
        .await
        .map_err(|e| format!("IOERR flush migrate payload: {e}"))?;

    for _ in &req.items {
        if send_asking {
            let ask_reply = read_resp_line(&mut stream, &mut buf).await?;
            if ask_reply.starts_with(b"-")
                && !ask_reply
                    .windows(b"cluster support disabled".len())
                    .any(|w| w == b"cluster support disabled")
            {
                return Err(String::from_utf8_lossy(&ask_reply[1..]).into_owned());
            }
        }
        let restore_reply = read_resp_line(&mut stream, &mut buf).await?;
        if !restore_reply.starts_with(b"+OK") {
            let msg = restore_reply
                .strip_prefix(b"-")
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_else(|| {
                    format!(
                        "ERR unexpected target response: {}",
                        String::from_utf8_lossy(&restore_reply)
                    )
                });
            return Err(msg);
        }
    }
    Ok(())
}

fn encode_resp(args: &[&[u8]]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", args.len()).into_bytes();
    for a in args {
        out.extend_from_slice(format!("${}\r\n", a.len()).as_bytes());
        out.extend_from_slice(a);
        out.extend_from_slice(b"\r\n");
    }
    out
}

async fn read_resp_line(stream: &mut TcpStream, buf: &mut BytesMut) -> Result<Vec<u8>, String> {
    loop {
        if let Some(pos) = buf.windows(2).position(|w| w == b"\r\n") {
            let line = buf[..pos].to_vec();
            buf.advance(pos + 2);
            return Ok(line);
        }
        if buf.len() > 64 * 1024 {
            return Err("IOERR target response line too long".into());
        }
        let n = stream
            .read_buf(buf)
            .await
            .map_err(|e| format!("IOERR read target response: {e}"))?;
        if n == 0 {
            return Err("IOERR target closed connection during MIGRATE".into());
        }
    }
}

fn parse_slot(raw: &[u8]) -> Option<u16> {
    parse_i64(raw)
        .filter(|&s| (0..SLOTS as i64).contains(&s))
        .map(|s| s as u16)
}

fn visit_slot_keys(db: &Db, now_ms: u64, slot: u16, mut f: impl FnMut(&[u8]) -> bool) {
    for s in 0..db.shard_count() {
        let mut g = db.lock(s);
        for idx in 0..g.entries().len() {
            if g.is_entry_invalidated(idx) {
                continue;
            }
            let e = g.entry(idx);
            if !e.is_expired(now_ms) && key_slot(e.key()) == slot && !f(e.key()) {
                return;
            }
        }
        for idx in 0..g.object_len() {
            if g.is_object_invalidated(idx) {
                continue;
            }
            let expire = g.object_expire_at(idx);
            let key = g.object_key(idx);
            if (expire == 0 || expire > now_ms) && key_slot(key) == slot && !f(key) {
                return;
            }
        }
        if g.has_spilled() {
            for key in g.spilled_keys_snapshot() {
                if key_slot(&key) == slot && g.lookup_spilled(&key, now_ms) && !f(&key) {
                    return;
                }
            }
        }
    }
}

/// Serializes a live key (String/CrabPack/Spilled, Hash, ZSet, List, Set, Stream) into a compact
/// CRC32c-protected payload along with its remaining TTL in milliseconds (`0` = no expiry).
fn serialize_key(db: &Db, key: &[u8], now_ms: u64) -> Option<(u64, Vec<u8>)> {
    let (mut g, h) = db.lock_key(key);
    let mut body = Vec::new();
    body.extend_from_slice(DUMP_MAGIC);
    body.push(DUMP_VER);

    let expire_at = if let Some(i) = g.lookup(h, key, now_ms) {
        let e = g.entry(i);
        let exp = e.expire_at();
        let plain = db.codec.with_value(e, |v| v.to_vec()).ok()?;
        body.push(1); // String
        put_bytes(&mut body, &plain);
        exp
    } else if g.lookup_spilled(key, now_ms) {
        let loc = g.spilled_loc(key)?.clone();
        let rec = g.read_spilled_loc(&loc, key).ok()?;
        let plain = match loc.packed {
            Some(p) => db
                .codec
                .with_packed_value(p, &rec.stored, |v| v.to_vec())
                .ok()?,
            None => rec.stored,
        };
        body.push(1); // String
        put_bytes(&mut body, &plain);
        loc.expire_at
    } else {
        let i = g.lookup_object(h, key, now_ms)?;
        let exp = g.object_expire_at(i);
        let kind = g.object_kind(i);
        drop(g);
        let access = ObjAccess {
            now_ms,
            meta: 0,
            policy: db.policy(),
            clock: db.clock(),
            create: false,
        };
        let (mut g2, h2) = db.lock_key(key);
        match kind {
            ObjKind::Hash => {
                let mut fields = Vec::new();
                g2.with_hash(h2, key, access, |obj| {
                    fields = obj.hash_fields();
                })
                .ok()
                .flatten()?;
                let live: Vec<_> = fields
                    .into_iter()
                    .filter(|(_, _, fexp)| *fexp == 0 || *fexp > now_ms)
                    .collect();
                body.push(2); // Hash
                put_u32(&mut body, live.len() as u32);
                for (name, val, fexp) in live {
                    put_bytes(&mut body, &name);
                    put_bytes(&mut body, &val);
                    put_u64(&mut body, fexp);
                }
            }
            ObjKind::ZSet => {
                let mut members = Vec::new();
                g2.with_zset(h2, key, access, |obj| {
                    members = obj.zset_members();
                })
                .ok()
                .flatten()?;
                body.push(3); // ZSet
                put_u32(&mut body, members.len() as u32);
                for (m, bits) in members {
                    put_bytes(&mut body, &m);
                    put_u64(&mut body, bits);
                }
            }
            ObjKind::List => {
                let mut elems = Vec::new();
                g2.with_list(h2, key, access, |obj| {
                    elems = obj.list_elements();
                })
                .ok()
                .flatten()?;
                body.push(4); // List
                put_u32(&mut body, elems.len() as u32);
                for e in elems {
                    put_bytes(&mut body, &e);
                }
            }
            ObjKind::Set => {
                let mut members = Vec::new();
                g2.with_set(h2, key, access, |obj| {
                    members = obj.set_members();
                })
                .ok()
                .flatten()?;
                body.push(5); // Set
                put_u32(&mut body, members.len() as u32);
                for m in members {
                    put_bytes(&mut body, &m);
                }
            }
            ObjKind::Stream => {
                let mut snap = None;
                g2.with_stream(h2, key, access, |obj| {
                    snap = Some(obj.stream_snapshot());
                })
                .ok()
                .flatten()?;
                let snap = snap?;
                body.push(6); // Stream
                write_stream_dump(&mut body, &snap);
            }
        }
        exp
    };

    let sum = crc32c(&body);
    body.extend_from_slice(&sum.to_le_bytes());
    let ttl_ms = if expire_at == 0 {
        0
    } else {
        expire_at.saturating_sub(now_ms).max(1)
    };
    Some((ttl_ms, body))
}

enum ParsedRestore {
    Str(Vec<u8>),
    Hash(Vec<(Vec<u8>, Vec<u8>, u64)>),
    ZSet(Vec<(Vec<u8>, u64)>),
    List(Vec<Vec<u8>>),
    Set(Vec<Vec<u8>>),
    Stream(StreamSnap),
}

impl ParsedRestore {
    fn estimate_bytes(&self, key_len: usize, payload_len: usize) -> usize {
        match self {
            Self::Str(val) => ENTRY_OVERHEAD + key_len + val.len(),
            _ => ENTRY_OVERHEAD + key_len + payload_len,
        }
    }
}

fn parse_restore_payload(payload: &[u8], now_ms: u64) -> Result<ParsedRestore, String> {
    if payload.len() < DUMP_MAGIC.len() + 2 + 4 {
        return Err("ERR DUMP payload version or checksum are wrong".into());
    }
    let (body, crc_bytes) = payload.split_at(payload.len() - 4);
    let expected = u32::from_le_bytes(crc_bytes.try_into().unwrap());
    if crc32c(body) != expected {
        return Err("ERR DUMP payload version or checksum are wrong".into());
    }
    if &body[..4] != DUMP_MAGIC || body[4] != DUMP_VER {
        return Err("ERR DUMP payload version or checksum are wrong".into());
    }
    let mut buf = &body[5..];
    let tag = take_u8(&mut buf)?;
    let parsed = match tag {
        1 => ParsedRestore::Str(take_bytes(&mut buf)?),
        2 => {
            let n = take_u32(&mut buf)? as usize;
            let mut fields = bounded_vec(n, buf.len(), 16, "restore hash fields")?;
            for _ in 0..n {
                let name = take_bytes(&mut buf)?;
                let value = take_bytes(&mut buf)?;
                let fexp = take_u64(&mut buf)?;
                if fexp == 0 || fexp > now_ms {
                    fields.push((name, value, fexp));
                }
            }
            ParsedRestore::Hash(fields)
        }
        3 => {
            let n = take_u32(&mut buf)? as usize;
            let mut members = bounded_vec(n, buf.len(), 12, "restore zset members")?;
            for _ in 0..n {
                members.push((take_bytes(&mut buf)?, take_u64(&mut buf)?));
            }
            ParsedRestore::ZSet(members)
        }
        4 => {
            let n = take_u32(&mut buf)? as usize;
            let mut elems = bounded_vec(n, buf.len(), 4, "restore list elements")?;
            for _ in 0..n {
                elems.push(take_bytes(&mut buf)?);
            }
            ParsedRestore::List(elems)
        }
        5 => {
            let n = take_u32(&mut buf)? as usize;
            let mut members = bounded_vec(n, buf.len(), 4, "restore set members")?;
            for _ in 0..n {
                members.push(take_bytes(&mut buf)?);
            }
            ParsedRestore::Set(members)
        }
        6 => ParsedRestore::Stream(read_stream_dump(&mut buf)?),
        _ => return Err("ERR DUMP payload version or checksum are wrong".into()),
    };
    if !buf.is_empty() {
        return Err("ERR DUMP payload version or checksum are wrong".into());
    }
    Ok(parsed)
}

fn restore_key(
    db: &Db,
    key: &[u8],
    expire_at: u64,
    payload: &[u8],
    replace: bool,
    clock: Clock,
) -> Result<Vec<WalOp>, String> {
    if key.len() > MAX_KEY_LEN {
        return Err("ERR key size exceeds maximum allowed".into());
    }
    let parsed = parse_restore_payload(payload, clock.ms)?;
    let incoming = parsed.estimate_bytes(key.len(), payload.len());
    db.admit_prefix(key, incoming, clock)
        .map_err(|e| e.message())?;

    let mut ops = Vec::new();
    let (mut g, h) = db.lock_key(key);
    let had_existing = g.value_kind(h, key, clock.ms).is_some();
    if had_existing && !replace {
        return Err("BUSYKEY Target key name already exists.".into());
    }
    g.admit(incoming, clock).map_err(|e| e.message())?;
    if had_existing {
        let _ = g.take_key(h, key, clock.ms);
        ops.push(WalOp::Del { key: key.to_vec() });
    }
    let meta = g.policy().initial_meta(clock);
    let access = ObjAccess {
        now_ms: clock.ms,
        meta,
        policy: g.policy(),
        clock,
        create: true,
    };

    match parsed {
        ParsedRestore::Str(val) => {
            g.insert(h, Entry::new(key, &val, expire_at, meta), clock.secs);
            ops.push(WalOp::Set {
                key: key.to_vec(),
                value: val,
                expire_at,
            });
        }
        ParsedRestore::Hash(fields) => {
            let _ = g.with_hash(h, key, access, |obj| {
                for (name, value, fexp) in &fields {
                    obj.restore_field(name, value, *fexp);
                }
                obj.expire_at = expire_at;
            });
            ops.push(WalOp::HashSet {
                key: key.to_vec(),
                fields,
            });
            if expire_at != 0 {
                ops.push(WalOp::Expire {
                    key: key.to_vec(),
                    expire_at,
                });
            }
        }
        ParsedRestore::ZSet(members) => {
            let _ = g.with_zset(h, key, access, |obj| {
                for (m, bits) in &members {
                    obj.restore_member(m, *bits);
                }
                obj.expire_at = expire_at;
            });
            ops.push(WalOp::ZAdd {
                key: key.to_vec(),
                members,
            });
            if expire_at != 0 {
                ops.push(WalOp::Expire {
                    key: key.to_vec(),
                    expire_at,
                });
            }
        }
        ParsedRestore::List(elems) => {
            let _ = g.with_list(h, key, access, |obj| {
                obj.restore_list(&elems);
                obj.expire_at = expire_at;
            });
            ops.push(WalOp::ListPush {
                key: key.to_vec(),
                left: false,
                elements: elems,
            });
            if expire_at != 0 {
                ops.push(WalOp::Expire {
                    key: key.to_vec(),
                    expire_at,
                });
            }
        }
        ParsedRestore::Set(members) => {
            let _ = g.with_set(h, key, access, |obj| {
                obj.restore_set(&members);
                obj.expire_at = expire_at;
            });
            ops.push(WalOp::SetAdd {
                key: key.to_vec(),
                members,
            });
            if expire_at != 0 {
                ops.push(WalOp::Expire {
                    key: key.to_vec(),
                    expire_at,
                });
            }
        }
        ParsedRestore::Stream(snap) => {
            let _ = g.with_stream(h, key, access, |obj| {
                obj.restore_stream(&snap);
                obj.expire_at = expire_at;
            });
            for (id, fields) in snap.entries {
                ops.push(WalOp::StreamAdd {
                    key: key.to_vec(),
                    id,
                    fields,
                    maxlen: None,
                });
            }
            for grp in snap.groups {
                ops.push(WalOp::StreamGroupCreate {
                    key: key.to_vec(),
                    group: grp.name,
                    last_delivered_id: grp.last_delivered_id,
                    mkstream: true,
                });
            }
            if expire_at != 0 {
                ops.push(WalOp::Expire {
                    key: key.to_vec(),
                    expire_at,
                });
            }
        }
    }
    Ok(ops)
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    put_u32(out, b.len() as u32);
    out.extend_from_slice(b);
}

fn take_u8(buf: &mut &[u8]) -> Result<u8, String> {
    let b = *buf
        .first()
        .ok_or_else(|| "ERR DUMP payload version or checksum are wrong".to_string())?;
    *buf = &buf[1..];
    Ok(b)
}
fn take_u32(buf: &mut &[u8]) -> Result<u32, String> {
    if buf.len() < 4 {
        return Err("ERR DUMP payload version or checksum are wrong".into());
    }
    let v = u32::from_le_bytes(buf[..4].try_into().unwrap());
    *buf = &buf[4..];
    Ok(v)
}
fn take_u64(buf: &mut &[u8]) -> Result<u64, String> {
    if buf.len() < 8 {
        return Err("ERR DUMP payload version or checksum are wrong".into());
    }
    let v = u64::from_le_bytes(buf[..8].try_into().unwrap());
    *buf = &buf[8..];
    Ok(v)
}
fn take_bytes(buf: &mut &[u8]) -> Result<Vec<u8>, String> {
    let len = take_u32(buf)? as usize;
    if buf.len() < len {
        return Err("ERR DUMP payload version or checksum are wrong".into());
    }
    let out = buf[..len].to_vec();
    *buf = &buf[len..];
    Ok(out)
}

fn write_stream_dump(out: &mut Vec<u8>, snap: &StreamSnap) {
    put_u64(out, snap.last_generated_id.0);
    put_u64(out, snap.last_generated_id.1);
    put_u64(out, snap.max_deleted_entry_id.0);
    put_u64(out, snap.max_deleted_entry_id.1);
    put_u64(out, snap.recorded_first_entry_id.0);
    put_u64(out, snap.recorded_first_entry_id.1);
    put_u64(out, snap.entries_added);
    put_u32(out, snap.entries.len() as u32);
    for (id, fields) in &snap.entries {
        put_u64(out, id.0);
        put_u64(out, id.1);
        put_u32(out, fields.len() as u32);
        for (f, v) in fields {
            put_bytes(out, f);
            put_bytes(out, v);
        }
    }
    put_u32(out, snap.groups.len() as u32);
    for g in &snap.groups {
        put_bytes(out, &g.name);
        put_u64(out, g.last_delivered_id.0);
        put_u64(out, g.last_delivered_id.1);
        put_u64(out, g.entries_read);
        put_u32(out, g.consumers.len() as u32);
        for (cname, seen, active) in &g.consumers {
            put_bytes(out, cname);
            put_u64(out, *seen);
            put_u64(out, *active);
        }
        put_u32(out, g.pel.len() as u32);
        for (id, cname, dtime, dcount) in &g.pel {
            put_u64(out, id.0);
            put_u64(out, id.1);
            put_bytes(out, cname);
            put_u64(out, *dtime);
            put_u64(out, *dcount);
        }
    }
}

fn read_stream_dump(buf: &mut &[u8]) -> Result<StreamSnap, String> {
    let last_generated_id = (take_u64(buf)?, take_u64(buf)?);
    let max_deleted_entry_id = (take_u64(buf)?, take_u64(buf)?);
    let recorded_first_entry_id = (take_u64(buf)?, take_u64(buf)?);
    let entries_added = take_u64(buf)?;
    let num_entries = take_u32(buf)? as usize;
    let mut entries = bounded_vec(num_entries, buf.len(), 20, "restore stream entries")?;
    for _ in 0..num_entries {
        let id = (take_u64(buf)?, take_u64(buf)?);
        let nf = take_u32(buf)? as usize;
        let mut fields = bounded_vec(nf, buf.len(), 8, "restore stream fields")?;
        for _ in 0..nf {
            fields.push((take_bytes(buf)?, take_bytes(buf)?));
        }
        entries.push((id, fields));
    }
    let num_groups = take_u32(buf)? as usize;
    let mut groups = bounded_vec(num_groups, buf.len(), 36, "restore stream groups")?;
    for _ in 0..num_groups {
        let name = take_bytes(buf)?;
        let last_delivered_id = (take_u64(buf)?, take_u64(buf)?);
        let entries_read = take_u64(buf)?;
        let nc = take_u32(buf)? as usize;
        let mut consumers = bounded_vec(nc, buf.len(), 20, "restore stream consumers")?;
        for _ in 0..nc {
            consumers.push((take_bytes(buf)?, take_u64(buf)?, take_u64(buf)?));
        }
        let np = take_u32(buf)? as usize;
        let mut pel = bounded_vec(np, buf.len(), 36, "restore stream pel")?;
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

    fn crc_payload(mut body: Vec<u8>) -> Vec<u8> {
        let crc = crc32c(&body);
        body.extend_from_slice(&crc.to_le_bytes());
        body
    }

    #[test]
    fn restore_payload_rejects_crafted_element_counts() {
        for tag in [2u8, 3, 4, 5] {
            let mut body = Vec::new();
            body.extend_from_slice(DUMP_MAGIC);
            body.push(DUMP_VER);
            body.push(tag);
            body.extend_from_slice(&0x7fff_ffffu32.to_le_bytes());
            let err = parse_restore_payload(&crc_payload(body), 0).err().unwrap();
            assert!(
                err.contains("exceeds remaining payload"),
                "tag={tag} err={err}"
            );
        }

        // Tag 6 (stream) with huge num_entries.
        let mut body = Vec::new();
        body.extend_from_slice(DUMP_MAGIC);
        body.push(DUMP_VER);
        body.push(6);
        body.extend_from_slice(&[0u8; 56]); // 7 * u64 header fields
        body.extend_from_slice(&0x7fff_ffffu32.to_le_bytes());
        let err = parse_restore_payload(&crc_payload(body), 0).err().unwrap();
        assert!(err.contains("exceeds remaining payload"), "err={err}");
    }
}
