//! Multi-user Access Control Lists (ACL) compatible with Redis 7/8.
//!
//! Fast path: when only the `default` user exists and it is enabled with full command and key
//! permissions (`+@all ~*`), `fast_unrestricted` stays `true`, so command execution skips ACL
//! locks and key extraction with a single relaxed atomic load.

use crate::protocol::Args;
use crate::util::{eq_ic, glob_match, parse_i64};
use parking_lot::RwLock;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Bitmask covering up to 192 commands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CmdMask(pub [u64; 3]);

impl CmdMask {
    pub const EMPTY: Self = Self([0; 3]);

    pub const fn bit(idx: usize) -> Self {
        let mut w = [0u64; 3];
        w[idx / 64] = 1u64 << (idx % 64);
        Self(w)
    }

    pub const fn or(self, other: Self) -> Self {
        Self([
            self.0[0] | other.0[0],
            self.0[1] | other.0[1],
            self.0[2] | other.0[2],
        ])
    }

    pub const fn and(self, other: Self) -> Self {
        Self([
            self.0[0] & other.0[0],
            self.0[1] & other.0[1],
            self.0[2] & other.0[2],
        ])
    }

    pub const fn and_not(self, other: Self) -> Self {
        Self([
            self.0[0] & !other.0[0],
            self.0[1] & !other.0[1],
            self.0[2] & !other.0[2],
        ])
    }

    pub const fn contains(self, idx: usize) -> bool {
        (self.0[idx / 64] & (1u64 << (idx % 64))) != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0[0] == 0 && self.0[1] == 0 && self.0[2] == 0
    }

    pub const fn count_ones(self) -> u32 {
        self.0[0].count_ones() + self.0[1].count_ones() + self.0[2].count_ones()
    }
}

/// ACL command category bits.
pub mod cat {
    pub const READ: u16 = 1 << 0;
    pub const WRITE: u16 = 1 << 1;
    pub const STRING: u16 = 1 << 2;
    pub const HASH: u16 = 1 << 3;
    pub const LIST: u16 = 1 << 4;
    pub const SET: u16 = 1 << 5;
    pub const ZSET: u16 = 1 << 6;
    pub const STREAM: u16 = 1 << 7;
    pub const PUBSUB: u16 = 1 << 8;
    pub const SCRIPTING: u16 = 1 << 9;
    pub const ADMIN: u16 = 1 << 10;
    pub const DANGEROUS: u16 = 1 << 11;
    pub const CONNECTION: u16 = 1 << 12;
    pub const KEYSPACE: u16 = 1 << 13;
}

pub const CATEGORIES: &[(&str, u16)] = &[
    ("read", cat::READ),
    ("write", cat::WRITE),
    ("string", cat::STRING),
    ("hash", cat::HASH),
    ("list", cat::LIST),
    ("set", cat::SET),
    ("zset", cat::ZSET),
    ("stream", cat::STREAM),
    ("pubsub", cat::PUBSUB),
    ("scripting", cat::SCRIPTING),
    ("admin", cat::ADMIN),
    ("dangerous", cat::DANGEROUS),
    ("connection", cat::CONNECTION),
    ("keyspace", cat::KEYSPACE),
];

#[derive(Clone, Copy)]
enum KeySpec {
    None,
    Arg1,
    Arg2,
    FirstTwo,
    AllFrom1,
    AllButLast,
    OddPairs,
    MemoryUsage,
    Eval,
    XRead,
    XReadGroup,
}

struct CmdDef {
    upper: &'static [u8],
    lower: &'static str,
    cats: u16,
    keys: KeySpec,
}

const fn def(upper: &'static [u8], lower: &'static str, cats: u16, keys: KeySpec) -> CmdDef {
    CmdDef {
        upper,
        lower,
        cats,
        keys,
    }
}

const COMMANDS: &[CmdDef] = &[
    // Strings
    def(b"GET", "get", cat::READ | cat::STRING, KeySpec::Arg1),
    def(b"SET", "set", cat::WRITE | cat::STRING, KeySpec::Arg1),
    def(b"SETNX", "setnx", cat::WRITE | cat::STRING, KeySpec::Arg1),
    def(b"SETEX", "setex", cat::WRITE | cat::STRING, KeySpec::Arg1),
    def(b"PSETEX", "psetex", cat::WRITE | cat::STRING, KeySpec::Arg1),
    def(b"GETSET", "getset", cat::WRITE | cat::STRING, KeySpec::Arg1),
    def(b"GETDEL", "getdel", cat::WRITE | cat::STRING, KeySpec::Arg1),
    def(b"GETEX", "getex", cat::WRITE | cat::STRING, KeySpec::Arg1),
    def(b"MGET", "mget", cat::READ | cat::STRING, KeySpec::AllFrom1),
    def(b"MSET", "mset", cat::WRITE | cat::STRING, KeySpec::OddPairs),
    def(
        b"MSETNX",
        "msetnx",
        cat::WRITE | cat::STRING,
        KeySpec::OddPairs,
    ),
    def(b"INCR", "incr", cat::WRITE | cat::STRING, KeySpec::Arg1),
    def(b"DECR", "decr", cat::WRITE | cat::STRING, KeySpec::Arg1),
    def(b"INCRBY", "incrby", cat::WRITE | cat::STRING, KeySpec::Arg1),
    def(b"DECRBY", "decrby", cat::WRITE | cat::STRING, KeySpec::Arg1),
    def(b"APPEND", "append", cat::WRITE | cat::STRING, KeySpec::Arg1),
    def(b"STRLEN", "strlen", cat::READ | cat::STRING, KeySpec::Arg1),
    def(
        b"GETRANGE",
        "getrange",
        cat::READ | cat::STRING,
        KeySpec::Arg1,
    ),
    def(b"SUBSTR", "substr", cat::READ | cat::STRING, KeySpec::Arg1),
    // SWR
    def(b"SW.SET", "sw.set", cat::WRITE | cat::STRING, KeySpec::Arg1),
    def(b"SW.GET", "sw.get", cat::READ | cat::STRING, KeySpec::Arg1),
    // Keyspace
    def(b"DEL", "del", cat::WRITE | cat::KEYSPACE, KeySpec::AllFrom1),
    def(
        b"UNLINK",
        "unlink",
        cat::WRITE | cat::KEYSPACE,
        KeySpec::AllFrom1,
    ),
    def(
        b"EXISTS",
        "exists",
        cat::READ | cat::KEYSPACE,
        KeySpec::AllFrom1,
    ),
    def(
        b"TOUCH",
        "touch",
        cat::READ | cat::KEYSPACE,
        KeySpec::AllFrom1,
    ),
    def(
        b"EXPIRE",
        "expire",
        cat::WRITE | cat::KEYSPACE,
        KeySpec::Arg1,
    ),
    def(
        b"PEXPIRE",
        "pexpire",
        cat::WRITE | cat::KEYSPACE,
        KeySpec::Arg1,
    ),
    def(
        b"EXPIREAT",
        "expireat",
        cat::WRITE | cat::KEYSPACE,
        KeySpec::Arg1,
    ),
    def(
        b"PEXPIREAT",
        "pexpireat",
        cat::WRITE | cat::KEYSPACE,
        KeySpec::Arg1,
    ),
    def(b"TTL", "ttl", cat::READ | cat::KEYSPACE, KeySpec::Arg1),
    def(b"PTTL", "pttl", cat::READ | cat::KEYSPACE, KeySpec::Arg1),
    def(
        b"EXPIRETIME",
        "expiretime",
        cat::READ | cat::KEYSPACE,
        KeySpec::Arg1,
    ),
    def(
        b"PEXPIRETIME",
        "pexpiretime",
        cat::READ | cat::KEYSPACE,
        KeySpec::Arg1,
    ),
    def(
        b"PERSIST",
        "persist",
        cat::WRITE | cat::KEYSPACE,
        KeySpec::Arg1,
    ),
    def(b"TYPE", "type", cat::READ | cat::KEYSPACE, KeySpec::Arg1),
    def(
        b"KEYS",
        "keys",
        cat::READ | cat::KEYSPACE | cat::DANGEROUS,
        KeySpec::None,
    ),
    def(b"SCAN", "scan", cat::READ | cat::KEYSPACE, KeySpec::None),
    def(
        b"RANDOMKEY",
        "randomkey",
        cat::READ | cat::KEYSPACE,
        KeySpec::None,
    ),
    def(
        b"RENAME",
        "rename",
        cat::WRITE | cat::KEYSPACE,
        KeySpec::FirstTwo,
    ),
    def(
        b"RENAMENX",
        "renamenx",
        cat::WRITE | cat::KEYSPACE,
        KeySpec::FirstTwo,
    ),
    def(
        b"DBSIZE",
        "dbsize",
        cat::READ | cat::KEYSPACE,
        KeySpec::None,
    ),
    def(
        b"FLUSHDB",
        "flushdb",
        cat::WRITE | cat::KEYSPACE | cat::DANGEROUS,
        KeySpec::None,
    ),
    def(
        b"FLUSHALL",
        "flushall",
        cat::WRITE | cat::KEYSPACE | cat::DANGEROUS,
        KeySpec::None,
    ),
    // Connection / Server / Admin
    def(b"PING", "ping", cat::CONNECTION, KeySpec::None),
    def(b"ECHO", "echo", cat::CONNECTION, KeySpec::None),
    def(b"SELECT", "select", cat::CONNECTION, KeySpec::None),
    def(b"QUIT", "quit", cat::CONNECTION, KeySpec::None),
    def(b"RESET", "reset", cat::CONNECTION, KeySpec::None),
    def(b"AUTH", "auth", cat::CONNECTION, KeySpec::None),
    def(b"HELLO", "hello", cat::CONNECTION, KeySpec::None),
    def(
        b"CLIENT",
        "client",
        cat::CONNECTION | cat::ADMIN | cat::DANGEROUS,
        KeySpec::None,
    ),
    def(b"COMMAND", "command", cat::CONNECTION, KeySpec::None),
    def(
        b"CONFIG",
        "config",
        cat::ADMIN | cat::DANGEROUS,
        KeySpec::None,
    ),
    def(b"ACL", "acl", cat::ADMIN | cat::DANGEROUS, KeySpec::None),
    def(b"INFO", "info", cat::READ | cat::DANGEROUS, KeySpec::None),
    def(b"TIME", "time", cat::READ, KeySpec::None),
    def(b"MEMORY", "memory", cat::READ, KeySpec::MemoryUsage),
    def(b"SAVE", "save", cat::ADMIN | cat::DANGEROUS, KeySpec::None),
    def(
        b"BGSAVE",
        "bgsave",
        cat::ADMIN | cat::DANGEROUS,
        KeySpec::None,
    ),
    def(
        b"LASTSAVE",
        "lastsave",
        cat::READ | cat::ADMIN,
        KeySpec::None,
    ),
    def(
        b"BGREWRITEAOF",
        "bgrewriteaof",
        cat::ADMIN | cat::DANGEROUS,
        KeySpec::None,
    ),
    def(
        b"SHUTDOWN",
        "shutdown",
        cat::ADMIN | cat::DANGEROUS,
        KeySpec::None,
    ),
    // Hashes
    def(b"HSET", "hset", cat::WRITE | cat::HASH, KeySpec::Arg1),
    def(b"HMSET", "hmset", cat::WRITE | cat::HASH, KeySpec::Arg1),
    def(b"HGET", "hget", cat::READ | cat::HASH, KeySpec::Arg1),
    def(b"HMGET", "hmget", cat::READ | cat::HASH, KeySpec::Arg1),
    def(b"HDEL", "hdel", cat::WRITE | cat::HASH, KeySpec::Arg1),
    def(b"HEXISTS", "hexists", cat::READ | cat::HASH, KeySpec::Arg1),
    def(b"HLEN", "hlen", cat::READ | cat::HASH, KeySpec::Arg1),
    def(b"HGETALL", "hgetall", cat::READ | cat::HASH, KeySpec::Arg1),
    def(b"HKEYS", "hkeys", cat::READ | cat::HASH, KeySpec::Arg1),
    def(b"HVALS", "hvals", cat::READ | cat::HASH, KeySpec::Arg1),
    def(b"HINCRBY", "hincrby", cat::WRITE | cat::HASH, KeySpec::Arg1),
    def(b"HSCAN", "hscan", cat::READ | cat::HASH, KeySpec::Arg1),
    def(b"HEXPIRE", "hexpire", cat::WRITE | cat::HASH, KeySpec::Arg1),
    def(b"HPTTL", "hpttl", cat::READ | cat::HASH, KeySpec::Arg1),
    // Sorted Sets
    def(b"ZADD", "zadd", cat::WRITE | cat::ZSET, KeySpec::Arg1),
    def(b"ZREM", "zrem", cat::WRITE | cat::ZSET, KeySpec::Arg1),
    def(b"ZSCORE", "zscore", cat::READ | cat::ZSET, KeySpec::Arg1),
    def(b"ZRANK", "zrank", cat::READ | cat::ZSET, KeySpec::Arg1),
    def(
        b"ZREVRANK",
        "zrevrank",
        cat::READ | cat::ZSET,
        KeySpec::Arg1,
    ),
    def(b"ZCARD", "zcard", cat::READ | cat::ZSET, KeySpec::Arg1),
    def(b"ZRANGE", "zrange", cat::READ | cat::ZSET, KeySpec::Arg1),
    def(
        b"ZREVRANGE",
        "zrevrange",
        cat::READ | cat::ZSET,
        KeySpec::Arg1,
    ),
    def(
        b"ZRANGEBYSCORE",
        "zrangebyscore",
        cat::READ | cat::ZSET,
        KeySpec::Arg1,
    ),
    def(
        b"ZREMRANGEBYSCORE",
        "zremrangebyscore",
        cat::WRITE | cat::ZSET,
        KeySpec::Arg1,
    ),
    def(b"ZINCRBY", "zincrby", cat::WRITE | cat::ZSET, KeySpec::Arg1),
    // Lists
    def(b"LPUSH", "lpush", cat::WRITE | cat::LIST, KeySpec::Arg1),
    def(b"RPUSH", "rpush", cat::WRITE | cat::LIST, KeySpec::Arg1),
    def(b"LPOP", "lpop", cat::WRITE | cat::LIST, KeySpec::Arg1),
    def(b"RPOP", "rpop", cat::WRITE | cat::LIST, KeySpec::Arg1),
    def(b"LLEN", "llen", cat::READ | cat::LIST, KeySpec::Arg1),
    def(b"LRANGE", "lrange", cat::READ | cat::LIST, KeySpec::Arg1),
    def(b"LINDEX", "lindex", cat::READ | cat::LIST, KeySpec::Arg1),
    def(b"LSET", "lset", cat::WRITE | cat::LIST, KeySpec::Arg1),
    def(b"LREM", "lrem", cat::WRITE | cat::LIST, KeySpec::Arg1),
    def(b"LTRIM", "ltrim", cat::WRITE | cat::LIST, KeySpec::Arg1),
    def(
        b"BLPOP",
        "blpop",
        cat::WRITE | cat::LIST,
        KeySpec::AllButLast,
    ),
    def(
        b"BRPOP",
        "brpop",
        cat::WRITE | cat::LIST,
        KeySpec::AllButLast,
    ),
    // Sets
    def(b"SADD", "sadd", cat::WRITE | cat::SET, KeySpec::Arg1),
    def(b"SREM", "srem", cat::WRITE | cat::SET, KeySpec::Arg1),
    def(b"SMEMBERS", "smembers", cat::READ | cat::SET, KeySpec::Arg1),
    def(
        b"SISMEMBER",
        "sismember",
        cat::READ | cat::SET,
        KeySpec::Arg1,
    ),
    def(
        b"SMISMEMBER",
        "smismember",
        cat::READ | cat::SET,
        KeySpec::Arg1,
    ),
    def(b"SCARD", "scard", cat::READ | cat::SET, KeySpec::Arg1),
    def(b"SPOP", "spop", cat::WRITE | cat::SET, KeySpec::Arg1),
    def(
        b"SRANDMEMBER",
        "srandmember",
        cat::READ | cat::SET,
        KeySpec::Arg1,
    ),
    def(b"SUNION", "sunion", cat::READ | cat::SET, KeySpec::AllFrom1),
    def(b"SINTER", "sinter", cat::READ | cat::SET, KeySpec::AllFrom1),
    def(b"SDIFF", "sdiff", cat::READ | cat::SET, KeySpec::AllFrom1),
    def(b"SSCAN", "sscan", cat::READ | cat::SET, KeySpec::Arg1),
    // Prefix engine
    def(
        b"PREFIX.DEL",
        "prefix.del",
        cat::WRITE | cat::KEYSPACE | cat::DANGEROUS,
        KeySpec::Arg1,
    ),
    def(
        b"PREFIX.BUMP",
        "prefix.bump",
        cat::WRITE | cat::KEYSPACE | cat::DANGEROUS,
        KeySpec::Arg1,
    ),
    def(
        b"PREFIX.CONFIG",
        "prefix.config",
        cat::ADMIN | cat::DANGEROUS,
        KeySpec::None,
    ),
    def(b"PREFIX.INFO", "prefix.info", cat::READ, KeySpec::None),
    // Scripting
    def(b"EVAL", "eval", cat::SCRIPTING, KeySpec::Eval),
    def(b"EVALSHA", "evalsha", cat::SCRIPTING, KeySpec::Eval),
    def(
        b"EVAL_RO",
        "eval_ro",
        cat::READ | cat::SCRIPTING,
        KeySpec::Eval,
    ),
    def(
        b"EVALSHA_RO",
        "evalsha_ro",
        cat::READ | cat::SCRIPTING,
        KeySpec::Eval,
    ),
    def(b"SCRIPT", "script", cat::SCRIPTING, KeySpec::None),
    // Transactions
    def(
        b"WATCH",
        "watch",
        cat::READ | cat::KEYSPACE,
        KeySpec::AllFrom1,
    ),
    def(b"UNWATCH", "unwatch", cat::KEYSPACE, KeySpec::None),
    // PubSub
    def(b"PUBLISH", "publish", cat::PUBSUB, KeySpec::None),
    def(b"SUBSCRIBE", "subscribe", cat::PUBSUB, KeySpec::None),
    def(b"UNSUBSCRIBE", "unsubscribe", cat::PUBSUB, KeySpec::None),
    def(b"PSUBSCRIBE", "psubscribe", cat::PUBSUB, KeySpec::None),
    def(b"PUNSUBSCRIBE", "punsubscribe", cat::PUBSUB, KeySpec::None),
    def(b"PUBSUB", "pubsub", cat::PUBSUB, KeySpec::None),
    // Streams
    def(b"XADD", "xadd", cat::WRITE | cat::STREAM, KeySpec::Arg1),
    def(b"XLEN", "xlen", cat::READ | cat::STREAM, KeySpec::Arg1),
    def(b"XRANGE", "xrange", cat::READ | cat::STREAM, KeySpec::Arg1),
    def(
        b"XREVRANGE",
        "xrevrange",
        cat::READ | cat::STREAM,
        KeySpec::Arg1,
    ),
    def(b"XDEL", "xdel", cat::WRITE | cat::STREAM, KeySpec::Arg1),
    def(b"XTRIM", "xtrim", cat::WRITE | cat::STREAM, KeySpec::Arg1),
    def(b"XREAD", "xread", cat::READ | cat::STREAM, KeySpec::XRead),
    def(b"XGROUP", "xgroup", cat::WRITE | cat::STREAM, KeySpec::Arg2),
    def(
        b"XREADGROUP",
        "xreadgroup",
        cat::WRITE | cat::STREAM,
        KeySpec::XReadGroup,
    ),
    def(b"XACK", "xack", cat::WRITE | cat::STREAM, KeySpec::Arg1),
    def(
        b"XPENDING",
        "xpending",
        cat::READ | cat::STREAM,
        KeySpec::Arg1,
    ),
    def(b"XCLAIM", "xclaim", cat::WRITE | cat::STREAM, KeySpec::Arg1),
    def(b"XINFO", "xinfo", cat::READ | cat::STREAM, KeySpec::Arg2),
    // Cluster & migration
    def(
        b"CLUSTER",
        "cluster",
        cat::ADMIN | cat::DANGEROUS,
        KeySpec::None,
    ),
    def(b"ASKING", "asking", cat::CONNECTION, KeySpec::None),
    def(b"READONLY", "readonly", cat::CONNECTION, KeySpec::None),
    def(b"READWRITE", "readwrite", cat::CONNECTION, KeySpec::None),
    def(
        b"MIGRATE",
        "migrate",
        cat::ADMIN | cat::DANGEROUS,
        KeySpec::None,
    ),
    def(b"DUMP", "dump", cat::READ | cat::KEYSPACE, KeySpec::Arg1),
    def(
        b"RESTORE",
        "restore",
        cat::WRITE | cat::KEYSPACE | cat::DANGEROUS,
        KeySpec::Arg1,
    ),
];

const fn build_all_mask() -> CmdMask {
    let mut m = CmdMask::EMPTY;
    let mut i = 0;
    while i < COMMANDS.len() {
        m = m.or(CmdMask::bit(i));
        i += 1;
    }
    m
}

pub const ALL_COMMANDS_MASK: CmdMask = build_all_mask();

const fn category_mask(cat_bit: u16) -> CmdMask {
    let mut m = CmdMask::EMPTY;
    let mut i = 0;
    while i < COMMANDS.len() {
        if (COMMANDS[i].cats & cat_bit) != 0 {
            m = m.or(CmdMask::bit(i));
        }
        i += 1;
    }
    m
}

pub fn category_bit_by_name(name: &str) -> Option<u16> {
    let lower = name.to_ascii_lowercase();
    if lower == "sortedset" {
        return Some(cat::ZSET);
    }
    CATEGORIES
        .iter()
        .find(|&&(c, _)| c == lower)
        .map(|&(_, bit)| bit)
}

pub fn category_commands(cat_bit: u16) -> Vec<&'static str> {
    COMMANDS
        .iter()
        .filter(|d| (d.cats & cat_bit) != 0)
        .map(|d| d.lower)
        .collect()
}

pub fn command_index_upper(cmd_upper: &[u8]) -> Option<usize> {
    COMMANDS.iter().position(|d| d.upper == cmd_upper)
}

fn command_index_ci(name: &str) -> Option<usize> {
    let upper = name.to_ascii_uppercase();
    command_index_upper(upper.as_bytes())
}

/// Visits every key argument of `cmd_upper` using the shared ACL key-extraction rules.
/// Returns `false` immediately if `f` returns `false`.
pub fn visit_command_keys<'a, F: FnMut(&'a [u8]) -> bool>(
    cmd_upper: &[u8],
    args: &Args<'a>,
    f: F,
) -> bool {
    let Some(idx) = command_index_upper(cmd_upper) else {
        return true;
    };
    visit_keys(COMMANDS[idx].keys, args, f)
}

/// Visits every key argument extracted for `cmd`. Stops early and returns `false` if `f` returns
/// `false`.
fn visit_keys<'a, F: FnMut(&'a [u8]) -> bool>(spec: KeySpec, args: &Args<'a>, mut f: F) -> bool {
    match spec {
        KeySpec::None => true,
        KeySpec::Arg1 => args.len() < 2 || f(args.get(1)),
        KeySpec::Arg2 => args.len() < 3 || f(args.get(2)),
        KeySpec::FirstTwo => {
            if args.len() >= 2 && !f(args.get(1)) {
                return false;
            }
            if args.len() >= 3 && !f(args.get(2)) {
                return false;
            }
            true
        }
        KeySpec::AllFrom1 => {
            for k in args.iter().skip(1) {
                if !f(k) {
                    return false;
                }
            }
            true
        }
        KeySpec::AllButLast => {
            if args.len() < 3 {
                return true;
            }
            for i in 1..args.len() - 1 {
                if !f(args.get(i)) {
                    return false;
                }
            }
            true
        }
        KeySpec::OddPairs => {
            if args.len() < 3 || args.len().is_multiple_of(2) {
                return true;
            }
            for i in (1..args.len()).step_by(2) {
                if !f(args.get(i)) {
                    return false;
                }
            }
            true
        }
        KeySpec::MemoryUsage => {
            if args.len() >= 3 && eq_ic(args.get(1), "USAGE") {
                f(args.get(2))
            } else {
                true
            }
        }
        KeySpec::Eval => {
            if args.len() < 3 {
                return true;
            }
            let Some(n) = parse_i64(args.get(2)) else {
                return true;
            };
            if n < 0 || (n as usize) > args.len() - 3 {
                return true;
            }
            for i in 3..3 + n as usize {
                if !f(args.get(i)) {
                    return false;
                }
            }
            true
        }
        KeySpec::XRead => visit_stream_read_keys(args, 1, false, f),
        KeySpec::XReadGroup => {
            if args.len() < 5 || !eq_ic(args.get(1), "GROUP") {
                return true;
            }
            visit_stream_read_keys(args, 4, true, f)
        }
    }
}

fn visit_stream_read_keys<'a, F: FnMut(&'a [u8]) -> bool>(
    args: &Args<'a>,
    mut i: usize,
    allow_noack: bool,
    mut f: F,
) -> bool {
    while i < args.len() {
        let tok = args.get(i);
        if eq_ic(tok, "COUNT") || eq_ic(tok, "BLOCK") {
            i += 2;
        } else if allow_noack && eq_ic(tok, "NOACK") {
            i += 1;
        } else if eq_ic(tok, "STREAMS") {
            i += 1;
            let rem = args.len().saturating_sub(i);
            if rem == 0 || !rem.is_multiple_of(2) {
                return true;
            }
            for idx in i..i + rem / 2 {
                if !f(args.get(idx)) {
                    return false;
                }
            }
            return true;
        } else {
            return true;
        }
    }
    true
}

/// Constant-time comparison so password checks do not leak matching prefixes through timing.
pub fn secure_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// FIPS 180-4 SHA-256 returning 64 lowercase hex characters.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 9 + 63);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (acc, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *acc = acc.wrapping_add(v);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        let _ = write!(out, "{word:08x}");
    }
    out
}

#[derive(Clone, Debug)]
pub struct AclUser {
    pub name: String,
    pub enabled: bool,
    pub nopass: bool,
    pub passwords: Vec<String>,
    pub cmd_mask: CmdMask,
    pub all_keys: bool,
    pub key_patterns: Vec<String>,
}

impl AclUser {
    fn new_restricted(name: String) -> Self {
        Self {
            name,
            enabled: false,
            nopass: false,
            passwords: Vec::new(),
            cmd_mask: CmdMask::EMPTY,
            all_keys: false,
            key_patterns: Vec::new(),
        }
    }

    fn default_user(requirepass: Option<&str>) -> Self {
        Self {
            name: "default".to_string(),
            enabled: true,
            nopass: requirepass.is_none(),
            passwords: requirepass.map(|p| vec![p.to_string()]).unwrap_or_default(),
            cmd_mask: ALL_COMMANDS_MASK,
            all_keys: true,
            key_patterns: Vec::new(),
        }
    }

    fn is_unrestricted(&self) -> bool {
        self.enabled && self.cmd_mask == ALL_COMMANDS_MASK && self.all_keys
    }

    fn check_password(&self, candidate: &[u8]) -> bool {
        let mut matched = false;
        for pwd in &self.passwords {
            matched |= secure_eq(candidate, pwd.as_bytes());
        }
        matched
    }

    fn allows_key(&self, key: &[u8]) -> bool {
        self.all_keys
            || self
                .key_patterns
                .iter()
                .any(|pat| glob_match(pat.as_bytes(), key, false))
    }

    pub fn apply_rule(&mut self, rule: &str) -> Result<(), String> {
        if let Some(pass) = rule.strip_prefix('>') {
            if pass.is_empty() {
                return Err(format!(
                    "Error in ACL SETUSER modifier '{rule}': Syntax error"
                ));
            }
            self.nopass = false;
            if !self.passwords.iter().any(|p| p == pass) {
                self.passwords.push(pass.to_string());
            }
            return Ok(());
        }
        if let Some(pass) = rule.strip_prefix('<') {
            if pass.is_empty() {
                return Err(format!(
                    "Error in ACL SETUSER modifier '{rule}': Syntax error"
                ));
            }
            self.passwords.retain(|p| p != pass);
            return Ok(());
        }
        if let Some(pat) = rule.strip_prefix('~') {
            if pat.is_empty() {
                return Err(format!(
                    "Error in ACL SETUSER modifier '{rule}': Syntax error"
                ));
            }
            if pat == "*" {
                self.all_keys = true;
                self.key_patterns.clear();
            } else if !self.all_keys && !self.key_patterns.iter().any(|p| p == pat) {
                self.key_patterns.push(pat.to_string());
            }
            return Ok(());
        }

        let lower = rule.to_ascii_lowercase();
        match lower.as_str() {
            "on" => self.enabled = true,
            "off" => self.enabled = false,
            "nopass" => {
                self.nopass = true;
                self.passwords.clear();
            }
            "resetpass" => {
                self.nopass = false;
                self.passwords.clear();
            }
            "allcommands" | "+@all" => self.cmd_mask = ALL_COMMANDS_MASK,
            "nocommands" | "-@all" => self.cmd_mask = CmdMask::EMPTY,
            "allkeys" => {
                self.all_keys = true;
                self.key_patterns.clear();
            }
            "resetkeys" => {
                self.all_keys = false;
                self.key_patterns.clear();
            }
            "reset" => {
                self.enabled = false;
                self.nopass = false;
                self.passwords.clear();
                self.cmd_mask = CmdMask::EMPTY;
                self.all_keys = false;
                self.key_patterns.clear();
            }
            _ => {
                if let Some(cat_name) = lower.strip_prefix("+@") {
                    let bit = category_bit_by_name(cat_name).ok_or_else(|| {
                        format!("Error in ACL SETUSER modifier '{rule}': Unknown category")
                    })?;
                    self.cmd_mask = self.cmd_mask.or(category_mask(bit));
                } else if let Some(cat_name) = lower.strip_prefix("-@") {
                    let bit = category_bit_by_name(cat_name).ok_or_else(|| {
                        format!("Error in ACL SETUSER modifier '{rule}': Unknown category")
                    })?;
                    self.cmd_mask = self.cmd_mask.and_not(category_mask(bit));
                } else if let Some(cmd_name) = lower.strip_prefix('+') {
                    let idx = command_index_ci(cmd_name).ok_or_else(|| {
                        format!("Error in ACL SETUSER modifier '{rule}': Unknown command")
                    })?;
                    self.cmd_mask = self.cmd_mask.or(CmdMask::bit(idx));
                } else if let Some(cmd_name) = lower.strip_prefix('-') {
                    let idx = command_index_ci(cmd_name).ok_or_else(|| {
                        format!("Error in ACL SETUSER modifier '{rule}': Unknown command")
                    })?;
                    self.cmd_mask = self.cmd_mask.and_not(CmdMask::bit(idx));
                } else {
                    return Err(format!(
                        "Error in ACL SETUSER modifier '{rule}': Syntax error"
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn format_commands(&self) -> String {
        if self.cmd_mask == ALL_COMMANDS_MASK {
            return "+@all".to_string();
        }
        if self.cmd_mask.is_empty() {
            return "-@all".to_string();
        }
        let missing = ALL_COMMANDS_MASK.and_not(self.cmd_mask);
        if missing.count_ones() <= 6 {
            let mut parts = vec!["+@all".to_string()];
            for (idx, def) in COMMANDS.iter().enumerate() {
                if missing.contains(idx) {
                    parts.push(format!("-{}", def.lower));
                }
            }
            return parts.join(" ");
        }

        let mut parts = vec!["-@all".to_string()];
        let mut covered = CmdMask::EMPTY;
        for &(cat_name, cat_bit) in CATEGORIES {
            let cm = category_mask(cat_bit);
            if self.cmd_mask.and(cm) == cm && !cm.and_not(covered).is_empty() {
                parts.push(format!("+@{}", cat_name));
                covered = covered.or(cm);
            }
        }
        for &(cat_name, cat_bit) in &[("read", cat::READ), ("write", cat::WRITE)] {
            let cm = category_mask(cat_bit);
            let missing_in_cat = cm.and_not(self.cmd_mask).count_ones();
            let newly_covered = cm.and(self.cmd_mask).and_not(covered).count_ones();
            if missing_in_cat > 0 && missing_in_cat <= 2 && newly_covered > 2 {
                parts.push(format!("+@{}", cat_name));
                covered = covered.or(cm);
            }
        }
        let to_add = self.cmd_mask.and_not(covered);
        let to_remove = covered.and_not(self.cmd_mask);
        for (idx, def) in COMMANDS.iter().enumerate() {
            if to_add.contains(idx) {
                parts.push(format!("+{}", def.lower));
            }
        }
        for (idx, def) in COMMANDS.iter().enumerate() {
            if to_remove.contains(idx) {
                parts.push(format!("-{}", def.lower));
            }
        }
        parts.join(" ")
    }

    pub fn format_keys(&self) -> String {
        if self.all_keys {
            return "~*".to_string();
        }
        self.key_patterns
            .iter()
            .map(|p| format!("~{p}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn format_list_entry(&self) -> String {
        let mut parts = vec![
            "user".to_string(),
            self.name.clone(),
            if self.enabled { "on" } else { "off" }.to_string(),
        ];
        if self.nopass {
            parts.push("nopass".to_string());
        } else {
            for pwd in &self.passwords {
                parts.push(format!("#{}", sha256_hex(pwd.as_bytes())));
            }
        }
        let keys = self.format_keys();
        if !keys.is_empty() {
            parts.push(keys);
        }
        parts.push(self.format_commands());
        parts.join(" ")
    }
}

pub enum AuthError {
    WrongPass,
    NoPasswordConfigured,
}

pub enum AccessError {
    CommandDenied,
    KeyDenied,
}

pub struct AclRegistry {
    users: RwLock<BTreeMap<String, AclUser>>,
    fast_unrestricted: AtomicBool,
    auto_auth_default: AtomicBool,
}

impl AclRegistry {
    pub fn new(requirepass: Option<&str>) -> Self {
        let default = AclUser::default_user(requirepass);
        let auto_auth = default.enabled && default.nopass;
        let unrestricted = default.is_unrestricted();
        let mut users = BTreeMap::new();
        users.insert("default".to_string(), default);
        Self {
            users: RwLock::new(users),
            fast_unrestricted: AtomicBool::new(unrestricted),
            auto_auth_default: AtomicBool::new(auto_auth),
        }
    }

    #[inline]
    pub fn is_fast_unrestricted(&self) -> bool {
        self.fast_unrestricted.load(Relaxed)
    }

    #[inline]
    pub fn can_auto_auth_default(&self) -> bool {
        self.auto_auth_default.load(Relaxed)
    }

    fn refresh_flags(&self, users: &BTreeMap<String, AclUser>) {
        let def = users.get("default");
        let unrestricted = users.len() == 1 && def.is_some_and(AclUser::is_unrestricted);
        let auto_auth = def.is_some_and(|u| u.enabled && u.nopass);
        self.fast_unrestricted.store(unrestricted, Relaxed);
        self.auto_auth_default.store(auto_auth, Relaxed);
    }

    pub fn authenticate_default_only(&self, password: &[u8]) -> Result<String, AuthError> {
        let users = self.users.read();
        let Some(user) = users.get("default") else {
            return Err(AuthError::WrongPass);
        };
        if !user.enabled {
            return Err(AuthError::WrongPass);
        }
        if user.nopass {
            return Err(AuthError::NoPasswordConfigured);
        }
        if user.check_password(password) {
            Ok("default".to_string())
        } else {
            Err(AuthError::WrongPass)
        }
    }

    pub fn authenticate_user(&self, username: &[u8], password: &[u8]) -> Result<String, AuthError> {
        let Ok(uname) = std::str::from_utf8(username) else {
            return Err(AuthError::WrongPass);
        };
        let users = self.users.read();
        let Some(user) = users.get(uname) else {
            return Err(AuthError::WrongPass);
        };
        if !user.enabled {
            return Err(AuthError::WrongPass);
        }
        if user.nopass || user.check_password(password) {
            Ok(user.name.clone())
        } else {
            Err(AuthError::WrongPass)
        }
    }

    pub fn check_access(
        &self,
        username: &str,
        cmd_upper: &[u8],
        args: &Args,
    ) -> Result<(), AccessError> {
        if self.is_fast_unrestricted() {
            return Ok(());
        }
        if matches!(cmd_upper, b"AUTH" | b"HELLO" | b"QUIT" | b"RESET") {
            return Ok(());
        }
        let users = self.users.read();
        let Some(user) = users.get(username) else {
            return Err(AccessError::CommandDenied);
        };
        if !user.enabled {
            return Err(AccessError::CommandDenied);
        }
        if cmd_upper == b"ACL" && args.len() == 2 && eq_ic(args.get(1), "WHOAMI") {
            return Ok(());
        }
        let Some(idx) = command_index_upper(cmd_upper) else {
            return Ok(());
        };
        if !user.cmd_mask.contains(idx) {
            return Err(AccessError::CommandDenied);
        }
        if !user.all_keys && !visit_keys(COMMANDS[idx].keys, args, |k| user.allows_key(k)) {
            return Err(AccessError::KeyDenied);
        }
        Ok(())
    }

    pub fn set_user(&self, username: &str, rules: &[&str]) -> Result<(), String> {
        if username.is_empty()
            || username
                .bytes()
                .any(|b| b == 0 || b == b' ' || b == b'\r' || b == b'\n')
        {
            return Err("Invalid username".to_string());
        }
        let mut users = self.users.write();
        let mut candidate = users
            .get(username)
            .cloned()
            .unwrap_or_else(|| AclUser::new_restricted(username.to_string()));
        for rule in rules {
            candidate.apply_rule(rule)?;
        }
        users.insert(username.to_string(), candidate);
        self.refresh_flags(&users);
        Ok(())
    }

    pub fn del_users(&self, usernames: &[&str]) -> Result<usize, &'static str> {
        if usernames.contains(&"default") {
            return Err("The 'default' user cannot be removed");
        }
        let mut users = self.users.write();
        let mut removed = 0;
        for &name in usernames {
            if users.remove(name).is_some() {
                removed += 1;
            }
        }
        if removed > 0 {
            self.refresh_flags(&users);
        }
        Ok(removed)
    }

    pub fn get_user(&self, username: &str) -> Option<AclUser> {
        self.users.read().get(username).cloned()
    }

    pub fn list_users(&self) -> Vec<String> {
        let users = self.users.read();
        let mut out = Vec::with_capacity(users.len());
        if let Some(def) = users.get("default") {
            out.push(def.format_list_entry());
        }
        for (name, user) in users.iter() {
            if name != "default" {
                out.push(user.format_list_entry());
            }
        }
        out
    }

    pub fn usernames(&self) -> Vec<String> {
        let users = self.users.read();
        let mut out = Vec::with_capacity(users.len());
        if users.contains_key("default") {
            out.push("default".to_string());
        }
        for name in users.keys() {
            if name != "default" {
                out.push(name.clone());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn format_commands_round_trips() {
        let reg = AclRegistry::new(None);
        reg.set_user(
            "tenant_a",
            &[
                "on",
                ">passA",
                "~tenant_a:*",
                "+@read",
                "+@write",
                "-flushall",
            ],
        )
        .unwrap();
        let u = reg.get_user("tenant_a").unwrap();
        let formatted = u.format_commands();
        let mut rebuilt = AclUser::new_restricted("rebuilt".into());
        for tok in formatted.split_whitespace() {
            rebuilt.apply_rule(tok).unwrap();
        }
        assert_eq!(rebuilt.cmd_mask, u.cmd_mask);
    }

    #[test]
    fn fast_path_toggles_cleanly() {
        let reg = AclRegistry::new(Some("s3cret"));
        assert!(reg.is_fast_unrestricted());
        assert!(!reg.can_auto_auth_default());

        reg.set_user("tenant_a", &["on", ">passA", "~tenant_a:*", "+@read"])
            .unwrap();
        assert!(!reg.is_fast_unrestricted());

        assert_eq!(reg.del_users(&["tenant_a"]), Ok(1));
        assert!(reg.is_fast_unrestricted());

        reg.set_user("default", &["-flushall"]).unwrap();
        assert!(!reg.is_fast_unrestricted());
    }
}
