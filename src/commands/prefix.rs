use super::{Args, Ctx};
use crate::persistence::WalOp;
use crate::protocol::reply;
use crate::store::Policy;
use crate::store::prefix::{OTHER_BUCKET, PrefixSnapshot};
use crate::util::{eq_ic, parse_memory};
use std::fmt::Write as _;
use std::sync::atomic::Ordering::Relaxed;

const INFO_MAX_PREFIXES: usize = 64;

/// `PREFIX.DEL <prefix>` / `PREFIX.BUMP <prefix>`
///
/// Advances the prefix generation counter in O(1), atomically invalidating every existing key
/// belonging to `prefix` without scanning shards.
pub fn del(c: &mut Ctx, args: &Args) {
    let prefix = args.get(1);
    if prefix == OTHER_BUCKET {
        return reply::error(c.out, "ERR reserved prefix '__other__'");
    }
    let gen_id = match c.db.prefixes.bump_generation(prefix) {
        Ok(id) => id,
        Err(msg) => return reply::error(c.out, msg),
    };
    c.shared.persist.note(WalOp::PrefixDel {
        prefix: prefix.to_vec(),
    });
    reply::int(c.out, gen_id as i64);
}

/// `PREFIX.CONFIG SET <prefix> maxmemory <bytes> [policy <noeviction|allkeys-lru|allkeys-lfu|allkeys-random>]`
/// `PREFIX.CONFIG GET <prefix>`
/// `PREFIX.CONFIG DEL <prefix>`
pub fn config(c: &mut Ctx, args: &Args) {
    let sub = args.get(1);
    if eq_ic(sub, "get") {
        if args.len() != 3 {
            return reply::wrong_arity(c.out, "prefix.config");
        }
        let prefix = args.get(2);
        if prefix == OTHER_BUCKET {
            return reply::error(c.out, "ERR reserved prefix '__other__'");
        }
        if !c.shared.acl.allows_key(&c.session.username, prefix) {
            return reply::error(
                c.out,
                "NOPERM this user has no permissions to access one of the keys used as arguments",
            );
        }
        let state = c.db.prefixes.get(prefix);
        let maxmem = state
            .as_ref()
            .map(|s| s.maxmemory.load(Relaxed))
            .unwrap_or(0);
        let policy = state
            .as_ref()
            .map(|s| s.policy().name())
            .unwrap_or_else(|| Policy::AllKeysLru.name());
        let gen_id = state.as_ref().map(|s| s.generation()).unwrap_or(0);

        reply::map(c.out, 3, c.session.resp3);
        reply::bulk(c.out, b"maxmemory");
        reply::bulk(c.out, maxmem.to_string().as_bytes());
        reply::bulk(c.out, b"policy");
        reply::bulk(c.out, policy.as_bytes());
        reply::bulk(c.out, b"generation");
        reply::bulk(c.out, gen_id.to_string().as_bytes());
        return;
    }

    if eq_ic(sub, "del") {
        if args.len() != 3 {
            return reply::wrong_arity(c.out, "prefix.config");
        }
        let prefix = args.get(2);
        if prefix == OTHER_BUCKET {
            return reply::error(c.out, "ERR reserved prefix '__other__'");
        }
        if !c.shared.acl.allows_key(&c.session.username, prefix) {
            return reply::error(
                c.out,
                "NOPERM this user has no permissions to access one of the keys used as arguments",
            );
        }
        c.db.prefixes.clear_quota(prefix);
        return reply::ok(c.out);
    }

    if eq_ic(sub, "set") {
        if args.len() < 5 || !(args.len() - 3).is_multiple_of(2) {
            return reply::wrong_arity(c.out, "prefix.config");
        }
        let prefix = args.get(2);
        if prefix == OTHER_BUCKET {
            return reply::error(c.out, "ERR reserved prefix '__other__'");
        }
        if !c.shared.acl.allows_key(&c.session.username, prefix) {
            return reply::error(
                c.out,
                "NOPERM this user has no permissions to access one of the keys used as arguments",
            );
        }
        let mut maxmem: Option<u64> = None;
        let mut policy: Option<Policy> = None;
        let mut i = 3;
        while i < args.len() {
            let k = args.get(i);
            let v = args.get(i + 1);
            if eq_ic(k, "maxmemory") {
                match parse_memory(v) {
                    Some(n) => maxmem = Some(n),
                    None => return reply::error(c.out, "ERR invalid maxmemory value"),
                }
            } else if eq_ic(k, "policy") {
                match Policy::parse(v) {
                    Some(p) => policy = Some(p),
                    None => return reply::error(c.out, "ERR invalid policy"),
                }
            } else {
                return reply::syntax_error(c.out);
            }
            i += 2;
        }
        let Some(limit) =
            maxmem.or_else(|| c.db.prefixes.get(prefix).map(|s| s.maxmemory.load(Relaxed)))
        else {
            return reply::syntax_error(c.out);
        };
        if let Err(msg) = c.db.set_prefix_quota(prefix, limit, policy) {
            return reply::error(c.out, msg);
        }
        return reply::ok(c.out);
    }

    reply::error(
        c.out,
        "ERR Unknown PREFIX.CONFIG subcommand or wrong number of arguments",
    )
}

/// `PREFIX.INFO [prefix]`
pub fn info(c: &mut Ctx, args: &Args) {
    if args.len() > 2 {
        return reply::wrong_arity(c.out, "prefix.info");
    }
    let mut s = String::new();
    if args.len() == 2 {
        let prefix = args.get(1);
        if !c.shared.acl.allows_key(&c.session.username, prefix) {
            return reply::error(
                c.out,
                "NOPERM this user has no permissions to access one of the keys used as arguments",
            );
        }
        let snap = c.db.prefix_snapshot(prefix);
        s.push_str("# Prefixes\r\n");
        write_prefix_line(&mut s, 0, &snap);
    } else {
        format_prefixes_section(c, &mut s);
    }
    reply::verbatim_text(c.out, s.as_bytes(), c.session.resp3);
}

pub(crate) fn format_prefixes_section(c: &Ctx, out: &mut String) {
    out.push_str("# Prefixes\r\n");
    let snaps = c.db.prefix_snapshots();
    for (idx, snap) in snaps
        .iter()
        .filter(|snap| c.shared.acl.allows_key(&c.session.username, &snap.name))
        .take(INFO_MAX_PREFIXES)
        .enumerate()
    {
        write_prefix_line(out, idx, snap);
    }
}

fn write_prefix_line(out: &mut String, idx: usize, snap: &PrefixSnapshot) {
    let name = sanitize_prefix_name(&snap.name);
    let _ = write!(
        out,
        "prefix{idx}:name={name},keys={},used_memory={},hits={},misses={},evicted={},generation={},maxmemory={},policy={},invalidations={}\r\n",
        snap.keys,
        snap.used_memory_bytes,
        snap.hits,
        snap.misses,
        snap.evicted,
        snap.generation,
        snap.maxmemory,
        snap.policy.name(),
        snap.invalidations,
    );
}

fn sanitize_prefix_name(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .map(|ch| match ch {
            '\r' | '\n' | ',' | '=' => '_',
            _ => ch,
        })
        .collect()
}
