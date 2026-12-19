//! Differential testing against a real Redis: random command sequences are sent to both servers and
//! the raw replies must match byte for byte (after normalizing time-dependent and unordered replies).
//!
//! Inputs avoided on purpose: a relative EX/PX expiry whose `now + n` overflows an i64 in SET, SETEX,
//! PSETEX and GETEX. Redis detects that overflow through signed wraparound, which is undefined
//! behavior in C, so the reply depends on how Redis was compiled (Linux/gcc returns the intended
//! "invalid expire time" error, which CrabCache matches; Homebrew/clang on macOS accepts the command).
//!
//! Redis comes from `CRABCACHE_DIFF_REDIS=host:port` (it will be FLUSHALLed) or a `redis-server`
//! binary on PATH started on a free port. Set `CRABCACHE_REQUIRE_REDIS=1` (as CI does) to fail
//! instead of skipping when neither is available.

mod common;

use common::{Raw, Rng, TestServer, array_items, reply_len, session_json, wait_for_packed};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct RedisProcess(Option<Child>);

impl Drop for RedisProcess {
    fn drop(&mut self) {
        if let Some(c) = &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn redis_target() -> Option<(SocketAddr, RedisProcess)> {
    if let Ok(addr) = std::env::var("CRABCACHE_DIFF_REDIS") {
        return Some((
            addr.parse()
                .expect("CRABCACHE_DIFF_REDIS must be host:port"),
            RedisProcess(None),
        ));
    }
    let port = TcpListener::bind("127.0.0.1:0")
        .ok()?
        .local_addr()
        .ok()?
        .port();
    let child = Command::new("redis-server")
        .args([
            "--port",
            &port.to_string(),
            "--bind",
            "127.0.0.1",
            "--save",
            "",
            "--appendonly",
            "no",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let guard = RedisProcess(Some(child));
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while TcpStream::connect(addr).is_err() {
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Some((addr, guard))
}

fn connect_redis() -> Option<(SocketAddr, RedisProcess)> {
    let target = redis_target();
    if target.is_none() {
        if std::env::var("CRABCACHE_REQUIRE_REDIS").is_ok() {
            panic!("differential tests require Redis (CRABCACHE_REQUIRE_REDIS is set)");
        }
        eprintln!("SKIPPED: no redis-server on PATH and CRABCACHE_DIFF_REDIS unset");
    }
    target
}

const KEYS: &[&str] = &[
    "k0", "k1", "k2", "k3", "k4", "k5", "k6", "k7", "user:1", "user:2", "a b",
];
const VALUES: &[&[u8]] = &[
    b"",
    b"0",
    b"1",
    b"-1",
    b"42",
    b"abc",
    b"a b",
    b"9223372036854775807",
    b"-9223372036854775808",
    b"01",
    b"+1",
    b" 1",
    b"3.14",
    b"\x00\xff\r\n",
    b"NULL",
    b"OK",
];
const INTS: &[&str] = &[
    "0",
    "1",
    "-1",
    "5",
    "100",
    "-100",
    "abc",
    "",
    "1.5",
    "9223372036854775807",
    "-9223372036854775808",
    "9223372036854775808",
    "01",
];
/// Relative expiries: long enough never to elapse during a run, or invalid. Short TTLs would make
/// replies depend on timing. Absolute ones in the past come from `EXPIREAT`-style "1" below.
const TTLS: &[&str] = &[
    "1000",
    "100000",
    "1000000",
    "0",
    "-5",
    "abc",
    "9223372036854775807",
];
const PATTERNS: &[&str] = &[
    "*", "k*", "k[1-3]", "k?", "user:*", "*:*", "[^k]*", "a\\ b", "nomatch",
];

fn far_future_secs() -> String {
    (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 1_000_000)
        .to_string()
}

/// Builds one random command (as owned argument byte strings).
fn random_command(r: &mut Rng) -> Vec<Vec<u8>> {
    let k = |r: &mut Rng| r.pick(KEYS).as_bytes().to_vec();
    let v = |r: &mut Rng| -> Vec<u8> {
        if r.chance(10) {
            vec![b'x'; 300 + r.below(200) as usize]
        } else {
            r.pick(VALUES).to_vec()
        }
    };
    let i = |r: &mut Rng| r.pick(INTS).as_bytes().to_vec();
    let ttl = |r: &mut Rng| -> Vec<u8> {
        match r.below(10) {
            0 => far_future_secs().into_bytes(),
            1 => (far_future_secs() + "000").into_bytes(),
            _ => r.pick(TTLS).as_bytes().to_vec(),
        }
    };
    // Absolute deadlines: far future, long past ("1"), or invalid.
    let at = |r: &mut Rng| -> Vec<u8> {
        match r.below(4) {
            0 => b"1".to_vec(),
            1 => far_future_secs().into_bytes(),
            _ => r.pick(TTLS).as_bytes().to_vec(),
        }
    };
    let ttl_no_overflow = |r: &mut Rng| -> Vec<u8> {
        r.pick(&["1000", "100000", "1000000", "0", "-5", "abc"])
            .as_bytes()
            .to_vec()
    };
    // Millisecond variants: a relative "1000" ms could elapse mid-run, so scale those up.
    let ttl_ms_no_overflow = |r: &mut Rng| -> Vec<u8> {
        let t = ttl_no_overflow(r);
        if t == b"1000" {
            b"100000000".to_vec()
        } else {
            t
        }
    };
    let s = |x: &str| x.as_bytes().to_vec();

    let mut cmd: Vec<Vec<u8>> = match r.below(40) {
        0..=4 => {
            let mut c = vec![s("SET"), k(r), v(r)];
            for _ in 0..r.below(3) {
                match r.below(8) {
                    0 => c.push(s("NX")),
                    1 => c.push(s("XX")),
                    2 => c.push(s("GET")),
                    3 => c.push(s("KEEPTTL")),
                    4 => c.extend([s("EX"), ttl(r)]),
                    5 => c.extend([s("PX"), ttl_ms_no_overflow(r)]),
                    6 => c.extend([s("EXAT"), at(r)]),
                    _ => c.extend([s("PXAT"), at(r)]),
                }
            }
            c
        }
        5..=7 => vec![s("GET"), k(r)],
        8 => vec![s("GETDEL"), k(r)],
        9 => vec![s("GETSET"), k(r), v(r)],
        10 => vec![s("SETNX"), k(r), v(r)],
        11 => match r.below(2) {
            0 => vec![s("SETEX"), k(r), ttl(r), v(r)],
            _ => vec![s("PSETEX"), k(r), ttl_ms_no_overflow(r), v(r)],
        },
        12 => {
            let mut c = vec![s("GETEX"), k(r)];
            match r.below(6) {
                0 => c.push(s("PERSIST")),
                1 => c.extend([s("EX"), ttl_no_overflow(r)]),
                2 => c.extend([s("PX"), ttl_ms_no_overflow(r)]),
                3 => c.extend([s("EXAT"), at(r)]),
                4 => c.extend([s("PERSIST"), s("EX"), ttl_no_overflow(r)]),
                _ => {}
            }
            c
        }
        13 => {
            let mut c = vec![s("MGET")];
            c.extend((0..1 + r.below(4)).map(|_| k(r)));
            c
        }
        14 | 15 => {
            let mut c = vec![s(r.pick(&["MSET", "MSETNX"]))];
            for _ in 0..1 + r.below(3) {
                c.push(k(r));
                c.push(v(r));
            }
            if r.chance(10) {
                c.pop();
            }
            c
        }
        16..=18 => vec![s(r.pick(&["INCR", "DECR"])), k(r)],
        19 | 20 => vec![s(r.pick(&["INCRBY", "DECRBY"])), k(r), i(r)],
        21 => vec![s("APPEND"), k(r), v(r)],
        22 => vec![s("STRLEN"), k(r)],
        23 => vec![s("GETRANGE"), k(r), i(r), i(r)],
        24 | 25 => {
            let mut c = vec![s(r.pick(&["DEL", "UNLINK", "EXISTS", "TOUCH"]))];
            c.extend((0..1 + r.below(3)).map(|_| k(r)));
            c
        }
        26..=28 => {
            let name = r.pick(&["EXPIRE", "PEXPIRE", "EXPIREAT", "PEXPIREAT"]);
            let when = if name.ends_with("AT") && r.chance(50) {
                if name.starts_with('P') {
                    far_future_secs() + "000"
                } else {
                    far_future_secs()
                }
            } else if name.starts_with('P') {
                r.pick(&["100000000", "0", "-5", "abc", "9223372036854775807"])
                    .to_string()
            } else {
                r.pick(TTLS).to_string()
            };
            let mut c = vec![s(name), k(r), s(&when)];
            // GT/LT compare deadlines. With relative expiries, applying the same TTL twice within one
            // millisecond gives equal deadlines, so the reply would depend on timing; use them only
            // with absolute deadlines.
            let flags: &[&str] = if name.ends_with("AT") {
                &["NX", "XX", "GT", "LT", "BAD"]
            } else {
                &["NX", "XX", "BAD"]
            };
            for _ in 0..r.below(3) {
                c.push(s(r.pick(flags)));
            }
            c
        }
        29 | 30 => vec![
            s(r.pick(&[
                "TTL",
                "PTTL",
                "EXPIRETIME",
                "PEXPIRETIME",
                "PERSIST",
                "TYPE",
            ])),
            k(r),
        ],
        31 => vec![s(r.pick(&["RENAME", "RENAMENX"])), k(r), k(r)],
        32 => vec![s("KEYS"), s(r.pick(PATTERNS))],
        33 => vec![s("DBSIZE")],
        34 => match r.below(4) {
            0 => vec![s("PING")],
            1 => vec![s("PING"), v(r)],
            2 => vec![s("ECHO"), v(r)],
            _ => vec![s("SELECT"), s(r.pick(&["0", "abc", "-1"]))],
        },
        35 => vec![s(r.pick(&["NOSUCHCMD", "foo"])), s("arg1"), s("arg two")],
        36 => vec![s(r.pick(&[
            "GET", "SET", "INCR", "MGET", "EXPIRE", "TTL", "RENAME", "GETRANGE",
        ]))],
        37 if r.chance(5) => vec![s("FLUSHALL")],
        _ => vec![s("SET"), k(r), v(r)],
    };
    // Occasionally lowercase the command name: dispatch is case-insensitive.
    if r.chance(10) {
        cmd[0] = cmd[0].to_ascii_lowercase();
    }
    cmd
}

/// Removes legitimately nondeterministic parts of a reply.
fn normalize(cmd: &[Vec<u8>], reply: Vec<u8>) -> Vec<u8> {
    let name = cmd[0].to_ascii_uppercase();
    match name.as_slice() {
        // KEYS order is hash order.
        b"KEYS" if reply.starts_with(b"*") => {
            let mut items = array_items(&reply);
            items.sort();
            let mut out = format!("*{}\r\n", items.len()).into_bytes();
            for it in items {
                out.extend(it);
            }
            out
        }
        _ => reply,
    }
}

/// Preserve TTL magnitude: collapsing every positive value hid unit/deadline errors.
/// Relative deadlines differ by request timing; second-based replies also round.
fn replies_match(cmd: &[Vec<u8>], a: &[u8], b: &[u8], elapsed: Duration) -> bool {
    if a == b {
        return true;
    }
    let name = cmd[0].to_ascii_uppercase();
    let millis = match name.as_slice() {
        b"PTTL" | b"PEXPIRETIME" => true,
        b"TTL" | b"EXPIRETIME" => false,
        _ => return false,
    };
    let integer = |v: &[u8]| -> Option<i64> {
        std::str::from_utf8(v.strip_prefix(b":")?.strip_suffix(b"\r\n")?)
            .ok()?
            .parse()
            .ok()
    };
    match (integer(a), integer(b)) {
        (Some(a), Some(b)) if a >= 0 && b >= 0 => {
            let tolerance = if millis {
                elapsed.as_millis() as u64 + 2
            } else {
                elapsed.as_secs() + 1
            };
            a.abs_diff(b) <= tolerance
        }
        _ => false,
    }
}

#[test]
fn ttl_comparison_rejects_wrong_units_and_preserves_missing_sentinels() {
    for name in ["TTL", "PTTL", "EXPIRETIME", "PEXPIRETIME"] {
        let cmd = vec![name.as_bytes().to_vec()];
        assert!(!replies_match(
            &cmd,
            b":1000\r\n",
            b":1000000\r\n",
            Duration::ZERO
        ));
        assert!(!replies_match(&cmd, b":-1\r\n", b":-2\r\n", Duration::ZERO));
        assert!(!replies_match(&cmd, b":-1\r\n", b":0\r\n", Duration::ZERO));
        assert!(replies_match(
            &cmd,
            b":1000\r\n",
            b":1001\r\n",
            Duration::ZERO
        ));
    }
}

fn hash_pairs(reply: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    assert!(
        reply.starts_with(b"*") || reply.starts_with(b"%"),
        "expected array/map for HGETALL: {:?}",
        String::from_utf8_lossy(reply)
    );
    let first = reply.windows(2).position(|w| w == b"\r\n").unwrap() + 2;
    let count: usize = std::str::from_utf8(&reply[1..first - 2])
        .unwrap()
        .parse()
        .unwrap();
    let total_elems = if reply.starts_with(b"%") {
        count * 2
    } else {
        count
    };
    let mut elems = Vec::with_capacity(total_elems);
    let mut pos = first;
    for _ in 0..total_elems {
        let len = reply_len(reply, pos).unwrap();
        elems.push(reply[pos..pos + len].to_vec());
        pos += len;
    }
    elems
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[k, v]| (k.clone(), v.clone()))
        .collect()
}

fn set_items(reply: &[u8]) -> (u8, Vec<Vec<u8>>) {
    let tag = reply[0];
    assert!(
        tag == b'*' || tag == b'~',
        "expected array/set: {:?}",
        String::from_utf8_lossy(reply)
    );
    let first = reply.windows(2).position(|w| w == b"\r\n").unwrap() + 2;
    let n: usize = std::str::from_utf8(&reply[1..first - 2])
        .unwrap()
        .parse()
        .unwrap();
    let mut items = Vec::with_capacity(n);
    let mut pos = first;
    for _ in 0..n {
        let len = reply_len(reply, pos).unwrap();
        items.push(reply[pos..pos + len].to_vec());
        pos += len;
    }
    (tag, items)
}

/// Check final state as well as immediate replies: a wrong write can otherwise go unread.
fn compare_state(redis: &mut Raw, crab: &mut Raw) {
    let cmd = vec![b"KEYS".to_vec(), b"*".to_vec()];
    let keys = normalize(&cmd, redis.cmd(&[b"KEYS", b"*"]));
    assert_eq!(keys, normalize(&cmd, crab.cmd(&[b"KEYS", b"*"])));
    for encoded in array_items(&keys) {
        let header = encoded.windows(2).position(|w| w == b"\r\n").unwrap() + 2;
        let key = &encoded[header..encoded.len() - 2];
        let kind = redis.cmd(&[b"TYPE", key]);
        assert_eq!(kind, crab.cmd(&[b"TYPE", key]), "type for {key:?}");
        match kind.as_slice() {
            b"+string\r\n" => assert_eq!(
                redis.cmd(&[b"GET", key]),
                crab.cmd(&[b"GET", key]),
                "string key {key:?}"
            ),
            b"+hash\r\n" => {
                let mut a = hash_pairs(&redis.cmd(&[b"HGETALL", key]));
                let mut b = hash_pairs(&crab.cmd(&[b"HGETALL", key]));
                a.sort();
                b.sort();
                assert_eq!(a, b, "hash key {key:?}");
            }
            b"+zset\r\n" => assert_eq!(
                redis.cmd(&[b"ZRANGE", key, b"0", b"-1", b"WITHSCORES"]),
                crab.cmd(&[b"ZRANGE", key, b"0", b"-1", b"WITHSCORES"]),
                "zset key {key:?}"
            ),
            b"+list\r\n" => assert_eq!(
                redis.cmd(&[b"LRANGE", key, b"0", b"-1"]),
                crab.cmd(&[b"LRANGE", key, b"0", b"-1"]),
                "list key {key:?}"
            ),
            b"+set\r\n" => {
                let (ta, mut a) = set_items(&redis.cmd(&[b"SMEMBERS", key]));
                let (tb, mut b) = set_items(&crab.cmd(&[b"SMEMBERS", key]));
                a.sort();
                b.sort();
                assert_eq!((ta, a), (tb, b), "set key {key:?}");
            }
            other => panic!("unexpected type {other:?} for {key:?}"),
        }
        let cmd = vec![b"PTTL".to_vec(), key.to_vec()];
        let started = Instant::now();
        let a = redis.cmd(&[b"PTTL", key]);
        let b = crab.cmd(&[b"PTTL", key]);
        // Deadlines may have been set earlier in the sequence by separate requests.
        assert!(
            replies_match(&cmd, &a, &b, started.elapsed() + Duration::from_millis(100)),
            "TTL state for {key:?}: {a:?} != {b:?}"
        );
    }
}

fn show(cmd: &[Vec<u8>]) -> String {
    cmd.iter()
        .map(|a| format!("{:?}", String::from_utf8_lossy(a)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// One test running both phases in sequence: an external Redis (`CRABCACHE_DIFF_REDIS`) is shared
/// state, and test runners execute separate tests in parallel.
#[test]
fn commands_match_redis() {
    let Some((redis_addr, _redis)) = connect_redis() else {
        return;
    };
    for resp3 in [false, true] {
        sequential_commands_match(redis_addr, resp3);
        pipelined_batches_match(redis_addr, resp3);
        packed_values_match(redis_addr, resp3);
        hash_zset_and_multi_match(redis_addr, resp3);
        list_set_and_multi_match(redis_addr, resp3);
        flush_variants_match(redis_addr, resp3);
    }
}

/// `FLUSHALL`/`FLUSHDB` with and without `ASYNC|SYNC`, including the option errors, must reply like Redis, and
/// the keyspace must be empty right after, whichever way the memory is released.
fn flush_variants_match(redis_addr: SocketAddr, resp3: bool) {
    let srv = TestServer::start(&[]);
    let (mut redis, mut crab) = connect_pair(redis_addr, &srv, resp3);
    let fill = |redis: &mut Raw, crab: &mut Raw| {
        for (k, v) in [("fa", "1"), ("fb", "2"), ("fc", "3")] {
            send_and_assert_same(redis, crab, &[b"SET", k.as_bytes(), v.as_bytes()], "fill");
        }
        send_and_assert_same(redis, crab, &[b"HSET", b"fh", b"f", b"v"], "fill hash");
        send_and_assert_same(redis, crab, &[b"RPUSH", b"fl", b"a", b"b"], "fill list");
    };
    let variants: &[&[&[u8]]] = &[
        &[b"FLUSHALL"],
        &[b"FLUSHDB"],
        &[b"FLUSHALL", b"ASYNC"],
        &[b"FLUSHALL", b"SYNC"],
        &[b"FLUSHDB", b"ASYNC"],
        &[b"FLUSHDB", b"SYNC"],
        &[b"flushall", b"async"],
        &[b"flushdb", b"Sync"],
    ];
    for args in variants {
        fill(&mut redis, &mut crab);
        send_and_assert_same(&mut redis, &mut crab, args, "flush variant");
        send_and_assert_same(&mut redis, &mut crab, &[b"DBSIZE"], "dbsize after flush");
        send_and_assert_same(
            &mut redis,
            &mut crab,
            &[b"EXISTS", b"fa", b"fh", b"fl"],
            "exists after flush",
        );
    }
    let bad: &[&[&[u8]]] = &[
        &[b"FLUSHALL", b"FOO"],
        &[b"FLUSHDB", b"FOO"],
        &[b"FLUSHALL", b"ASYNC", b"SYNC"],
        &[b"FLUSHDB", b"SYNC", b"SYNC"],
        &[b"FLUSHALL", b"ASYNC", b"EXTRA"],
        &[b"FLUSHALL", b""],
    ];
    for args in bad {
        fill(&mut redis, &mut crab);
        send_and_assert_same(&mut redis, &mut crab, args, "flush bad option");
        // A rejected command must not flush anything.
        send_and_assert_same(
            &mut redis,
            &mut crab,
            &[b"DBSIZE"],
            "dbsize after rejected flush",
        );
    }
    // Writes right after an ASYNC flush land in the fresh keyspace and are visible.
    send_and_assert_same(&mut redis, &mut crab, &[b"FLUSHALL", b"ASYNC"], "flush");
    send_and_assert_same(
        &mut redis,
        &mut crab,
        &[b"SET", b"after", b"1"],
        "set after flush",
    );
    send_and_assert_same(
        &mut redis,
        &mut crab,
        &[b"GET", b"after"],
        "get after flush",
    );
    send_and_assert_same(&mut redis, &mut crab, &[b"DBSIZE"], "dbsize");
}

fn send_and_assert_same(redis: &mut Raw, crab: &mut Raw, args: &[&[u8]], label: &str) {
    let a = redis.cmd(args);
    let b = crab.cmd(args);
    assert!(
        a == b,
        "{label}: {:?}\n  redis:     {:?}\n  crabcache: {:?}",
        args.iter()
            .map(|x| String::from_utf8_lossy(x).into_owned())
            .collect::<Vec<_>>(),
        String::from_utf8_lossy(&a),
        String::from_utf8_lossy(&b),
    );
}

fn hash_zset_and_multi_match(redis_addr: SocketAddr, resp3: bool) {
    let srv = TestServer::start(&[]);
    let (mut redis, mut crab) = connect_pair(redis_addr, &srv, resp3);

    let script: &[&[&[u8]]] = &[
        // Setup string, hash, and zset keys for WRONGTYPE + type checks
        &[b"SET", b"s1", b"val"],
        &[b"HSET", b"h1", b"f1", b"10", b"f2", b"hello", b"f3", b"+1"],
        &[b"HMSET", b"h1", b"f4", b"01", b"f5", b"-5"],
        &[
            b"ZADD", b"z1", b"1", b"b", b"1", b"a", b"2.5", b"c", b"-inf", b"neg", b"+inf", b"pos",
        ],
        &[b"TYPE", b"s1"],
        &[b"TYPE", b"h1"],
        &[b"TYPE", b"z1"],
        &[b"TYPE", b"missing"],
        // WRONGTYPE matrix
        &[b"GET", b"h1"],
        &[b"GET", b"z1"],
        &[b"GETSET", b"h1", b"x"],
        &[b"GETDEL", b"z1"],
        &[b"APPEND", b"h1", b"x"],
        &[b"INCR", b"z1"],
        &[b"STRLEN", b"h1"],
        &[b"GETRANGE", b"z1", b"0", b"1"],
        &[b"MGET", b"s1", b"h1", b"z1"],
        &[b"SETNX", b"h1", b"x"],
        &[b"SET", b"h1", b"x", b"GET"],
        &[b"HSET", b"s1", b"f", b"v"],
        &[b"HGET", b"z1", b"f"],
        &[b"HMGET", b"s1", b"f1", b"f2"],
        &[b"HDEL", b"z1", b"f"],
        &[b"HEXISTS", b"s1", b"f"],
        &[b"HLEN", b"z1"],
        &[b"HGETALL", b"s1"],
        &[b"HKEYS", b"z1"],
        &[b"HVALS", b"s1"],
        &[b"HINCRBY", b"z1", b"f", b"1"],
        &[b"HSCAN", b"s1", b"0"],
        &[b"HEXPIRE", b"s1", b"10", b"FIELDS", b"1", b"f"],
        &[b"HPTTL", b"z1", b"FIELDS", b"1", b"f"],
        &[b"ZADD", b"s1", b"1", b"m"],
        &[b"ZREM", b"h1", b"m"],
        &[b"ZSCORE", b"s1", b"m"],
        &[b"ZRANK", b"h1", b"m"],
        &[b"ZREVRANK", b"s1", b"m"],
        &[b"ZCARD", b"h1"],
        &[b"ZRANGE", b"s1", b"0", b"-1"],
        &[b"ZREVRANGE", b"h1", b"0", b"-1"],
        &[b"ZRANGEBYSCORE", b"s1", b"-inf", b"+inf"],
        &[b"ZREMRANGEBYSCORE", b"h1", b"-inf", b"+inf"],
        &[b"ZINCRBY", b"s1", b"1", b"m"],
        // Hash commands & edge cases
        &[b"HGET", b"h1", b"f2"],
        &[b"HGET", b"h1", b"missing"],
        &[b"HMGET", b"h1", b"f1", b"missing", b"f2"],
        &[b"HEXISTS", b"h1", b"f1"],
        &[b"HEXISTS", b"h1", b"missing"],
        &[b"HLEN", b"h1"],
        &[b"HGETALL", b"h1"],
        &[b"HGETALL", b"missing"],
        &[b"HKEYS", b"h1"],
        &[b"HVALS", b"h1"],
        &[b"HINCRBY", b"h1", b"f1", b"5"],
        &[b"HINCRBY", b"h1", b"newf", b"-3"],
        &[b"HINCRBY", b"h1", b"f2", b"1"],
        &[b"HINCRBY", b"h1", b"f3", b"1"],
        &[b"HINCRBY", b"h1", b"f4", b"1"],
        &[b"HSCAN", b"h1", b"0", b"COUNT", b"100"],
        &[b"HSCAN", b"h1", b"0", b"MATCH", b"f*", b"COUNT", b"100"],
        &[b"HDEL", b"h1", b"f3", b"f4", b"missing"],
        &[b"HEXPIRE", b"h1", b"1000", b"LT", b"FIELDS", b"1", b"f1"],
        &[
            b"HEXPIRE", b"h1", b"1000", b"NX", b"FIELDS", b"2", b"f1", b"f2",
        ],
        &[b"HEXPIRE", b"h1", b"0", b"FIELDS", b"1", b"f5"],
        // ZSet commands & edge cases
        &[b"ZCARD", b"z1"],
        &[b"ZSCORE", b"z1", b"a"],
        &[b"ZSCORE", b"z1", b"neg"],
        &[b"ZSCORE", b"z1", b"pos"],
        &[b"ZSCORE", b"z1", b"missing"],
        &[b"ZRANK", b"z1", b"a"],
        &[b"ZRANK", b"z1", b"b"],
        &[b"ZREVRANK", b"z1", b"a"],
        &[b"ZREVRANK", b"z1", b"b"],
        &[b"ZRANGE", b"z1", b"0", b"-1", b"WITHSCORES"],
        &[b"ZREVRANGE", b"z1", b"0", b"-1", b"WITHSCORES"],
        &[b"ZRANGE", b"z1", b"1", b"2"],
        &[b"ZRANGE", b"z1", b"10", b"20"],
        &[b"ZRANGEBYSCORE", b"z1", b"(1", b"inf", b"WITHSCORES"],
        &[
            b"ZRANGEBYSCORE",
            b"z1",
            b"-inf",
            b"2.5",
            b"LIMIT",
            b"1",
            b"2",
        ],
        &[b"ZADD", b"z1", b"NX", b"CH", b"99", b"a", b"5", b"d"],
        &[b"ZADD", b"z1", b"XX", b"CH", b"10", b"a", b"10", b"missing"],
        &[
            b"ZADD", b"z1", b"GT", b"20", b"a", b"2", b"b", b"3", b"gt_new",
        ],
        &[
            b"ZADD", b"z1", b"LT", b"1", b"c", b"100", b"d", b"4", b"lt_new",
        ],
        &[b"ZADD", b"z1", b"nan", b"bad"],
        &[b"ZADD", b"z1", b" 1.5", b"bad"],
        &[b"ZADD", b"z1", b"NX", b"XX", b"1", b"bad"],
        &[b"ZADD", b"z1", b"GT", b"LT", b"1", b"bad"],
        &[b"ZINCRBY", b"z1", b"2.5", b"b"],
        &[b"ZINCRBY", b"z1", b"-inf", b"pos"],
        &[b"ZREM", b"z1", b"gt_new", b"missing"],
        &[b"ZREMRANGEBYSCORE", b"z1", b"4", b"10"],
        // Keyspace commands on hash/zset
        &[b"EXISTS", b"s1", b"h1", b"z1", b"missing"],
        &[b"TOUCH", b"h1", b"z1"],
        &[b"RENAME", b"h1", b"h1_moved"],
        &[b"RENAMENX", b"z1", b"h1_moved"],
        &[b"RENAME", b"h1_moved", b"h1"],
        // MULTI / EXEC / DISCARD / EXECABORT / RESET
        &[b"EXEC"],
        &[b"DISCARD"],
        &[b"MULTI"],
        &[b"SET", b"tx_s", b"v1"],
        &[b"HSET", b"tx_h", b"f1", b"1", b"f2", b"2"],
        &[b"ZADD", b"tx_z", b"1.5", b"m1", b"2.5", b"m2"],
        &[b"GET", b"tx_h"],
        &[b"HGETALL", b"tx_h"],
        &[b"ZRANGE", b"tx_z", b"0", b"-1", b"WITHSCORES"],
        &[b"MULTI"],
        &[b"EXEC"],
        &[b"MULTI"],
        &[b"SET", b"tx_s", b"discarded"],
        &[b"DISCARD"],
        &[b"GET", b"tx_s"],
        &[b"MULTI"],
        &[b"SET", b"tx_s", b"aborted"],
        &[b"SET", b"only_key"],
        &[b"EXEC"],
        &[b"GET", b"tx_s"],
        &[b"MULTI"],
        &[b"NOSUCHCMD", b"1"],
        &[b"EXEC"],
        &[b"MULTI"],
        &[b"SET", b"tx_s", b"reset_discarded"],
        &[b"RESET"],
        &[b"GET", b"tx_s"],
    ];

    for (idx, args) in script.iter().enumerate() {
        send_and_assert_same(
            &mut redis,
            &mut crab,
            args,
            &format!("resp3={resp3} script#{idx}"),
        );
    }
    if resp3 {
        // RESET in script switched both connections back to RESP2; restore RESP3 for state check.
        assert!(redis.cmd(&[b"HELLO", b"3"]).starts_with(b"%"));
        assert!(crab.cmd(&[b"HELLO", b"3"]).starts_with(b"%"));
    }

    // Verify HPTTL matches Redis within timing tolerance, and key removal when last field expires.
    let hpttl_a = redis.cmd(&[b"HPTTL", b"h1", b"FIELDS", b"3", b"f1", b"f2", b"newf"]);
    let hpttl_b = crab.cmd(&[b"HPTTL", b"h1", b"FIELDS", b"3", b"f1", b"f2", b"newf"]);
    let items_a = array_items(&hpttl_a);
    let items_b = array_items(&hpttl_b);
    assert_eq!(items_a.len(), 3);
    assert_eq!(items_b.len(), 3);
    assert_eq!(items_a[2], b":-1\r\n");
    assert_eq!(items_b[2], b":-1\r\n");
    let parse_int = |v: &[u8]| -> i64 {
        std::str::from_utf8(v.strip_prefix(b":").unwrap().strip_suffix(b"\r\n").unwrap())
            .unwrap()
            .parse()
            .unwrap()
    };
    assert!(parse_int(&items_a[0]).abs_diff(parse_int(&items_b[0])) <= 2000);
    assert!(parse_int(&items_a[1]).abs_diff(parse_int(&items_b[1])) <= 2000);

    send_and_assert_same(
        &mut redis,
        &mut crab,
        &[b"HSET", b"ephemeral", b"f", b"v"],
        "ephemeral set",
    );
    send_and_assert_same(
        &mut redis,
        &mut crab,
        &[b"HEXPIRE", b"ephemeral", b"0", b"FIELDS", b"1", b"f"],
        "ephemeral hexpire 0",
    );
    send_and_assert_same(
        &mut redis,
        &mut crab,
        &[b"TYPE", b"ephemeral"],
        "ephemeral type",
    );

    // Randomized multi-type + MULTI/EXEC fuzzing
    let mut r = Rng(0xFA5E_2A01 ^ u64::from(resp3));
    let keys = ["mk0", "mk1", "mk2", "mk3", "mk4", "mk5"];
    let fields = ["f0", "f1", "f2", "f3", "f4"];
    let members = ["m0", "m1", "m2", "m3", "m4"];
    let scores = ["0", "1", "-1", "2.5", "-2.5", "inf", "-inf", "nan", "abc"];
    let vals = ["0", "1", "-5", "abc", "+1", "01", ""];
    let s = |x: &str| x.as_bytes().to_vec();
    let mut in_multi = false;

    for step in 0..800 {
        let cmd: Vec<Vec<u8>> = match r.below(24) {
            0 | 1 => vec![s("SET"), s(r.pick(&keys)), s(r.pick(&vals))],
            2 => vec![s("GET"), s(r.pick(&keys))],
            3 | 4 => vec![
                s("HSET"),
                s(r.pick(&keys)),
                s(r.pick(&fields)),
                s(r.pick(&vals)),
                s(r.pick(&fields)),
                s(r.pick(&vals)),
            ],
            5 => vec![s("HGET"), s(r.pick(&keys)), s(r.pick(&fields))],
            6 => vec![
                s("HMGET"),
                s(r.pick(&keys)),
                s(r.pick(&fields)),
                s(r.pick(&fields)),
            ],
            7 => vec![
                s("HDEL"),
                s(r.pick(&keys)),
                s(r.pick(&fields)),
                s(r.pick(&fields)),
            ],
            8 => vec![
                s("HINCRBY"),
                s(r.pick(&keys)),
                s(r.pick(&fields)),
                s(r.pick(&vals)),
            ],
            9 => vec![s("HGETALL"), s(r.pick(&keys))],
            10 => vec![s("HLEN"), s(r.pick(&keys))],
            11 | 12 => {
                let mut c = vec![s("ZADD"), s(r.pick(&keys))];
                match r.below(6) {
                    0 => c.push(s("NX")),
                    1 => c.push(s("XX")),
                    2 => c.push(s("GT")),
                    3 => c.push(s("LT")),
                    4 => c.push(s("CH")),
                    _ => {}
                }
                c.extend([s(r.pick(&scores)), s(r.pick(&members))]);
                c
            }
            13 => vec![s("ZREM"), s(r.pick(&keys)), s(r.pick(&members))],
            14 => vec![s("ZSCORE"), s(r.pick(&keys)), s(r.pick(&members))],
            15 => vec![s("ZRANK"), s(r.pick(&keys)), s(r.pick(&members))],
            16 => vec![
                s("ZRANGE"),
                s(r.pick(&keys)),
                s("0"),
                s("-1"),
                s("WITHSCORES"),
            ],
            17 => vec![s("ZRANGEBYSCORE"), s(r.pick(&keys)), s("-inf"), s("inf")],
            18 => vec![
                s("ZINCRBY"),
                s(r.pick(&keys)),
                s(r.pick(&scores)),
                s(r.pick(&members)),
            ],
            19 => vec![s("DEL"), s(r.pick(&keys))],
            20 => vec![s("TYPE"), s(r.pick(&keys))],
            21 => vec![s("RENAME"), s(r.pick(&keys)), s(r.pick(&keys))],
            22 if !in_multi => {
                in_multi = true;
                vec![s("MULTI")]
            }
            _ if in_multi => {
                in_multi = false;
                vec![s(if r.chance(25) { "DISCARD" } else { "EXEC" })]
            }
            _ => vec![s("DBSIZE")],
        };
        let args: Vec<&[u8]> = cmd.iter().map(Vec::as_slice).collect();
        send_and_assert_same(
            &mut redis,
            &mut crab,
            &args,
            &format!("resp3={resp3} multi={in_multi} step={step}"),
        );
    }
    if in_multi {
        send_and_assert_same(&mut redis, &mut crab, &[b"EXEC"], "final exec");
    }
    compare_state(&mut redis, &mut crab);
}

fn send_and_assert_unordered_set(redis: &mut Raw, crab: &mut Raw, args: &[&[u8]], label: &str) {
    let a = redis.cmd(args);
    let b = crab.cmd(args);
    if a.first() == Some(&b'-') || b.first() == Some(&b'-') {
        assert_eq!(
            a,
            b,
            "{label}: {}\n  redis: {}\n  crab: {}",
            String::from_utf8_lossy(args[0]),
            String::from_utf8_lossy(&a),
            String::from_utf8_lossy(&b)
        );
        return;
    }
    let (ta, mut ia) = set_items(&a);
    let (tb, mut ib) = set_items(&b);
    ia.sort();
    ib.sort();
    assert_eq!(
        (ta, ia),
        (tb, ib),
        "{label}: {:?}\n  redis: {}\n  crab: {}",
        args.iter()
            .map(|x| String::from_utf8_lossy(x).into_owned())
            .collect::<Vec<_>>(),
        String::from_utf8_lossy(&a),
        String::from_utf8_lossy(&b)
    );
}

fn list_set_and_multi_match(redis_addr: SocketAddr, resp3: bool) {
    let srv = TestServer::start(&[]);
    let (mut redis, mut crab) = connect_pair(redis_addr, &srv, resp3);

    let script: &[&[&[u8]]] = &[
        // Setup string, hash, zset, list, and set keys for WRONGTYPE + type checks
        &[b"SET", b"s1", b"val"],
        &[b"HSET", b"h1", b"f1", b"v1"],
        &[b"ZADD", b"z1", b"1", b"m1"],
        &[b"RPUSH", b"l1", b"a", b"b", b"c", b"b", b"d"],
        &[b"LPUSH", b"l1", b"z", b"y"],
        &[b"SADD", b"set1", b"alpha", b"beta", b"gamma"],
        &[b"SADD", b"set2", b"beta", b"delta"],
        &[b"TYPE", b"l1"],
        &[b"TYPE", b"set1"],
        // WRONGTYPE matrix (string/hash/zset vs list/set, and list vs set)
        &[b"GET", b"l1"],
        &[b"GET", b"set1"],
        &[b"HSET", b"l1", b"f", b"v"],
        &[b"ZADD", b"set1", b"1", b"m"],
        &[b"LPUSH", b"s1", b"x"],
        &[b"RPUSH", b"set1", b"x"],
        &[b"LPOP", b"h1"],
        &[b"RPOP", b"set1", b"2"],
        &[b"LLEN", b"set1"],
        &[b"LRANGE", b"s1", b"0", b"-1"],
        &[b"LINDEX", b"set1", b"0"],
        &[b"LSET", b"s1", b"0", b"x"],
        &[b"LREM", b"set1", b"0", b"x"],
        &[b"LTRIM", b"s1", b"0", b"1"],
        &[b"BLPOP", b"s1", b"1"],
        &[b"BRPOP", b"missing", b"set1", b"1"],
        &[b"SADD", b"l1", b"x"],
        &[b"SREM", b"l1", b"a"],
        &[b"SMEMBERS", b"l1"],
        &[b"SISMEMBER", b"s1", b"a"],
        &[b"SMISMEMBER", b"l1", b"a", b"b"],
        &[b"SCARD", b"l1"],
        &[b"SPOP", b"l1"],
        &[b"SPOP", b"l1", b"2"],
        &[b"SRANDMEMBER", b"l1"],
        &[b"SRANDMEMBER", b"l1", b"2"],
        &[b"SUNION", b"missing", b"l1"],
        &[b"SINTER", b"missing", b"s1"],
        &[b"SDIFF", b"missing", b"l1"],
        &[b"SSCAN", b"l1", b"0"],
        // List commands & edge cases
        &[b"LLEN", b"l1"],
        &[b"LLEN", b"missing"],
        &[b"LRANGE", b"l1", b"0", b"-1"],
        &[b"LRANGE", b"l1", b"-3", b"-1"],
        &[b"LRANGE", b"l1", b"5", b"2"],
        &[b"LRANGE", b"missing", b"0", b"-1"],
        &[b"LINDEX", b"l1", b"0"],
        &[b"LINDEX", b"l1", b"-1"],
        &[b"LINDEX", b"l1", b"99"],
        &[b"LINDEX", b"missing", b"0"],
        &[b"LSET", b"l1", b"1", b"Z"],
        &[b"LSET", b"l1", b"-1", b"END"],
        &[b"LSET", b"l1", b"99", b"bad"],
        &[b"LSET", b"missing", b"0", b"bad"],
        &[b"LREM", b"l1", b"-1", b"b"],
        &[b"LREM", b"l1", b"0", b"b"],
        &[b"LREM", b"l1", b"-9223372036854775808", b"a"],
        &[b"LTRIM", b"l1", b"1", b"-2"],
        &[b"LTRIM", b"missing", b"0", b"1"],
        &[b"LPOP", b"l1"],
        &[b"RPOP", b"l1", b"2"],
        &[b"LPOP", b"l1", b"0"],
        &[b"LPOP", b"missing"],
        &[b"LPOP", b"missing", b"2"],
        &[b"LPOP", b"missing", b"0"],
        &[b"LPOP", b"l1", b"-1"],
        &[b"LPOP", b"l1", b"abc"],
        &[b"LPOP", b"l1", b"1", b"extra"],
        &[b"LTRIM", b"l1", b"10", b"20"],
        &[b"TYPE", b"l1"],
        // BLPOP / BRPOP immediate, timeout, errors, and MULTI/EXEC non-blocking
        &[b"RPUSH", b"bl", b"one", b"two", b"three"],
        &[b"BLPOP", b"missing", b"bl", b"1"],
        &[b"BRPOP", b"missing", b"bl", b"1"],
        &[b"BLPOP", b"missing", b"0.02"],
        &[b"BRPOP", b"missing", b"0.02"],
        &[b"BLPOP", b"missing", b"-1"],
        &[b"BLPOP", b"missing", b"abc"],
        &[b"BLPOP", b"missing", b"nan"],
        &[b"BLPOP", b"missing", b"inf"],
        &[b"BLPOP", b"missing", b"1e20"],
        &[b"MULTI"],
        &[b"RPUSH", b"tx_l", b"x", b"y"],
        &[b"LPOP", b"tx_l"],
        &[b"BLPOP", b"missing", b"1"],
        &[b"SADD", b"tx_set", b"m1", b"m2"],
        &[b"SREM", b"tx_set", b"m1"],
        &[b"EXEC"],
        // Set commands & edge cases
        &[b"SCARD", b"set1"],
        &[b"SCARD", b"missing"],
        &[b"SISMEMBER", b"set1", b"alpha"],
        &[b"SISMEMBER", b"set1", b"nope"],
        &[b"SISMEMBER", b"missing", b"alpha"],
        &[b"SMISMEMBER", b"set1", b"alpha", b"nope", b"gamma"],
        &[b"SMISMEMBER", b"missing", b"a", b"b"],
        &[b"SPOP", b"missing"],
        &[b"SPOP", b"missing", b"2"],
        &[b"SPOP", b"set1", b"0"],
        &[b"SPOP", b"set1", b"-1"],
        &[b"SPOP", b"set1", b"abc"],
        &[b"SPOP", b"set1", b"1", b"extra"],
        &[b"SRANDMEMBER", b"missing"],
        &[b"SRANDMEMBER", b"missing", b"2"],
        &[b"SRANDMEMBER", b"set1", b"0"],
        &[b"SRANDMEMBER", b"set1", b"-9223372036854775808"],
        &[b"SRANDMEMBER", b"set1", b"1", b"extra"],
        &[b"SREM", b"set2", b"delta", b"missing"],
        &[b"SREM", b"set2", b"beta"],
        &[b"TYPE", b"set2"],
        // Keyspace & SCAN TYPE
        &[b"RENAME", b"bl", b"bl_moved"],
        &[b"TYPE", b"bl_moved"],
    ];

    for (idx, args) in script.iter().enumerate() {
        send_and_assert_same(
            &mut redis,
            &mut crab,
            args,
            &format!("resp3={resp3} list_set#{idx}"),
        );
    }

    // Unordered set replies compared sorted across RESP2/RESP3
    for (idx, args) in [
        &[b"SMEMBERS".as_slice(), b"set1"][..],
        &[b"SMEMBERS", b"missing"],
        &[b"SUNION", b"set1", b"tx_set", b"missing"],
        &[b"SINTER", b"set1", b"tx_set"],
        &[b"SINTER", b"set1", b"missing"],
        &[b"SDIFF", b"set1", b"tx_set", b"missing"],
        &[b"SDIFF", b"missing", b"set1"],
        &[b"SPOP", b"tx_set", b"10"],
    ]
    .iter()
    .enumerate()
    {
        send_and_assert_unordered_set(
            &mut redis,
            &mut crab,
            args,
            &format!("resp3={resp3} unordered#{idx}"),
        );
    }
    send_and_assert_same(&mut redis, &mut crab, &[b"TYPE", b"tx_set"], "tx_set empty");

    // SSCAN single-shot full scan comparison
    let a = redis.cmd(&[b"SSCAN", b"set1", b"0", b"COUNT", b"100"]);
    let b = crab.cmd(&[b"SSCAN", b"set1", b"0", b"COUNT", b"100"]);
    let outer_a = array_items(&a);
    let outer_b = array_items(&b);
    assert_eq!(outer_a[0], outer_b[0], "sscan cursor");
    let (ta, mut items_a) = set_items(&outer_a[1]);
    let (tb, mut items_b) = set_items(&outer_b[1]);
    items_a.sort();
    items_b.sort();
    assert_eq!((ta, items_a), (tb, items_b), "sscan items");

    // SCAN TYPE list / set
    for ty in [b"list".as_slice(), b"set".as_slice()] {
        let a = redis.cmd(&[b"SCAN", b"0", b"TYPE", ty, b"COUNT", b"100"]);
        let b = crab.cmd(&[b"SCAN", b"0", b"TYPE", ty, b"COUNT", b"100"]);
        let oa = array_items(&a);
        let ob = array_items(&b);
        assert_eq!(oa[0], ob[0], "scan cursor {ty:?}");
        let mut ia = array_items(&oa[1]);
        let mut ib = array_items(&ob[1]);
        ia.sort();
        ib.sort();
        assert_eq!(ia, ib, "scan keys {ty:?}");
    }

    // Randomized multi-type + MULTI/EXEC fuzzing including List & Set
    let mut r = Rng(0x4A11_5E70 ^ u64::from(resp3));
    let keys = ["k0", "k1", "k2", "k3", "k4"];
    let elems = ["a", "b", "c", "d", "0", "1", ""];
    let idxs = ["0", "1", "-1", "-2", "10", "-10", "abc"];
    let s = |x: &str| x.as_bytes().to_vec();
    let mut in_multi = false;

    for step in 0..800 {
        let cmd: Vec<Vec<u8>> = match r.below(24) {
            0 => vec![s("SET"), s(r.pick(&keys)), s(r.pick(&elems))],
            1 => vec![s("GET"), s(r.pick(&keys))],
            2 | 3 => vec![
                s("LPUSH"),
                s(r.pick(&keys)),
                s(r.pick(&elems)),
                s(r.pick(&elems)),
            ],
            4 | 5 => vec![
                s("RPUSH"),
                s(r.pick(&keys)),
                s(r.pick(&elems)),
                s(r.pick(&elems)),
            ],
            6 => vec![s("LPOP"), s(r.pick(&keys))],
            7 => vec![
                s("RPOP"),
                s(r.pick(&keys)),
                s(r.pick(&["0", "1", "2", "-1"])),
            ],
            8 => vec![s("LLEN"), s(r.pick(&keys))],
            9 => vec![
                s("LRANGE"),
                s(r.pick(&keys)),
                s(r.pick(&idxs)),
                s(r.pick(&idxs)),
            ],
            10 => vec![s("LINDEX"), s(r.pick(&keys)), s(r.pick(&idxs))],
            11 => vec![
                s("LSET"),
                s(r.pick(&keys)),
                s(r.pick(&idxs)),
                s(r.pick(&elems)),
            ],
            12 => vec![
                s("LREM"),
                s(r.pick(&keys)),
                s(r.pick(&["0", "1", "-1", "2", "-2"])),
                s(r.pick(&elems)),
            ],
            13 => vec![
                s("LTRIM"),
                s(r.pick(&keys)),
                s(r.pick(&idxs)),
                s(r.pick(&idxs)),
            ],
            14 | 15 => vec![
                s("SADD"),
                s(r.pick(&keys)),
                s(r.pick(&elems)),
                s(r.pick(&elems)),
            ],
            16 => vec![
                s("SREM"),
                s(r.pick(&keys)),
                s(r.pick(&elems)),
                s(r.pick(&elems)),
            ],
            17 => vec![s("SISMEMBER"), s(r.pick(&keys)), s(r.pick(&elems))],
            18 => vec![
                s("SMISMEMBER"),
                s(r.pick(&keys)),
                s(r.pick(&elems)),
                s(r.pick(&elems)),
            ],
            19 => vec![s("SCARD"), s(r.pick(&keys))],
            20 => vec![s("DEL"), s(r.pick(&keys))],
            21 => vec![s("RENAME"), s(r.pick(&keys)), s(r.pick(&keys))],
            22 if !in_multi => {
                in_multi = true;
                vec![s("MULTI")]
            }
            _ if in_multi => {
                in_multi = false;
                vec![s(if r.chance(25) { "DISCARD" } else { "EXEC" })]
            }
            _ => vec![s("TYPE"), s(r.pick(&keys))],
        };
        let args: Vec<&[u8]> = cmd.iter().map(Vec::as_slice).collect();
        send_and_assert_same(
            &mut redis,
            &mut crab,
            &args,
            &format!("resp3={resp3} fuzz4a multi={in_multi} step={step}"),
        );
    }
    if in_multi {
        send_and_assert_same(&mut redis, &mut crab, &[b"EXEC"], "final exec 4a");
    }
    compare_state(&mut redis, &mut crab);
}

/// CrabPack: values compressed in the background must behave exactly like Redis' plain values, also
/// while the compressor keeps re-packing keys that commands just rewrote.
fn packed_values_match(redis_addr: SocketAddr, resp3: bool) {
    const N: u64 = 2000;
    let srv = TestServer::start(&["--compression", "--compression-min-idle", "0"]);
    let (mut redis, mut crab) = connect_pair(redis_addr, &srv, resp3);
    let mut wire = Vec::new();
    for i in 0..N {
        wire.extend(Raw::encode(&[
            b"SET",
            format!("session:{i}").as_bytes(),
            &session_json(i),
        ]));
    }
    for conn in [&mut redis, &mut crab] {
        conn.send(&wire);
        for _ in 0..N {
            assert_eq!(conn.read_reply().unwrap(), b"+OK\r\n");
        }
    }
    let packed = wait_for_packed(&mut crab, N, Duration::from_secs(30));
    assert!(packed == N, "only {packed} of {N} values were compressed");

    let mut r = Rng(0xC0FF_EE11);
    let key = |r: &mut Rng| format!("session:{}", r.below(N + 50)).into_bytes();
    let int = |r: &mut Rng| {
        r.pick(&["0", "5", "-1", "-20", "40", "1000", "-1000"])
            .as_bytes()
            .to_vec()
    };
    let s = |x: &str| x.as_bytes().to_vec();
    for step in 0..5000 {
        let cmd: Vec<Vec<u8>> = match r.below(16) {
            0..=4 => vec![s("GET"), key(&mut r)],
            5 => vec![s("MGET"), key(&mut r), key(&mut r), key(&mut r)],
            6 => vec![s("STRLEN"), key(&mut r)],
            7 => vec![s("GETRANGE"), key(&mut r), int(&mut r), int(&mut r)],
            8 => vec![s("APPEND"), key(&mut r), s(",\"x\":1")],
            9 => vec![s("GETSET"), key(&mut r), session_json(r.next())],
            10 => vec![s("GETDEL"), key(&mut r)],
            11 => vec![s("SET"), key(&mut r), session_json(r.next()), s("GET")],
            12 => vec![s("RENAME"), key(&mut r), key(&mut r)],
            13 => vec![
                s(r.pick(&["EXISTS", "TYPE", "INCR", "PERSIST"])),
                key(&mut r),
            ],
            14 => vec![s("EXPIRE"), key(&mut r), s("100000")],
            _ => vec![s("GETEX"), key(&mut r), s("PERSIST")],
        };
        let args: Vec<&[u8]> = cmd.iter().map(Vec::as_slice).collect();
        let a = redis.cmd(&args);
        let b = crab.cmd(&args);
        assert!(
            a == b,
            "packed step {step}: {}\n  redis:     {:?}\n  crabcache: {:?}",
            show(&cmd),
            String::from_utf8_lossy(&a),
            String::from_utf8_lossy(&b)
        );
    }
    compare_state(&mut redis, &mut crab);
}

/// Connects to both servers, switching both to RESP3 when asked. HELLO replies differ by design
/// (server name, version, client id), so they are not compared.
fn connect_pair(redis_addr: SocketAddr, srv: &TestServer, resp3: bool) -> (Raw, Raw) {
    let mut redis = Raw::connect(redis_addr);
    let mut crab = srv.raw();
    if resp3 {
        for conn in [&mut redis, &mut crab] {
            let hello = conn.cmd(&[b"HELLO", b"3"]);
            assert!(
                hello.starts_with(b"%"),
                "HELLO 3 must reply with a map: {:?}",
                String::from_utf8_lossy(&hello)
            );
        }
    }
    redis.cmd(&[b"FLUSHALL"]);
    (redis, crab)
}

fn sequential_commands_match(redis_addr: SocketAddr, resp3: bool) {
    let srv = TestServer::start(&[]);
    let (mut redis, mut crab) = connect_pair(redis_addr, &srv, resp3);

    let seeds = std::env::var("CRABCACHE_DIFF_SEEDS")
        .map(|s| {
            s.parse::<u64>()
                .expect("CRABCACHE_DIFF_SEEDS must be a positive integer")
        })
        .unwrap_or(20);
    assert!(seeds > 0, "CRABCACHE_DIFF_SEEDS must be positive");
    let mut history: Vec<String> = Vec::new();
    for seed in 1..=seeds {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for step in 0..1500 {
            let cmd = random_command(&mut r);
            let args: Vec<&[u8]> = cmd.iter().map(Vec::as_slice).collect();
            let started = Instant::now();
            let a = normalize(&cmd, redis.cmd(&args));
            let b = normalize(&cmd, crab.cmd(&args));
            history.push(show(&cmd));
            if history.len() > 15 {
                history.remove(0);
            }
            assert!(
                replies_match(&cmd, &a, &b, started.elapsed() + Duration::from_millis(100)),
                "resp3={resp3} seed {seed} step {step}: {}\n  redis:     {:?}\n  crabcache: {:?}\nlast commands:\n  {}",
                show(&cmd),
                String::from_utf8_lossy(&a),
                String::from_utf8_lossy(&b),
                history.join("\n  ")
            );
        }
        compare_state(&mut redis, &mut crab);
    }
}

fn pipelined_batches_match(redis_addr: SocketAddr, resp3: bool) {
    let srv = TestServer::start(&[]);
    let (mut redis, mut crab) = connect_pair(redis_addr, &srv, resp3);

    let mut r = Rng(0xDEAD_BEEF);
    for round in 0..50 {
        let cmds: Vec<Vec<Vec<u8>>> = (0..200).map(|_| random_command(&mut r)).collect();
        let mut wire = Vec::new();
        for c in &cmds {
            let args: Vec<&[u8]> = c.iter().map(Vec::as_slice).collect();
            wire.extend(Raw::encode(&args));
        }
        let started = Instant::now();
        redis.send(&wire);
        crab.send(&wire);
        for (n, c) in cmds.iter().enumerate() {
            let a = normalize(c, redis.read_reply().unwrap());
            let b = normalize(c, crab.read_reply().unwrap());
            assert!(
                replies_match(c, &a, &b, started.elapsed() + Duration::from_millis(100)),
                "resp3={resp3} round {round} cmd {n}: {}\n  redis:     {:?}\n  crabcache: {:?}",
                show(c),
                String::from_utf8_lossy(&a),
                String::from_utf8_lossy(&b)
            );
        }
    }
    compare_state(&mut redis, &mut crab);
}
