//! Phase 3A integration tests: Prefix-Aware Engine (O(1) PREFIX.DEL, multi-tenant quotas,
//! isolated eviction, .crab v3 + WAL persistence, INFO prefixes, and Prometheus /metrics).

mod common;

use clap::Parser;
use common::TestServer;
use crabcache::config::Config;
use crabcache::server::Server;
use redis::Commands;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "crabcache-p3a-{label}-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path_str(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct MetricsServer {
    tcp_addr: SocketAddr,
    metrics_addr: SocketAddr,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl MetricsServer {
    fn start(flags: &[&str]) -> Self {
        let mut argv = vec!["crabcache", "--threads", "2", "--shards", "16"];
        argv.extend_from_slice(flags);
        let config = Config::parse_from(argv);
        let (tx, rx) = mpsc::channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let server = Server::bind(config).await.expect("bind");
                let addrs = (
                    server.tcp_local_addr().unwrap().unwrap(),
                    server.metrics_local_addr().unwrap().unwrap(),
                );
                tx.send(addrs).unwrap();
                server
                    .run(async {
                        let _ = stop_rx.await;
                    })
                    .await;
            });
        });
        let (tcp_addr, metrics_addr) = rx.recv_timeout(Duration::from_secs(5)).expect("start");
        Self {
            tcp_addr,
            metrics_addr,
            shutdown: Some(stop_tx),
            thread: Some(thread),
        }
    }
}

impl Drop for MetricsServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn http_get(addr: SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).unwrap();
    String::from_utf8_lossy(&buf).into_owned()
}

fn free_port() -> String {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string()
}

fn info_used_memory(con: &mut redis::Connection) -> usize {
    let text: String = redis::cmd("INFO").arg("memory").query(con).unwrap();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("used_memory:") {
            return rest.trim().parse::<usize>().unwrap();
        }
    }
    panic!("used_memory missing in INFO memory:\n{text}");
}

#[test]
fn o1_prefix_del_latency_and_background_reclaim() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();

    // Populate 5,000 protected user:* keys first and capture baseline memory.
    for chunk in (0..5_000).collect::<Vec<_>>().chunks(500) {
        let mut pipe = redis::pipe();
        for &i in chunk {
            pipe.cmd("SET")
                .arg(format!("user:{i}"))
                .arg("uval-payload-0123456789")
                .ignore();
        }
        let _: () = pipe.query(&mut con).unwrap();
    }
    let baseline_mem = info_used_memory(&mut con);

    // Populate 50,000 session:* string keys + hash + zset.
    for chunk in (0..50_000).collect::<Vec<_>>().chunks(1000) {
        let mut pipe = redis::pipe();
        for &i in chunk {
            pipe.cmd("SET")
                .arg(format!("session:{i}"))
                .arg("session-payload-0123456789abcdef")
                .ignore();
        }
        let _: () = pipe.query(&mut con).unwrap();
    }
    let _: i64 = con.hset("session:hash:1", "f", "v").unwrap();
    let _: i64 = con.zadd("session:zset:1", "m", 4.2).unwrap();

    let dbsize_before: i64 = redis::cmd("DBSIZE").query(&mut con).unwrap();
    assert_eq!(dbsize_before, 55_002);

    // Measure PREFIX.DEL on 50,002 session:* entries.
    let started = Instant::now();
    let gen1: i64 = redis::cmd("PREFIX.DEL")
        .arg("session:")
        .query(&mut con)
        .unwrap();
    let elapsed = started.elapsed();
    println!("PREFIX.DEL session: (50,002 keys) took {elapsed:?}");
    assert_eq!(gen1, 1);
    assert!(
        elapsed < Duration::from_millis(5),
        "expected O(1) PREFIX.DEL < 5ms, got {elapsed:?}"
    );

    // Logically invisible immediately across all commands and types.
    let s0: Option<String> = con.get("session:0").unwrap();
    let s49999: Option<String> = con.get("session:49999").unwrap();
    let hf: Option<String> = con.hget("session:hash:1", "f").unwrap();
    let zs: Option<f64> = con.zscore("session:zset:1", "m").unwrap();
    let ex: i64 = con.exists("session:1234").unwrap();
    let ty: String = redis::cmd("TYPE")
        .arg("session:hash:1")
        .query(&mut con)
        .unwrap();
    assert_eq!(s0, None);
    assert_eq!(s49999, None);
    assert_eq!(hf, None);
    assert_eq!(zs, None);
    assert_eq!(ex, 0);
    assert_eq!(ty, "none");

    // Prefix stats were reset cleanly to 0, while user:* stayed 100% untouched.
    let dbsize_after: i64 = redis::cmd("DBSIZE").query(&mut con).unwrap();
    assert_eq!(dbsize_after, 5_000);
    let u0: Option<String> = con.get("user:0").unwrap();
    let u4999: Option<String> = con.get("user:4999").unwrap();
    assert_eq!(u0.as_deref(), Some("uval-payload-0123456789"));
    assert_eq!(u4999.as_deref(), Some("uval-payload-0123456789"));

    // Alias PREFIX.BUMP works and advances generation to 2, and newly written keys remain visible.
    let _: () = con.set("session:fresh", "alive").unwrap();
    let fresh: Option<String> = con.get("session:fresh").unwrap();
    assert_eq!(fresh.as_deref(), Some("alive"));
    let gen2: i64 = redis::cmd("PREFIX.BUMP")
        .arg("session:")
        .query(&mut con)
        .unwrap();
    assert_eq!(gen2, 2);
    let fresh_after_bump: Option<String> = con.get("session:fresh").unwrap();
    assert_eq!(fresh_after_bump, None);

    // Wait for cooperative background sweep (runs every 100ms across all shards) to reclaim RAM.
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut converged = false;
    while Instant::now() < deadline {
        if info_used_memory(&mut con) <= baseline_mem {
            converged = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    let final_mem = info_used_memory(&mut con);
    println!(
        "Memory baseline={baseline_mem}, after background sweep={final_mem} (converged={converged})"
    );
    assert!(
        converged,
        "expected background sweep to reclaim invalidated memory down to <= {baseline_mem}, got {final_mem}"
    );
}

#[test]
fn multi_tenant_quotas_allkeys_lru_and_noeviction() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();

    // Configure per-prefix rules.
    let _: () = redis::cmd("PREFIX.CONFIG")
        .arg("SET")
        .arg("cache:")
        .arg("maxmemory")
        .arg("32kb")
        .arg("policy")
        .arg("allkeys-lru")
        .query(&mut con)
        .unwrap();

    let _: () = redis::cmd("PREFIX.CONFIG")
        .arg("SET")
        .arg("critical:")
        .arg("maxmemory")
        .arg("16kb")
        .arg("policy")
        .arg("noeviction")
        .query(&mut con)
        .unwrap();

    // Verify PREFIX.CONFIG GET in RESP2 and RESP3.
    let cfg_vec: Vec<String> = redis::cmd("PREFIX.CONFIG")
        .arg("GET")
        .arg("critical:")
        .query(&mut con)
        .unwrap();
    let cfg_map: HashMap<String, String> = cfg_vec
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[k, v]| (k.clone(), v.clone()))
        .collect();
    assert_eq!(cfg_map.get("maxmemory").map(String::as_str), Some("16384"));
    assert_eq!(
        cfg_map.get("policy").map(String::as_str),
        Some("noeviction")
    );
    assert_eq!(cfg_map.get("generation").map(String::as_str), Some("0"));

    // Verify RESP3 map wire prefix (`%3\r\n`) on PREFIX.CONFIG GET.
    let mut raw = srv.raw();
    assert_eq!(
        raw.cmd(&[b"HELLO".as_slice(), b"3"]).first().copied(),
        Some(b'%')
    );
    let resp3_cfg = raw.cmd(&[b"PREFIX.CONFIG".as_slice(), b"GET", b"cache:"]);
    assert!(
        resp3_cfg.starts_with(b"%3\r\n"),
        "expected RESP3 map, got {:?}",
        String::from_utf8_lossy(&resp3_cfg)
    );

    // Populate protected session:* keys (must never be evicted by cache: quota).
    for i in 0..100 {
        let _: () = con
            .set(format!("session:{i}"), "protected-session-data-123456")
            .unwrap();
    }

    // Flood cache: well beyond 32kb across Strings, Hashes, and ZSets.
    let big_val = "x".repeat(2048);
    for i in 0..80 {
        let _: () = con.set(format!("cache:s:{i}"), &big_val).unwrap();
    }
    for i in 0..10 {
        let _: i64 = con.hset(format!("cache:h:{i}"), "field", &big_val).unwrap();
        let _: i64 = con
            .zadd(
                format!("cache:z:{i}"),
                format!("member-{big_val}"),
                i as f64,
            )
            .unwrap();
    }

    let cache_info: String = redis::cmd("PREFIX.INFO")
        .arg("cache:")
        .query(&mut con)
        .unwrap();
    assert!(
        cache_info.contains("evicted=") && !cache_info.contains("evicted=0,"),
        "expected evictions in cache:, got:\n{cache_info}"
    );
    let cache_mem: u64 = cache_info
        .split(',')
        .find_map(|p| p.strip_prefix("used_memory="))
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        cache_mem <= 32 * 1024,
        "cache: used_memory {cache_mem} exceeded 32768"
    );

    // All session:* keys must still exist untouched.
    for i in 0..100 {
        let v: Option<String> = con.get(format!("session:{i}")).unwrap();
        assert_eq!(v.as_deref(), Some("protected-session-data-123456"));
    }

    // Overflow critical: with policy=noeviction -> returns explicit OOM prefix error.
    let chunk_val = "c".repeat(2048);
    let mut oom_err = None;
    for i in 0..32 {
        match con.set::<_, _, ()>(format!("critical:k:{i}"), &chunk_val) {
            Ok(()) => {}
            Err(e) => {
                oom_err = Some(e.to_string());
                break;
            }
        }
    }
    let msg = oom_err.expect("critical: noeviction should return OOM error");
    assert!(
        msg.contains("OOM") && msg.contains("critical:"),
        "unexpected OOM message: {msg}"
    );
    // HSET/ZADD under critical: must also enforce the prefix quota when over limit.
    let h_err = con
        .hset::<_, _, _, ()>("critical:h:1", "f", &chunk_val)
        .unwrap_err()
        .to_string();
    assert!(h_err.contains("critical:"), "{h_err}");

    // session:* keys must still be untouched, and PREFIX.CONFIG DEL lifts critical: quota.
    let _: () = redis::cmd("PREFIX.CONFIG")
        .arg("DEL")
        .arg("critical:")
        .query(&mut con)
        .unwrap();
    let _: () = con.set("critical:after_del", "ok").unwrap();
}

#[test]
fn prefix_invalidation_persists_across_snapshot_v3_and_wal_restart() {
    let dir = TempDir::new("persist");
    let flags = [
        "--dir",
        dir.path_str(),
        "--appendonly",
        "true",
        "--appendfsync",
        "always",
    ];

    // Boot 1: write String/Hash/ZSet, invalidate old:, write new entries, trigger BGSAVE + post-snap WAL.
    {
        let srv = TestServer::start(&flags);
        let mut con = srv.client();

        for i in 0..100 {
            let _: () = con.set(format!("old:{i}"), "dead").unwrap();
        }
        let _: i64 = con.hset("old:h1", "f", "dead").unwrap();
        let _: i64 = con.zadd("old:z1", "m", 1.0).unwrap();
        let _: () = con.set("keep:1", "alive").unwrap();

        let gen1: i64 = redis::cmd("PREFIX.DEL")
            .arg("old:")
            .query(&mut con)
            .unwrap();
        assert_eq!(gen1, 1);

        // Fresh write under old: after invalidation + another prefix pre_snap: that gets invalidated post-snap.
        let _: () = con.set("old:fresh", "still-alive").unwrap();
        let _: () = con.set("post_inv:1", "will-die-in-wal").unwrap();

        let _: String = redis::cmd("SAVE").query(&mut con).unwrap();

        // Post-snapshot invalidation recorded only in WAL.
        let gen_post: i64 = redis::cmd("PREFIX.DEL")
            .arg("post_inv:")
            .query(&mut con)
            .unwrap();
        assert_eq!(gen_post, 1);
        let _: () = con.set("old:wal_key", "wal-alive").unwrap();
    }

    // Boot 2: restore from .crab v3 + WAL. Invalidated keys must NOT resurrect.
    {
        let srv = TestServer::start(&flags);
        let mut con = srv.client();

        assert_eq!(con.get::<_, Option<String>>("old:0").unwrap(), None);
        assert_eq!(con.get::<_, Option<String>>("old:99").unwrap(), None);
        assert_eq!(
            con.hget::<_, _, Option<String>>("old:h1", "f").unwrap(),
            None
        );
        assert_eq!(
            con.zscore::<_, _, Option<f64>>("old:z1", "m").unwrap(),
            None
        );
        assert_eq!(con.get::<_, Option<String>>("post_inv:1").unwrap(), None);

        assert_eq!(
            con.get::<_, Option<String>>("keep:1").unwrap().as_deref(),
            Some("alive")
        );
        assert_eq!(
            con.get::<_, Option<String>>("old:fresh")
                .unwrap()
                .as_deref(),
            Some("still-alive")
        );
        assert_eq!(
            con.get::<_, Option<String>>("old:wal_key")
                .unwrap()
                .as_deref(),
            Some("wal-alive")
        );
    }
}

#[test]
fn info_prefixes_and_prometheus_metrics() {
    let tcp_port = free_port();
    let metrics_port = free_port();
    let srv = MetricsServer::start(&[
        "--port",
        &tcp_port,
        "--metrics-port",
        &metrics_port,
        "--metrics-bind",
        "127.0.0.1",
    ]);
    let mut con = redis::Client::open(format!("redis://{}/", srv.tcp_addr))
        .unwrap()
        .get_connection()
        .unwrap();

    let _: () = redis::cmd("PREFIX.CONFIG")
        .arg("SET")
        .arg("tenant_a:")
        .arg("maxmemory")
        .arg("2kb")
        .arg("policy")
        .arg("allkeys-lru")
        .query(&mut con)
        .unwrap();

    for i in 0..30 {
        let _: () = con
            .set(
                format!("tenant_a:{i}"),
                "val-0123456789abcdef0123456789abcdef",
            )
            .unwrap();
    }
    for i in 0..10 {
        let _: () = con.set(format!("tenant_b:{i}"), "small").unwrap();
    }

    // Generate hits & misses.
    let _: Option<String> = con.get("tenant_b:0").unwrap();
    let _: Option<String> = con.get("tenant_b:missing").unwrap();
    let _: i64 = redis::cmd("PREFIX.DEL")
        .arg("tenant_b:")
        .query(&mut con)
        .unwrap();
    let _: () = con.set("tenant_b:after", "v").unwrap();

    let info_prefixes: String = redis::cmd("INFO").arg("prefixes").query(&mut con).unwrap();
    println!("Sample INFO prefixes:\n{info_prefixes}");
    assert!(
        info_prefixes.starts_with("# Prefixes\r\n"),
        "{info_prefixes}"
    );
    assert!(
        info_prefixes.contains("name=tenant_a:") && info_prefixes.contains("name=tenant_b:"),
        "{info_prefixes}"
    );
    assert!(info_prefixes.contains("maxmemory=2048"), "{info_prefixes}");
    assert!(
        !info_prefixes.contains("evicted=0,generation=0,maxmemory=2048"),
        "{info_prefixes}"
    );
    assert!(info_prefixes.contains("generation=1"), "{info_prefixes}");
    assert!(info_prefixes.contains("hits=1"), "{info_prefixes}");
    assert!(info_prefixes.contains("misses=1"), "{info_prefixes}");

    let resp = http_get(srv.metrics_addr, "/metrics");
    let (head, body) = resp.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    for expected in [
        "crabcache_prefix_keys{prefix=\"tenant_b:\"} 1",
        "crabcache_prefix_used_memory_bytes{prefix=\"tenant_b:\"}",
        "crabcache_prefix_hits_total{prefix=\"tenant_b:\"} 1",
        "crabcache_prefix_misses_total{prefix=\"tenant_b:\"} 1",
        "crabcache_prefix_evicted_total{prefix=\"tenant_a:\"}",
    ] {
        assert!(body.contains(expected), "missing `{expected}` in:\n{body}");
    }
}

#[test]
fn prefix_other_bucket_rejected_and_prefix_info_isolated_by_acl() {
    let srv = TestServer::start(&[]);
    let mut admin = srv.client();

    // User-facing PREFIX.* commands reject reserved `__other__` bucket.
    let err_del = redis::cmd("PREFIX.DEL")
        .arg("__other__")
        .query::<i64>(&mut admin)
        .unwrap_err()
        .to_string();
    assert!(err_del.contains("reserved prefix"), "{err_del}");

    let err_bump = redis::cmd("PREFIX.BUMP")
        .arg("__other__")
        .query::<i64>(&mut admin)
        .unwrap_err()
        .to_string();
    assert!(err_bump.contains("reserved prefix"), "{err_bump}");

    let err_cfg_get = redis::cmd("PREFIX.CONFIG")
        .arg("GET")
        .arg("__other__")
        .query::<redis::Value>(&mut admin)
        .unwrap_err()
        .to_string();
    assert!(err_cfg_get.contains("reserved prefix"), "{err_cfg_get}");

    let err_cfg_set = redis::cmd("PREFIX.CONFIG")
        .arg("SET")
        .arg("__other__")
        .arg("maxmemory")
        .arg("1kb")
        .query::<()>(&mut admin)
        .unwrap_err()
        .to_string();
    assert!(err_cfg_set.contains("reserved prefix"), "{err_cfg_set}");

    // Seed two prefixes plus an unprefixed key (which lands in `__other__`).
    let _: () = admin.set("tenant_a:k1", "v1").unwrap();
    let _: () = admin.set("tenant_b:k1", "v2").unwrap();
    let _: () = admin.set("plain_key", "v3").unwrap();

    let _: () = redis::cmd("ACL")
        .arg(&[
            "SETUSER",
            "tenant_a",
            "on",
            ">passA",
            "~tenant_a:*",
            "+@read",
        ])
        .query(&mut admin)
        .unwrap();

    let mut ca = redis::Client::open(format!(
        "redis://tenant_a:passA@127.0.0.1:{}/",
        srv.addr.port()
    ))
    .unwrap()
    .get_connection()
    .unwrap();

    // Explicit PREFIX.INFO for another tenant is denied with NOPERM.
    let err_info = redis::cmd("PREFIX.INFO")
        .arg("tenant_b:")
        .query::<String>(&mut ca)
        .unwrap_err()
        .to_string();
    assert!(
        err_info.to_ascii_uppercase().contains("NOPERM"),
        "{err_info}"
    );

    // Allowed explicit PREFIX.INFO succeeds, and unfiltered PREFIX.INFO hides other tenants and __other__.
    let ok_a: String = redis::cmd("PREFIX.INFO")
        .arg("tenant_a:")
        .query(&mut ca)
        .unwrap();
    assert!(ok_a.contains("name=tenant_a:"), "{ok_a}");

    let list_a: String = redis::cmd("PREFIX.INFO").query(&mut ca).unwrap();
    assert!(list_a.contains("name=tenant_a:"), "{list_a}");
    assert!(!list_a.contains("tenant_b:"), "{list_a}");
    assert!(!list_a.contains("__other__"), "{list_a}");

    // PREFIX.CONFIG enforces ACL key pattern (NOPERM on other tenant's prefix).
    let _: () = redis::cmd("ACL")
        .arg(&[
            "SETUSER",
            "tenant_cfg",
            "on",
            ">passCfg",
            "~tenant_a:*",
            "+prefix.config",
        ])
        .query(&mut admin)
        .unwrap();
    let mut ccfg = redis::Client::open(format!(
        "redis://tenant_cfg:passCfg@127.0.0.1:{}/",
        srv.addr.port()
    ))
    .unwrap()
    .get_connection()
    .unwrap();
    let err_get = redis::cmd("PREFIX.CONFIG")
        .arg("GET")
        .arg("tenant_b:")
        .query::<redis::Value>(&mut ccfg)
        .unwrap_err()
        .to_string();
    assert!(err_get.to_ascii_uppercase().contains("NOPERM"), "{err_get}");
    let err_set = redis::cmd("PREFIX.CONFIG")
        .arg("SET")
        .arg("tenant_b:")
        .arg("maxmemory")
        .arg("1kb")
        .query::<()>(&mut ccfg)
        .unwrap_err()
        .to_string();
    assert!(err_set.to_ascii_uppercase().contains("NOPERM"), "{err_set}");
    let err_del = redis::cmd("PREFIX.CONFIG")
        .arg("DEL")
        .arg("tenant_b:")
        .query::<()>(&mut ccfg)
        .unwrap_err()
        .to_string();
    assert!(err_del.to_ascii_uppercase().contains("NOPERM"), "{err_del}");

    let _: () = redis::cmd("PREFIX.CONFIG")
        .arg("SET")
        .arg("tenant_a:")
        .arg("maxmemory")
        .arg("4kb")
        .query(&mut ccfg)
        .unwrap();
}
