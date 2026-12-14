//! End-to-end tests over TCP with the official `redis` Rust client and a raw RESP client.

mod common;

use clap::Parser;
use common::{Raw, TestServer, array_items};
use crabcache::config::Config;
use redis::{Commands, RedisResult, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

fn info_field(con: &mut redis::Connection, field: &str) -> u64 {
    info_text(con, field).parse().unwrap()
}

fn info_text(con: &mut redis::Connection, field: &str) -> String {
    let info: String = redis::cmd("INFO").query(con).unwrap();
    info.lines()
        .find_map(|l| l.strip_prefix(&format!("{field}:")))
        .unwrap_or_else(|| panic!("INFO has no {field}"))
        .trim()
        .to_string()
}

#[test]
fn values_are_binary_safe_and_keep_spaces_and_protocol_words() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("spaces", b"hello big world".to_vec()),
        ("binary", vec![0xff, 0x00, 0xfe, b'\r', b'\n', 0x01]),
        ("null-word", b"NULL".to_vec()),
        ("ok-word", b"OK".to_vec()),
        ("empty", Vec::new()),
        ("big", vec![b'x'; 4 * 1024 * 1024]),
    ];
    for (k, v) in &cases {
        let _: () = con.set(*k, v.as_slice()).unwrap();
    }
    for (k, v) in &cases {
        let got: Vec<u8> = con.get(*k).unwrap();
        assert_eq!(&got, v, "key {k}");
    }
    let missing: Option<Vec<u8>> = con.get("nope").unwrap();
    assert_eq!(
        missing, None,
        "missing key must be nil, distinct from the value \"NULL\""
    );
}

#[test]
fn overwrite_returns_latest_value() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    for i in 0..100 {
        let _: () = con.set("k", i).unwrap();
        let got: i64 = con.get("k").unwrap();
        assert_eq!(got, i);
    }
}

#[test]
fn set_options_and_ttl() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    let r: Option<String> = redis::cmd("SET")
        .arg("k")
        .arg("v")
        .arg("NX")
        .query(&mut con)
        .unwrap();
    assert_eq!(r.as_deref(), Some("OK"));
    let r: Option<String> = redis::cmd("SET")
        .arg("k")
        .arg("v2")
        .arg("NX")
        .query(&mut con)
        .unwrap();
    assert_eq!(r, None);
    let r: Option<String> = redis::cmd("SET")
        .arg("k")
        .arg("v3")
        .arg("XX")
        .arg("GET")
        .query(&mut con)
        .unwrap();
    assert_eq!(r.as_deref(), Some("v"));
    let _: () = redis::cmd("SET")
        .arg("k")
        .arg("v4")
        .arg("EX")
        .arg(100)
        .query(&mut con)
        .unwrap();
    let ttl: i64 = con.ttl("k").unwrap();
    assert!((99..=100).contains(&ttl), "ttl {ttl}");
    let _: () = redis::cmd("SET")
        .arg("k")
        .arg("v5")
        .arg("KEEPTTL")
        .query(&mut con)
        .unwrap();
    let ttl: i64 = con.ttl("k").unwrap();
    assert!(ttl > 0, "KEEPTTL must keep expiry");
    let _: () = con.set("k", "v6").unwrap();
    assert_eq!(
        con.ttl::<_, i64>("k").unwrap(),
        -1,
        "plain SET clears expiry"
    );
    assert_eq!(con.ttl::<_, i64>("missing").unwrap(), -2);
    // A relative expiry that overflows when added to the current time is an error (Redis on Linux;
    // clang-built Redis accepts it because its check relies on undefined signed overflow).
    for cmd in [
        redis::cmd("SET")
            .arg("k")
            .arg("v")
            .arg("PX")
            .arg(i64::MAX)
            .clone(),
        redis::cmd("PSETEX").arg("k").arg(i64::MAX).arg("v").clone(),
        redis::cmd("SET")
            .arg("k")
            .arg("v")
            .arg("EX")
            .arg(i64::MAX / 1000)
            .clone(),
    ] {
        let e = cmd.query::<()>(&mut con).unwrap_err().to_string();
        assert!(e.contains("invalid expire time"), "{e}");
    }
    let err: RedisResult<()> = redis::cmd("SET")
        .arg("k")
        .arg("v")
        .arg("EX")
        .arg(0)
        .query(&mut con);
    assert!(
        err.unwrap_err()
            .to_string()
            .contains("invalid expire time in 'set' command")
    );
}

#[test]
fn keys_expire_lazily_and_actively() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    let _: () = redis::cmd("SET")
        .arg("lazy")
        .arg("v")
        .arg("PX")
        .arg(50)
        .query(&mut con)
        .unwrap();
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(con.get::<_, Option<String>>("lazy").unwrap(), None);

    // Never read again: active expiration must delete them.
    for i in 0..2000 {
        let _: () = redis::cmd("SET")
            .arg(format!("k{i}"))
            .arg("v")
            .arg("PX")
            .arg(100)
            .query(&mut con)
            .unwrap();
    }
    let _: () = con.set("persistent", "v").unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let n: usize = redis::cmd("DBSIZE").query(&mut con).unwrap();
        if n == 1 {
            break;
        }
        assert!(Instant::now() < deadline, "active expiry left {n} keys");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(info_field(&mut con, "expired_keys") >= 2001);
}

#[test]
fn counters_are_atomic_across_concurrent_clients() {
    let srv = TestServer::start(&[]);
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let url = srv.url();
            std::thread::spawn(move || {
                let mut con = redis::Client::open(url).unwrap().get_connection().unwrap();
                for _ in 0..2000 {
                    let _: i64 = con.incr("counter", 1).unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let mut con = srv.client();
    assert_eq!(con.get::<_, i64>("counter").unwrap(), 16_000);
}

#[test]
fn incr_errors() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    let _: () = con.set("s", "abc").unwrap();
    let e = con.incr::<_, _, i64>("s", 1).unwrap_err();
    assert!(
        e.to_string()
            .contains("value is not an integer or out of range"),
        "{e}"
    );
    let _: () = con.set("max", i64::MAX).unwrap();
    let e = con.incr::<_, _, i64>("max", 1).unwrap_err();
    assert!(
        e.to_string()
            .contains("increment or decrement would overflow"),
        "{e}"
    );
}

#[test]
fn pipelined_batch_replies_in_order() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    let mut pipe = redis::pipe();
    for i in 0..10_000 {
        pipe.set(format!("p{i}"), i).ignore();
    }
    for i in 0..10_000 {
        pipe.get(format!("p{i}"));
    }
    let got: Vec<i64> = pipe.query(&mut con).unwrap();
    assert_eq!(got, (0..10_000).collect::<Vec<_>>());
}

#[test]
fn mset_mget_rename_across_shards() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    let pairs: Vec<(String, String)> = (0..100)
        .map(|i| (format!("m{i}"), format!("v{i}")))
        .collect();
    let _: () = con.mset(&pairs).unwrap();
    let keys: Vec<&str> = pairs.iter().map(|(k, _)| k.as_str()).collect();
    let vals: Vec<String> = con.mget(&keys).unwrap();
    assert_eq!(
        vals,
        pairs.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>()
    );
    for i in 0..100 {
        let _: () = con.rename(format!("m{i}"), format!("renamed{i}")).unwrap();
    }
    for i in 0..100 {
        assert_eq!(
            con.get::<_, String>(format!("renamed{i}")).unwrap(),
            format!("v{i}")
        );
        assert!(!con.exists::<_, bool>(format!("m{i}")).unwrap());
    }
    let e = con.rename::<_, _, ()>("missing", "x").unwrap_err();
    assert!(e.to_string().contains("no such key"));
}

#[test]
fn keys_and_scan_see_every_key() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    for i in 0..5000 {
        let _: () = con.set(format!("user:{i}"), i).unwrap();
    }
    let _: () = con.set("other", 1).unwrap();
    let keys: Vec<String> = con.keys("user:*").unwrap();
    assert_eq!(keys.len(), 5000);
    let mut scanned: Vec<String> = con
        .scan_match("user:*")
        .unwrap()
        .collect::<RedisResult<_>>()
        .unwrap();
    scanned.sort();
    scanned.dedup();
    assert_eq!(scanned.len(), 5000);
}

#[test]
fn requirepass_gates_commands() {
    let srv = TestServer::start(&["--requirepass", "s3cret"]);
    let mut raw = srv.raw();
    assert_eq!(
        raw.cmd(&[b"GET", b"k"]),
        b"-NOAUTH Authentication required.\r\n"
    );
    assert!(raw.cmd(&[b"AUTH", b"wrong"]).starts_with(b"-WRONGPASS"));
    assert_eq!(raw.cmd(&[b"AUTH", b"s3cret"]), b"+OK\r\n");
    assert_eq!(raw.cmd(&[b"SET", b"k", b"v"]), b"+OK\r\n");

    let mut con = redis::Client::open(format!("redis://:s3cret@{}/", srv.addr))
        .unwrap()
        .get_connection()
        .unwrap();
    assert_eq!(con.get::<_, String>("k").unwrap(), "v");
}

#[test]
fn info_memory_reports_process_rss() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    let _: () = con.set("k", "value").unwrap();

    let info: String = redis::cmd("INFO").arg("memory").query(&mut con).unwrap();
    let value = |name: &str| {
        info.lines()
            .find_map(|l| l.strip_prefix(&format!("{name}:")))
            .unwrap_or_else(|| panic!("INFO memory has no {name}\n{info}"))
            .trim()
    };
    let rss: u64 = value("used_memory_rss").parse().unwrap();
    assert!(rss > 0, "used_memory_rss {rss}");

    let human = value("used_memory_rss_human");
    assert!(
        human.ends_with(['B', 'K', 'M', 'G', 'T']),
        "used_memory_rss_human {human}"
    );

    let ratio = value("mem_fragmentation_ratio");
    let (whole, frac) = ratio
        .split_once('.')
        .unwrap_or_else(|| panic!("mem_fragmentation_ratio {ratio}"));
    assert!(
        !whole.is_empty() && frac.len() == 2 && frac.chars().all(|c| c.is_ascii_digit()),
        "mem_fragmentation_ratio {ratio}"
    );
    let used: u64 = value("used_memory").parse().unwrap();
    let hundredths = if used == 0 {
        0
    } else {
        (u128::from(rss) * 100 + u128::from(used) / 2) / u128::from(used)
    };
    let expect = format!("{}.{:02}", hundredths / 100, hundredths % 100);
    assert_eq!(ratio, expect, "rss {rss} used {used}");
}

#[test]
fn maxmemory_with_eviction_stays_under_limit() {
    let srv = TestServer::start(&["--maxmemory", "2mb", "--maxmemory-policy", "allkeys-lru"]);
    let mut con = srv.client();
    let value = vec![b'x'; 1000];
    for i in 0..20_000 {
        let _: () = con.set(format!("key{i}"), value.as_slice()).unwrap();
    }
    std::thread::sleep(Duration::from_millis(300));
    let used = info_field(&mut con, "used_memory");
    assert!(used <= 2 * 1024 * 1024, "used_memory {used}");
    assert!(info_field(&mut con, "evicted_keys") > 10_000);
    let n: usize = redis::cmd("DBSIZE").query(&mut con).unwrap();
    assert!(n > 1000, "kept {n} keys");
}

#[test]
fn maxmemory_noeviction_rejects_writes_but_allows_reads() {
    let srv = TestServer::start(&["--maxmemory", "1mb"]);
    let mut con = srv.client();
    let value = vec![b'x'; 1000];
    let mut rejected = None;
    for i in 0..5000 {
        if let Err(e) = con.set::<_, _, ()>(format!("key{i}"), value.as_slice()) {
            rejected = Some(e.to_string());
            break;
        }
    }
    let msg = rejected.expect("writes must be rejected over maxmemory");
    assert!(
        msg.contains("OOM") && msg.contains("command not allowed when used memory"),
        "{msg}"
    );
    assert_eq!(con.get::<_, Vec<u8>>("key0").unwrap(), value);
    let _: () = con.del("key0").unwrap();
}

#[test]
fn config_set_and_get() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    let _: () = redis::cmd("CONFIG")
        .arg("SET")
        .arg("maxmemory")
        .arg("10mb")
        .arg("maxmemory-policy")
        .arg("allkeys-lfu")
        .query(&mut con)
        .unwrap();
    let v: Vec<String> = redis::cmd("CONFIG")
        .arg("GET")
        .arg("maxmemory*")
        .query(&mut con)
        .unwrap();
    assert_eq!(
        v[..4],
        ["maxmemory", "10485760", "maxmemory-policy", "allkeys-lfu"]
    );
    let e: RedisResult<()> = redis::cmd("CONFIG")
        .arg("SET")
        .arg("maxmemory-policy")
        .arg("bogus")
        .query(&mut con);
    assert!(e.is_err());
}

#[test]
fn protocol_error_replies_and_closes() {
    let srv = TestServer::start(&[]);
    let mut raw = srv.raw();
    raw.send(b"*1\r\n:oops\r\n");
    let r = raw.read_reply().unwrap();
    assert!(
        r.starts_with(b"-ERR Protocol error: expected '$', got ':'"),
        "{}",
        String::from_utf8_lossy(&r)
    );
    assert!(raw.is_closed());
    // The server keeps serving others.
    assert_eq!(srv.raw().cmd(&[b"PING"]), b"+PONG\r\n");
}

#[test]
fn newline_flood_is_rejected_fast_without_spinning() {
    let srv = TestServer::start(&[]);
    let mut raw = srv.raw();
    let started = Instant::now();
    // 64 KB + 1 of inline data without a newline exceeds the inline limit.
    let chunk = vec![b'A'; 16 * 1024];
    for _ in 0..5 {
        raw.send(&chunk);
    }
    let r = raw.read_reply().unwrap();
    assert_eq!(r, b"-ERR Protocol error: too big inline request\r\n");
    assert!(raw.is_closed());
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(srv.raw().cmd(&[b"PING"]), b"+PONG\r\n");
}

#[test]
fn query_buffer_limit_closes_hoarding_clients() {
    let srv = TestServer::start(&["--client-query-buffer-limit", "1mb"]);
    let mut raw = srv.raw();
    // Announce a 4 MB bulk and send part of it: over the 1 MB limit the client is dropped.
    raw.send(b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$4194304\r\n");
    let chunk = vec![b'x'; 256 * 1024];
    let mut closed = false;
    for _ in 0..16 {
        if !raw.try_send(&chunk) {
            closed = true;
            break;
        }
    }
    closed = closed || raw.is_closed();
    assert!(
        closed,
        "client over the query buffer limit must be disconnected"
    );
    assert_eq!(srv.raw().cmd(&[b"PING"]), b"+PONG\r\n");
}

#[test]
fn inline_commands_work() {
    let srv = TestServer::start(&[]);
    let mut raw = srv.raw();
    raw.send(b"SET \"a key\" 'it''s'\r\n");
    assert_eq!(
        raw.read_reply().unwrap(),
        b"-ERR Protocol error: unbalanced quotes in request\r\n"
    );
    let mut raw = srv.raw();
    raw.send(b"SET k \"line\\nbreak\"\r\nGET k\r\nPING\r\n");
    assert_eq!(raw.read_reply().unwrap(), b"+OK\r\n");
    assert_eq!(raw.read_reply().unwrap(), b"$10\r\nline\nbreak\r\n");
    assert_eq!(raw.read_reply().unwrap(), b"+PONG\r\n");
}

#[test]
fn unknown_command_and_arity_messages_match_redis() {
    let srv = TestServer::start(&[]);
    let mut raw = srv.raw();
    assert_eq!(
        raw.cmd(&[b"FOO", b"a", b"b"]),
        b"-ERR unknown command 'FOO', with args beginning with: 'a' 'b' \r\n"
    );
    assert_eq!(
        raw.cmd(&[b"GET"]),
        b"-ERR wrong number of arguments for 'get' command\r\n"
    );
    let items = array_items(&raw.cmd(&[b"HELLO"]));
    assert_eq!(items.len(), 14);
    assert_eq!(
        raw.cmd(&[b"HELLO", b"4"]),
        b"-NOPROTO unsupported protocol version\r\n"
    );
}

#[test]
fn resp3_after_hello_3() {
    let srv = TestServer::start(&[]);
    let mut raw = srv.raw();
    let hello = raw.cmd(&[b"HELLO", b"3"]);
    assert!(
        hello.starts_with(b"%7\r\n"),
        "{}",
        String::from_utf8_lossy(&hello)
    );
    assert!(hello.windows(13).any(|w| w == b"$5\r\nproto\r\n:3"));
    // Null is `_` in RESP3; maps and verbatim strings replace arrays and bulk text.
    assert_eq!(raw.cmd(&[b"GET", b"missing"]), b"_\r\n");
    assert!(
        raw.cmd(&[b"CONFIG", b"GET", b"maxmemory"])
            .starts_with(b"%1\r\n")
    );
    assert!(raw.cmd(&[b"INFO", b"server"]).starts_with(b"="));
    // HELLO 2 and RESET go back to RESP2.
    raw.cmd(&[b"HELLO", b"2"]);
    assert_eq!(raw.cmd(&[b"GET", b"missing"]), b"$-1\r\n");

    // A client library negotiating RESP3 (redis-py 6+ does this by default).
    let url = format!("redis://{}/?protocol=resp3", srv.addr);
    let mut con = redis::Client::open(url).unwrap().get_connection().unwrap();
    let _: () = con.set_ex("k", "v", 60).unwrap();
    assert_eq!(
        con.get::<_, Option<String>>("k").unwrap().as_deref(),
        Some("v")
    );
    assert_eq!(con.get::<_, Option<String>>("nope").unwrap(), None);
    assert_eq!(con.ttl::<_, i64>("k").unwrap(), 60);
}

#[test]
fn many_connections_are_served() {
    let srv = TestServer::start(&[]);
    let mut conns: Vec<Raw> = (0..500).map(|_| srv.raw()).collect();
    for (i, c) in conns.iter_mut().enumerate() {
        let k = format!("c{i}");
        assert_eq!(c.cmd(&[b"SET", k.as_bytes(), b"v"]), b"+OK\r\n");
    }
    let mut con = srv.client();
    assert_eq!(redis::cmd("DBSIZE").query::<usize>(&mut con).unwrap(), 500);
    assert_eq!(info_field(&mut con, "connected_clients"), 501);
    let _: Value = redis::cmd("PING").query(&mut con).unwrap();
}

#[test]
fn crabpack_compresses_idle_values_transparently() {
    use common::{session_json, wait_for_packed};
    let srv = TestServer::start(&["--compression-min-idle", "0"]);
    let mut con = srv.client();
    const N: u64 = 3000;
    let mut pipe = redis::pipe();
    for i in 0..N {
        pipe.set(format!("session:{i}"), session_json(i)).ignore();
    }
    let _: () = pipe.query(&mut con).unwrap();
    let used_before = info_field(&mut con, "used_memory");
    let _: () = redis::cmd("CONFIG")
        .arg("SET")
        .arg("compression")
        .arg("yes")
        .query(&mut con)
        .unwrap();

    let mut raw = srv.raw();
    let packed = wait_for_packed(&mut raw, N, Duration::from_secs(30));
    assert!(packed == N, "only {packed} of {N} values were compressed");
    assert!(info_field(&mut con, "compression_dicts") >= 1);
    let used_after = info_field(&mut con, "used_memory");
    assert!(
        used_after * 2 < used_before,
        "used_memory {used_before} -> {used_after}"
    );

    // Every value reads back byte for byte, one by one and in bulk.
    for i in 0..N {
        let v: Vec<u8> = con.get(format!("session:{i}")).unwrap();
        assert_eq!(v, session_json(i), "session:{i}");
    }
    let keys: Vec<String> = (0..100).map(|i| format!("session:{i}")).collect();
    let vals: Vec<Vec<u8>> = con.mget(&keys).unwrap();
    assert_eq!(vals, (0..100).map(session_json).collect::<Vec<_>>());

    // Commands that read or rewrite packed values.
    let v = session_json(1);
    assert_eq!(con.strlen::<_, usize>("session:1").unwrap(), v.len());
    let part: Vec<u8> = con.getrange("session:1", 2, 20).unwrap();
    assert_eq!(part, v[2..=20]);
    assert_eq!(
        con.append::<_, _, usize>("session:1", "!").unwrap(),
        v.len() + 1
    );
    let mut appended = v.clone();
    appended.push(b'!');
    assert_eq!(con.get::<_, Vec<u8>>("session:1").unwrap(), appended);
    let _: () = con.rename("session:2", "renamed:2").unwrap();
    assert_eq!(con.get::<_, Vec<u8>>("renamed:2").unwrap(), session_json(2));
    let _: bool = con.expire("session:3", 1000).unwrap();
    assert_eq!(con.get::<_, Vec<u8>>("session:3").unwrap(), session_json(3));
    let old: Vec<u8> = redis::cmd("GETSET")
        .arg("session:4")
        .arg("x")
        .query(&mut con)
        .unwrap();
    assert_eq!(old, session_json(4));
    let old: Vec<u8> = redis::cmd("GETDEL")
        .arg("session:5")
        .query(&mut con)
        .unwrap();
    assert_eq!(old, session_json(5));
    let old: Vec<u8> = redis::cmd("SET")
        .arg("session:6")
        .arg("y")
        .arg("GET")
        .query(&mut con)
        .unwrap();
    assert_eq!(old, session_json(6));
    let e = con.incr::<_, _, i64>("session:7", 1).unwrap_err();
    assert!(e.to_string().contains("not an integer"), "{e}");

    // Turning compression off keeps packed values readable.
    let _: () = redis::cmd("CONFIG")
        .arg("SET")
        .arg("compression")
        .arg("no")
        .query(&mut con)
        .unwrap();
    assert_eq!(con.get::<_, Vec<u8>>("session:9").unwrap(), session_json(9));
}

#[test]
fn absolute_expiry_keeps_exact_deadlines_through_string_operations() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    let deadline = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 120_000;
    let _: () = redis::cmd("SET")
        .arg("k")
        .arg("value")
        .arg("PXAT")
        .arg(deadline)
        .query(&mut con)
        .unwrap();
    for operation in ["initial", "append", "rename", "keepttl"] {
        match operation {
            "append" => {
                let _: usize = con.append("k", "!").unwrap();
            }
            "rename" => {
                let _: () = con.rename("k", "moved").unwrap();
                let _: () = con.rename("moved", "k").unwrap();
            }
            "keepttl" => {
                let _: () = redis::cmd("SET")
                    .arg("k")
                    .arg("new")
                    .arg("KEEPTTL")
                    .query(&mut con)
                    .unwrap();
            }
            _ => {}
        }
        let actual: u64 = redis::cmd("PEXPIRETIME").arg("k").query(&mut con).unwrap();
        assert_eq!(actual, deadline, "{operation}");
        let seconds: u64 = redis::cmd("EXPIRETIME").arg("k").query(&mut con).unwrap();
        assert_eq!(seconds, deadline / 1000, "{operation}");
    }
    let _: () = con.set("k", "plain").unwrap();
    assert_eq!(con.pttl::<_, i64>("k").unwrap(), -1);
}

#[test]
fn packed_binary_values_keep_expiry_and_survive_flush_and_reload() {
    use common::{session_json, wait_for_packed};
    let srv = TestServer::start(&["--compression", "--compression-min-idle", "0"]);
    let mut con = srv.client();
    const N: u64 = 1500;
    let deadline = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 120_000;
    let value = |i| {
        let mut bytes = session_json(i);
        bytes.extend_from_slice(b"\0\xff\xfe\r\n$-1\r\n");
        bytes
    };
    for round in 0..2 {
        let mut pipe = redis::pipe();
        for i in 0..N {
            pipe.cmd("SET")
                .arg(format!("binary:{i}"))
                .arg(value(i + round * N))
                .arg("PXAT")
                .arg(deadline)
                .ignore();
        }
        let _: () = pipe.query(&mut con).unwrap();
        assert_eq!(
            wait_for_packed(&mut srv.raw(), N, Duration::from_secs(30)),
            N
        );
        for i in 0..N {
            let key = format!("binary:{i}");
            assert_eq!(con.get::<_, Vec<u8>>(&key).unwrap(), value(i + round * N));
            assert_eq!(
                redis::cmd("PEXPIRETIME")
                    .arg(&key)
                    .query::<u64>(&mut con)
                    .unwrap(),
                deadline
            );
        }
        let _: () = redis::cmd("FLUSHALL").query(&mut con).unwrap();
        assert_eq!(info_field(&mut con, "compressed_keys"), 0);
        assert_eq!(info_field(&mut con, "compressed_original_bytes"), 0);
        assert_eq!(info_field(&mut con, "compressed_stored_bytes"), 0);
        assert_eq!(redis::cmd("DBSIZE").query::<u64>(&mut con).unwrap(), 0);
    }
}

#[test]
fn crabpack_adaptive_lz4_config_and_info_metrics() {
    use common::{session_json, wait_for_packed};
    let srv = TestServer::start(&["--compression", "--compression-min-idle", "0"]);
    let mut con = srv.client();

    let cfg: Vec<String> = redis::cmd("CONFIG")
        .arg("GET")
        .arg("compression-algorithm")
        .query(&mut con)
        .unwrap();
    assert_eq!(cfg, vec!["compression-algorithm", "auto"]);

    let _: () = redis::cmd("CONFIG")
        .arg("SET")
        .arg("compression-algorithm")
        .arg("lz4")
        .arg("compression-latency-target-us")
        .arg("350")
        .query(&mut con)
        .unwrap();

    const N: u64 = 100;
    let mut pipe = redis::pipe();
    for i in 0..N {
        let mut big = session_json(i);
        big.extend_from_slice(&session_json(i + 1000));
        pipe.set(format!("lz4:{i}"), big).ignore();
    }
    let _: () = pipe.query(&mut con).unwrap();
    assert_eq!(
        wait_for_packed(&mut srv.raw(), N, Duration::from_secs(10)),
        N
    );
    assert_eq!(info_field(&mut con, "compressed_lz4_keys"), N);
    assert_eq!(info_field(&mut con, "compressed_zstd_keys"), 0);
    assert_eq!(info_field(&mut con, "compression_latency_target_us"), 350);

    for i in 0..N {
        let mut expected = session_json(i);
        expected.extend_from_slice(&session_json(i + 1000));
        assert_eq!(con.get::<_, Vec<u8>>(format!("lz4:{i}")).unwrap(), expected);
    }
    assert!(info_field(&mut con, "compression_decompress_calls") >= N);
}

#[test]
fn hash_commands_and_field_ttl_work_across_resp2_and_resp3() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();

    let added: i64 = redis::cmd("HSET")
        .arg("user:1")
        .arg("name")
        .arg("alice")
        .arg("score")
        .arg("10")
        .query(&mut con)
        .unwrap();
    assert_eq!(added, 2);

    let ok: String = redis::cmd("HMSET")
        .arg("user:1")
        .arg("role")
        .arg("admin")
        .arg("name")
        .arg("alice2")
        .query(&mut con)
        .unwrap();
    assert_eq!(ok, "OK");

    assert_eq!(
        con.hget::<_, _, String>("user:1", "name").unwrap(),
        "alice2"
    );
    assert_eq!(
        con.hmget::<_, _, Vec<Option<String>>>("user:1", &["name", "missing", "role"])
            .unwrap(),
        vec![Some("alice2".into()), None, Some("admin".into())]
    );
    assert!(con.hexists::<_, _, bool>("user:1", "role").unwrap());
    assert!(!con.hexists::<_, _, bool>("user:1", "missing").unwrap());
    assert_eq!(con.hlen::<_, i64>("user:1").unwrap(), 3);

    let keys: Vec<String> = con.hkeys("user:1").unwrap();
    assert_eq!(keys, vec!["name", "score", "role"]);
    let vals: Vec<String> = con.hvals("user:1").unwrap();
    assert_eq!(vals, vec!["alice2", "10", "admin"]);

    assert_eq!(con.hincr::<_, _, _, i64>("user:1", "score", -3).unwrap(), 7);
    assert_eq!(con.hincr::<_, _, _, i64>("user:1", "visits", 5).unwrap(), 5);
    assert!(
        con.hincr::<_, _, _, i64>("user:1", "name", 1)
            .unwrap_err()
            .to_string()
            .contains("not an integer")
    );

    let (cursor, scan_pairs): (u64, Vec<String>) = redis::cmd("HSCAN")
        .arg("user:1")
        .arg(0)
        .arg("MATCH")
        .arg("n*")
        .arg("COUNT")
        .arg(100)
        .query(&mut con)
        .unwrap();
    assert_eq!(cursor, 0);
    assert_eq!(scan_pairs, vec!["name", "alice2"]);

    // RESP3 HGETALL returns a map (`%n`), RESP2 returns a flat array (`*2n`).
    let mut raw2 = srv.raw();
    assert_eq!(
        raw2.cmd(&[b"HGETALL", b"user:1"]),
        b"*8\r\n$4\r\nname\r\n$6\r\nalice2\r\n$5\r\nscore\r\n$1\r\n7\r\n$4\r\nrole\r\n$5\r\nadmin\r\n$6\r\nvisits\r\n$1\r\n5\r\n"
    );
    let mut raw3 = srv.raw();
    assert!(raw3.cmd(&[b"HELLO", b"3"]).starts_with(b"%"));
    assert_eq!(
        raw3.cmd(&[b"HGETALL", b"user:1"]),
        b"%4\r\n$4\r\nname\r\n$6\r\nalice2\r\n$5\r\nscore\r\n$1\r\n7\r\n$4\r\nrole\r\n$5\r\nadmin\r\n$6\r\nvisits\r\n$1\r\n5\r\n"
    );

    // HEXPIRE / HPTTL with NX/XX/GT/LT and lazy expiry removing an empty hash.
    assert_eq!(
        redis::cmd("HEXPIRE")
            .arg("user:1")
            .arg(100)
            .arg("LT")
            .arg("FIELDS")
            .arg(2)
            .arg("name")
            .arg("missing")
            .query::<Vec<i64>>(&mut con)
            .unwrap(),
        vec![1, -2]
    );
    assert_eq!(
        redis::cmd("HEXPIRE")
            .arg("user:1")
            .arg(200)
            .arg("NX")
            .arg("FIELDS")
            .arg(1)
            .arg("name")
            .query::<Vec<i64>>(&mut con)
            .unwrap(),
        vec![0]
    );
    assert_eq!(
        redis::cmd("HEXPIRE")
            .arg("user:1")
            .arg(200)
            .arg("GT")
            .arg("FIELDS")
            .arg(1)
            .arg("name")
            .query::<Vec<i64>>(&mut con)
            .unwrap(),
        vec![1]
    );
    let ttls: Vec<i64> = redis::cmd("HPTTL")
        .arg("user:1")
        .arg("FIELDS")
        .arg(3)
        .arg("name")
        .arg("role")
        .arg("missing")
        .query(&mut con)
        .unwrap();
    assert!(ttls[0] > 100_000);
    assert_eq!(ttls[1], -1);
    assert_eq!(ttls[2], -2);

    assert_eq!(
        con.hdel::<_, _, i64>("user:1", &["name", "score", "role", "visits"])
            .unwrap(),
        4
    );
    assert_eq!(
        redis::cmd("TYPE")
            .arg("user:1")
            .query::<String>(&mut con)
            .unwrap(),
        "none"
    );

    let _: i64 = con.hset("temp:h", "ephemeral", "v").unwrap();
    assert_eq!(
        redis::cmd("HEXPIRE")
            .arg("temp:h")
            .arg(1)
            .arg("FIELDS")
            .arg(1)
            .arg("ephemeral")
            .query::<Vec<i64>>(&mut con)
            .unwrap(),
        vec![1]
    );
    std::thread::sleep(Duration::from_millis(1150));
    assert_eq!(
        con.hget::<_, _, Option<String>>("temp:h", "ephemeral")
            .unwrap(),
        None
    );
    assert_eq!(
        redis::cmd("TYPE")
            .arg("temp:h")
            .query::<String>(&mut con)
            .unwrap(),
        "none"
    );
}

#[test]
fn zset_commands_order_bounds_and_flags() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();

    // Ties break lexicographically; -inf / +inf are accepted; NaN is rejected.
    let added: i64 = redis::cmd("ZADD")
        .arg("lb")
        .arg(1)
        .arg("charlie")
        .arg(1)
        .arg("alpha")
        .arg(1)
        .arg("bravo")
        .arg("-inf")
        .arg("floor")
        .arg("+inf")
        .arg("ceil")
        .query(&mut con)
        .unwrap();
    assert_eq!(added, 5);

    let err = redis::cmd("ZADD")
        .arg("lb")
        .arg("NaN")
        .arg("bad")
        .query::<i64>(&mut con)
        .unwrap_err();
    assert!(err.to_string().contains("not a valid float"), "{err}");

    let ordered: Vec<String> = con.zrange("lb", 0, -1).unwrap();
    assert_eq!(ordered, vec!["floor", "alpha", "bravo", "charlie", "ceil"]);
    let rev: Vec<String> = con.zrevrange("lb", 0, 2).unwrap();
    assert_eq!(rev, vec!["ceil", "charlie", "bravo"]);
    assert_eq!(
        con.zrank::<_, _, Option<usize>>("lb", "alpha").unwrap(),
        Some(1)
    );
    assert_eq!(
        con.zrevrank::<_, _, Option<usize>>("lb", "alpha").unwrap(),
        Some(3)
    );
    assert_eq!(con.zcard::<_, usize>("lb").unwrap(), 5);

    // RESP2 bulk string vs RESP3 double for ZSCORE and ZRANGE WITHSCORES.
    let mut raw2 = srv.raw();
    assert_eq!(raw2.cmd(&[b"ZSCORE", b"lb", b"floor"]), b"$4\r\n-inf\r\n");
    let mut raw3 = srv.raw();
    assert!(raw3.cmd(&[b"HELLO", b"3"]).starts_with(b"%"));
    assert_eq!(raw3.cmd(&[b"ZSCORE", b"lb", b"ceil"]), b",inf\r\n");

    // NX / XX / GT / LT / CH semantics.
    assert_eq!(
        redis::cmd("ZADD")
            .arg("lb")
            .arg("NX")
            .arg("CH")
            .arg(9)
            .arg("alpha")
            .arg(2.5)
            .arg("delta")
            .query::<i64>(&mut con)
            .unwrap(),
        1
    );
    assert_eq!(
        redis::cmd("ZADD")
            .arg("lb")
            .arg("XX")
            .arg("CH")
            .arg(3.5)
            .arg("delta")
            .arg(99)
            .arg("missing")
            .query::<i64>(&mut con)
            .unwrap(),
        1
    );
    assert_eq!(
        redis::cmd("ZADD")
            .arg("lb")
            .arg("GT")
            .arg("CH")
            .arg(0)
            .arg("bravo")
            .arg(5)
            .arg("echo")
            .query::<i64>(&mut con)
            .unwrap(),
        1
    );
    assert_eq!(
        redis::cmd("ZADD")
            .arg("lb")
            .arg("LT")
            .arg("CH")
            .arg(10)
            .arg("echo")
            .arg(2)
            .arg("echo")
            .query::<i64>(&mut con)
            .unwrap(),
        1
    );

    let by_score: Vec<(String, String)> = redis::cmd("ZRANGEBYSCORE")
        .arg("lb")
        .arg("(1")
        .arg("4")
        .arg("WITHSCORES")
        .arg("LIMIT")
        .arg(0)
        .arg(10)
        .query(&mut con)
        .unwrap();
    assert_eq!(
        by_score,
        vec![("echo".into(), "2".into()), ("delta".into(), "3.5".into())]
    );

    let new_score: String = redis::cmd("ZINCRBY")
        .arg("lb")
        .arg("1.5")
        .arg("echo")
        .query(&mut con)
        .unwrap();
    assert_eq!(new_score, "3.5");

    let nan_err = redis::cmd("ZINCRBY")
        .arg("lb")
        .arg("-inf")
        .arg("ceil")
        .query::<String>(&mut con)
        .unwrap_err();
    assert!(nan_err.to_string().contains("NaN"), "{nan_err}");

    assert_eq!(
        redis::cmd("ZREMRANGEBYSCORE")
            .arg("lb")
            .arg(1)
            .arg(4)
            .query::<i64>(&mut con)
            .unwrap(),
        5
    );
    assert_eq!(con.zrem::<_, _, i64>("lb", &["floor", "ceil"]).unwrap(), 2);
    assert_eq!(
        redis::cmd("TYPE")
            .arg("lb")
            .query::<String>(&mut con)
            .unwrap(),
        "none"
    );
}

#[test]
fn multi_exec_discard_reset_and_disconnect() {
    let srv = TestServer::start(&[]);
    let mut raw = srv.raw();

    assert_eq!(raw.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(raw.cmd(&[b"SET", b"k", b"1"]), b"+QUEUED\r\n");
    assert_eq!(raw.cmd(&[b"HSET", b"h", b"f", b"2"]), b"+QUEUED\r\n");
    assert_eq!(raw.cmd(&[b"ZADD", b"z", b"3", b"m"]), b"+QUEUED\r\n");
    // Runtime WRONGTYPE inside EXEC returns error element without aborting EXEC.
    assert_eq!(raw.cmd(&[b"GET", b"h"]), b"+QUEUED\r\n");
    assert_eq!(
        raw.cmd(&[b"EXEC"]),
        b"*4\r\n+OK\r\n:1\r\n:1\r\n-WRONGTYPE Operation against a key holding the wrong kind of value\r\n"
    );

    // Queue-time arity error triggers EXECABORT.
    assert_eq!(raw.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(raw.cmd(&[b"SET", b"k", b"never"]), b"+QUEUED\r\n");
    assert!(raw.cmd(&[b"SET", b"only_key"]).starts_with(b"-ERR "));
    assert_eq!(
        raw.cmd(&[b"EXEC"]),
        b"-EXECABORT Transaction discarded because of previous errors.\r\n"
    );
    assert_eq!(raw.cmd(&[b"GET", b"k"]), b"$1\r\n1\r\n");

    // DISCARD clears the transaction.
    assert_eq!(raw.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(raw.cmd(&[b"SET", b"k", b"discarded"]), b"+QUEUED\r\n");
    assert_eq!(raw.cmd(&[b"DISCARD"]), b"+OK\r\n");
    assert_eq!(raw.cmd(&[b"GET", b"k"]), b"$1\r\n1\r\n");

    // RESET clears an open transaction.
    assert_eq!(raw.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(raw.cmd(&[b"SET", b"k", b"reset_val"]), b"+QUEUED\r\n");
    assert_eq!(raw.cmd(&[b"RESET"]), b"+RESET\r\n");
    assert_eq!(raw.cmd(&[b"EXEC"]), b"-ERR EXEC without MULTI\r\n");
    assert_eq!(raw.cmd(&[b"GET", b"k"]), b"$1\r\n1\r\n");

    // Disconnecting drops any open transaction without running it.
    let mut temp = srv.raw();
    assert_eq!(temp.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(temp.cmd(&[b"SET", b"k", b"dropped"]), b"+QUEUED\r\n");
    drop(temp);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(raw.cmd(&[b"GET", b"k"]), b"$1\r\n1\r\n");
}

#[test]
fn multi_type_keyspace_flushall_and_maxmemory_eviction() {
    use common::{session_json, wait_for_packed};

    let srv = TestServer::start(&[
        "--compression",
        "--compression-min-idle",
        "0",
        "--maxmemory",
        "2mb",
        "--maxmemory-policy",
        "allkeys-lru",
    ]);
    let mut con = srv.client();

    let mut pipe = redis::pipe();
    for i in 0..1200 {
        pipe.set(format!("s:{i}"), session_json(i)).ignore();
    }
    let _: () = pipe.query(&mut con).unwrap();
    assert!(wait_for_packed(&mut srv.raw(), 200, Duration::from_secs(25)) >= 200);

    let _: i64 = con.hset("h:1", "f", "v").unwrap();
    let _: i64 = con.zadd("z:1", "m", 1.5).unwrap();
    assert_eq!(
        redis::cmd("TYPE")
            .arg("s:0")
            .query::<String>(&mut con)
            .unwrap(),
        "string"
    );
    assert_eq!(
        redis::cmd("TYPE")
            .arg("h:1")
            .query::<String>(&mut con)
            .unwrap(),
        "hash"
    );
    assert_eq!(
        redis::cmd("TYPE")
            .arg("z:1")
            .query::<String>(&mut con)
            .unwrap(),
        "zset"
    );
    assert!(
        redis::cmd("MEMORY")
            .arg("USAGE")
            .arg("h:1")
            .query::<i64>(&mut con)
            .unwrap()
            > 0
    );
    assert!(
        redis::cmd("MEMORY")
            .arg("USAGE")
            .arg("z:1")
            .query::<i64>(&mut con)
            .unwrap()
            > 0
    );

    let scan_type = |con: &mut redis::Connection, ty: &str| -> Vec<String> {
        let mut cursor = 0u64;
        let mut found = Vec::new();
        loop {
            let (next, batch): (u64, Vec<String>) = redis::cmd("SCAN")
                .arg(cursor)
                .arg("TYPE")
                .arg(ty)
                .arg("COUNT")
                .arg(500)
                .query(con)
                .unwrap();
            found.extend(batch);
            if next == 0 {
                return found;
            }
            cursor = next;
        }
    };
    assert_eq!(scan_type(&mut con, "hash"), vec!["h:1"]);
    assert_eq!(scan_type(&mut con, "zset"), vec!["z:1"]);

    // Verify FLUSHALL zeroes out used_memory completely across all types and CrabPack metadata.
    let _: () = redis::cmd("FLUSHALL").query(&mut con).unwrap();
    assert_eq!(redis::cmd("DBSIZE").query::<u64>(&mut con).unwrap(), 0);
    assert_eq!(info_field(&mut con, "used_memory"), 0);

    // Fill past 2 MiB with hashes and zsets and verify eviction keeps used_memory bounded.
    for i in 0..800 {
        let payload = "x".repeat(4096);
        if i % 2 == 0 {
            let _: i64 = con.hset(format!("evh:{i}"), "field", payload).unwrap();
        } else {
            let _: i64 = con.zadd(format!("evz:{i}"), payload, i as f64).unwrap();
        }
    }
    std::thread::sleep(Duration::from_millis(150));
    let used = info_field(&mut con, "used_memory");
    let evicted = info_field(&mut con, "evicted_keys");
    assert!(
        evicted > 0,
        "expected maxmemory eviction across hash/zset, used={used}"
    );
    assert!(
        used <= 3 * 1024 * 1024,
        "used_memory stayed too high: {used}"
    );
}

#[test]
fn tcp_backlog_config_and_simultaneous_connection_burst() {
    let default_cfg = Config::parse_from(["crabcache"]);
    assert_eq!(default_cfg.tcp_backlog, 4096);

    let custom_cfg = Config::parse_from(["crabcache", "--tcp-backlog", "1024"]);
    assert_eq!(custom_cfg.tcp_backlog, 1024);

    assert!(
        Config::try_parse_from(["crabcache", "--tcp-backlog", "127"]).is_err(),
        "tcp-backlog below 128 must be rejected"
    );

    let srv = TestServer::start(&["--bind", "localhost", "--tcp-backlog", "2048"]);
    let mut con = srv.client();
    let cfg: Vec<String> = redis::cmd("CONFIG")
        .arg("GET")
        .arg("tcp-backlog")
        .query(&mut con)
        .unwrap();
    assert_eq!(cfg, ["tcp-backlog", "2048"]);
    drop(con);

    // The kernel caps listen(2) at somaxconn: 128 on macOS (where a full accept
    // queue answers with RST instead of dropping the SYN), 4096 on Ubuntu runners.
    // A burst above the effective backlog tests the OS, not CrabCache, and fails
    // intermittently whenever the acceptor is slow because the machine is busy.
    let burst = 200.min(effective_somaxconn().min(2048));
    if burst < 200 {
        eprintln!("tcp burst capped at {burst} connections by the kernel's somaxconn");
    }
    let addr = srv.addr;
    let barrier = Arc::new(Barrier::new(burst));
    let handles: Vec<_> = (0..burst)
        .map(|i| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                let mut stream = TcpStream::connect(addr).expect("connect during burst");
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream.write_all(b"*1\r\n$4\r\nPING\r\n").unwrap();
                let mut buf = [0u8; 7];
                stream.read_exact(&mut buf).unwrap();
                assert_eq!(&buf, b"+PONG\r\n", "client {i}");
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
}

/// The listen backlog the kernel actually allows, or 128 (the POSIX-era default) if unknown.
fn effective_somaxconn() -> usize {
    let raw = if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/sys/net/core/somaxconn").ok()
    } else {
        std::process::Command::new("sysctl")
            .args(["-n", "kern.ipc.somaxconn"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
    };
    raw.and_then(|s| s.trim().parse().ok()).unwrap_or(128)
}

#[test]
fn list_and_set_commands_memory_eviction_and_prefix_engine() {
    let srv = TestServer::start(&["--maxmemory", "2mb", "--maxmemory-policy", "allkeys-lru"]);
    let mut con = srv.client();

    // LIST operations & auto-delete on empty
    let len: i64 = con.rpush("q:1", &["b", "c"]).unwrap();
    assert_eq!(len, 2);
    let len: i64 = con.lpush("q:1", "a").unwrap();
    assert_eq!(len, 3);
    assert_eq!(con.llen::<_, i64>("q:1").unwrap(), 3);
    assert_eq!(
        con.lrange::<_, Vec<String>>("q:1", 0, -1).unwrap(),
        vec!["a", "b", "c"]
    );
    assert_eq!(
        con.lindex::<_, Option<String>>("q:1", -1).unwrap(),
        Some("c".into())
    );
    let _: () = con.lset("q:1", 1, "B").unwrap();
    assert_eq!(
        con.lrange::<_, Vec<String>>("q:1", 0, -1).unwrap(),
        vec!["a", "B", "c"]
    );
    assert_eq!(con.lrem::<_, _, i64>("q:1", 1, "B").unwrap(), 1);
    let _: () = con.ltrim("q:1", 0, 0).unwrap();
    assert_eq!(
        con.lpop::<_, Option<String>>("q:1", None).unwrap(),
        Some("a".into())
    );
    assert_eq!(
        redis::cmd("TYPE")
            .arg("q:1")
            .query::<String>(&mut con)
            .unwrap(),
        "none"
    );

    // SET operations, RESP3 ~ set reply, SSCAN, SPOP, SRANDMEMBER, auto-delete on empty
    let added: i64 = con.sadd("tags:1", &["rust", "cache", "redis"]).unwrap();
    assert_eq!(added, 3);
    assert_eq!(con.scard::<_, i64>("tags:1").unwrap(), 3);
    assert!(con.sismember::<_, _, bool>("tags:1", "rust").unwrap());
    let mis: Vec<i64> = redis::cmd("SMISMEMBER")
        .arg("tags:1")
        .arg("rust")
        .arg("missing")
        .arg("redis")
        .query(&mut con)
        .unwrap();
    assert_eq!(mis, vec![1, 0, 1]);

    // RESP3 returns ~3 for SMEMBERS
    let mut raw3 = srv.raw();
    assert!(raw3.cmd(&[b"HELLO", b"3"]).starts_with(b"%"));
    assert!(raw3.cmd(&[b"SMEMBERS", b"tags:1"]).starts_with(b"~3\r\n"));

    // SRANDMEMBER negative count returns exact count with replacement
    let picks: Vec<String> = redis::cmd("SRANDMEMBER")
        .arg("tags:1")
        .arg(-5)
        .query(&mut con)
        .unwrap();
    assert_eq!(picks.len(), 5);
    for p in &picks {
        assert!(["rust", "cache", "redis"].contains(&p.as_str()));
    }

    // SSCAN incremental iteration
    let mut cursor = 0u64;
    let mut scanned = Vec::new();
    loop {
        let (next, batch): (u64, Vec<String>) = redis::cmd("SSCAN")
            .arg("tags:1")
            .arg(cursor)
            .arg("COUNT")
            .arg(1)
            .query(&mut con)
            .unwrap();
        scanned.extend(batch);
        if next == 0 {
            break;
        }
        cursor = next;
    }
    scanned.sort();
    assert_eq!(scanned, vec!["cache", "redis", "rust"]);

    // SPOP drains all and deletes key
    let popped: Vec<String> = redis::cmd("SPOP")
        .arg("tags:1")
        .arg(10)
        .query(&mut con)
        .unwrap();
    assert_eq!(popped.len(), 3);
    assert_eq!(
        redis::cmd("TYPE")
            .arg("tags:1")
            .query::<String>(&mut con)
            .unwrap(),
        "none"
    );

    // Prefix-Aware Engine (PREFIX.DEL + prefix quota) with List and Set
    let _: i64 = con.rpush("tenantA:list", &["1", "2"]).unwrap();
    let _: i64 = con.sadd("tenantA:set", &["x", "y"]).unwrap();
    let _: () = redis::cmd("PREFIX.DEL")
        .arg("tenantA:")
        .query(&mut con)
        .unwrap();
    assert_eq!(con.llen::<_, i64>("tenantA:list").unwrap(), 0);
    assert_eq!(con.scard::<_, i64>("tenantA:set").unwrap(), 0);

    // FLUSHALL brings used_memory back to 0
    let _: i64 = con.rpush("mem:list", "payload").unwrap();
    let _: i64 = con.sadd("mem:set", "payload").unwrap();
    assert!(
        redis::cmd("MEMORY")
            .arg("USAGE")
            .arg("mem:list")
            .query::<i64>(&mut con)
            .unwrap()
            > 0
    );
    assert!(
        redis::cmd("MEMORY")
            .arg("USAGE")
            .arg("mem:set")
            .query::<i64>(&mut con)
            .unwrap()
            > 0
    );
    let _: () = redis::cmd("FLUSHALL").query(&mut con).unwrap();
    assert_eq!(info_field(&mut con, "used_memory"), 0);

    // Fill past 2 MiB with lists and sets to verify maxmemory eviction works
    let big = "x".repeat(4096);
    for i in 0..800 {
        if i % 2 == 0 {
            let _: i64 = con.rpush(format!("evl:{i}"), &big).unwrap();
        } else {
            let _: i64 = con.sadd(format!("evs:{i}"), &big).unwrap();
        }
    }
    std::thread::sleep(Duration::from_millis(150));
    assert!(info_field(&mut con, "evicted_keys") > 0);
    assert!(info_field(&mut con, "used_memory") <= 3 * 1024 * 1024);
}

#[test]
fn blpop_and_brpop_async_wakeup_and_timeout() {
    let srv = TestServer::start(&[]);
    let url = srv.url();

    // 1. Timeout returns nil in RESP2 (*-1) and RESP3 (_), without blocking forever.
    let mut raw2 = srv.raw();
    let t0 = std::time::Instant::now();
    assert_eq!(raw2.cmd(&[b"BLPOP", b"empty:1", b"0.05"]), b"*-1\r\n");
    assert!(t0.elapsed() >= Duration::from_millis(40));

    let mut raw3 = srv.raw();
    assert!(raw3.cmd(&[b"HELLO", b"3"]).starts_with(b"%"));
    assert_eq!(raw3.cmd(&[b"BRPOP", b"empty:1", b"0.05"]), b"_\r\n");

    // 2. BLPOP blocks on multiple keys and wakes in real time when RPUSH arrives.
    let url_waiter = url.clone();
    let waiter = std::thread::spawn(move || {
        let mut c = redis::Client::open(url_waiter)
            .unwrap()
            .get_connection()
            .unwrap();
        let res: Option<(String, String)> = redis::cmd("BLPOP")
            .arg("jobs:high")
            .arg("jobs:low")
            .arg(5)
            .query(&mut c)
            .unwrap();
        res
    });

    // While waiter is blocked, normal commands on the same & other keys succeed immediately.
    let mut main_con = srv.client();
    std::thread::sleep(Duration::from_millis(80));
    let _: () = main_con.set("unrelated", "ok").unwrap();
    assert_eq!(main_con.get::<_, String>("unrelated").unwrap(), "ok");

    let start = std::time::Instant::now();
    let _: i64 = main_con.rpush("jobs:low", "task-42").unwrap();
    let popped = waiter.join().unwrap();
    assert_eq!(
        popped,
        Some(("jobs:low".to_string(), "task-42".to_string()))
    );
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "BLPOP wakeup took too long"
    );

    // 3. Multiple waiters blocked on the same key receive pushed items in FIFO order via BRPOP.
    let mut handles = Vec::new();
    for _ in 0..3 {
        let u = url.clone();
        handles.push(std::thread::spawn(move || {
            let mut c = redis::Client::open(u).unwrap().get_connection().unwrap();
            redis::cmd("BRPOP")
                .arg("fifo:q")
                .arg(5)
                .query::<Option<(String, String)>>(&mut c)
                .unwrap()
        }));
        std::thread::sleep(Duration::from_millis(20));
    }
    let _: i64 = main_con.lpush("fifo:q", &["one", "two", "three"]).unwrap();
    let mut got: Vec<String> = handles
        .into_iter()
        .map(|h| h.join().unwrap().unwrap().1)
        .collect();
    got.sort();
    assert_eq!(got, vec!["one", "three", "two"]);
}
