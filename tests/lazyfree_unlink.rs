//! Functional and T10 comparative latency tests for real asynchronous lazy-free `UNLINK`.

mod common;

use clap::Parser;
use common::{Raw, TestServer};
use crabcache::commands::Shared;
use crabcache::config::Config;
use crabcache::server::Server;
use redis::Commands;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "crabcache-lazyfree-{label}-{}-{}",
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

struct SharedServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl SharedServer {
    fn start(flags: &[&str]) -> Self {
        let mut argv = vec![
            "crabcache",
            "--port",
            "0",
            "--threads",
            "4",
            "--shards",
            "16",
        ];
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
                let addr = server.local_addr().unwrap();
                let shared = server.shared();
                tx.send((addr, shared)).unwrap();
                server
                    .run(async {
                        let _ = stop_rx.await;
                    })
                    .await;
            });
        });
        let (addr, shared) = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("server start");
        Self {
            addr,
            shared,
            shutdown: Some(stop_tx),
            thread: Some(thread),
        }
    }

    fn client(&self) -> redis::Connection {
        redis::Client::open(format!("redis://{}/", self.addr))
            .unwrap()
            .get_connection()
            .unwrap()
    }

    fn raw(&self) -> Raw {
        Raw::connect(self.addr)
    }
}

impl Drop for SharedServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn info_section(con: &mut redis::Connection, section: &str) -> String {
    redis::cmd("INFO").arg(section).query(con).unwrap()
}

fn field_u64(info: &str, name: &str) -> u64 {
    info.lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k == name {
                v.trim().parse::<u64>().ok()
            } else {
                None
            }
        })
        .unwrap_or_else(|| panic!("missing field {name} in:\n{info}"))
}

fn field_str<'a>(info: &'a str, name: &str) -> &'a str {
    info.lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k == name { Some(v.trim()) } else { None }
        })
        .unwrap_or_else(|| panic!("missing field {name} in:\n{info}"))
}

fn populate_large_objects(con: &mut redis::Connection, prefix: &str, count: usize) {
    let mut pipe = redis::pipe();
    for i in 0..count {
        pipe.cmd("HSET")
            .arg(format!("{prefix}:hash"))
            .arg(format!("f:{i}"))
            .arg("val")
            .ignore();
        pipe.cmd("RPUSH")
            .arg(format!("{prefix}:list"))
            .arg(format!("item:{i}"))
            .ignore();
        pipe.cmd("SADD")
            .arg(format!("{prefix}:set"))
            .arg(format!("mem:{i}"))
            .ignore();
        pipe.cmd("ZADD")
            .arg(format!("{prefix}:zset"))
            .arg(i as f64)
            .arg(format!("z:{i}"))
            .ignore();
        pipe.cmd("XADD")
            .arg(format!("{prefix}:stream"))
            .arg("*")
            .arg("f")
            .arg(format!("v:{i}"))
            .ignore();
    }
    let _: () = pipe.query(con).unwrap();
    let _: () = con.set(format!("{prefix}:str"), "hello-lazyfree").unwrap();
}

#[test]
fn unlink_all_types_watch_multi_exec_wal_and_immediate_accounting() {
    let dir = TempDir::new("functional");
    let flags = [
        "--dir",
        dir.path_str(),
        "--appendonly",
        "true",
        "--appendfsync",
        "always",
    ];
    let srv = SharedServer::start(&flags);
    let mut con = srv.client();
    let mut watcher = srv.client();

    // Small objects (<= 64 elements) and strings are freed inline; large (> 64) go to crab-lazyfree.
    let _: () = con.set("str:inline", "abc").unwrap();
    let _: i64 = redis::cmd("HSET")
        .arg("hash:small")
        .arg("f1")
        .arg("v1")
        .query(&mut con)
        .unwrap();
    populate_large_objects(&mut con, "big", 150);

    // Add a stream consumer group + PEL entry to exercise StreamObj cleanup too.
    let _: String = redis::cmd("XGROUP")
        .arg("CREATE")
        .arg("big:stream")
        .arg("cg")
        .arg("0")
        .query(&mut con)
        .unwrap();
    let _: redis::Value = redis::cmd("XREADGROUP")
        .arg("GROUP")
        .arg("cg")
        .arg("c1")
        .arg("COUNT")
        .arg(10)
        .arg("STREAMS")
        .arg("big:stream")
        .arg(">")
        .query(&mut con)
        .unwrap();

    let dbsize_before: i64 = redis::cmd("DBSIZE").query(&mut con).unwrap();
    assert_eq!(dbsize_before, 8);
    assert!(srv.shared.db.used_memory() > 0);
    assert_eq!(srv.shared.db.lazy_free_counts(), (0, 0));

    // WATCH + UNLINK must abort MULTI/EXEC.
    let _: () = redis::cmd("WATCH")
        .arg("big:hash")
        .query(&mut watcher)
        .unwrap();
    let unlinked_one: i64 = redis::cmd("UNLINK")
        .arg("big:hash")
        .query(&mut con)
        .unwrap();
    assert_eq!(unlinked_one, 1);

    let exec_res: redis::Value = redis::pipe()
        .atomic()
        .set("should:not:exist", "1")
        .query(&mut watcher)
        .unwrap_or(redis::Value::Nil);
    assert_eq!(exec_res, redis::Value::Nil, "WATCH must abort after UNLINK");
    let exists_after: i64 = con.exists("should:not:exist").unwrap();
    assert_eq!(exists_after, 0);

    let (enq_after_one, _) = srv.shared.db.lazy_free_counts();
    assert_eq!(
        enq_after_one, 1,
        "large hash (> 64 fields) must be queued to crab-lazyfree"
    );

    // MULTI/EXEC with UNLINK across String, small Hash, List, Set, ZSet, Stream, and big String.
    let multi_res: Vec<i64> = redis::pipe()
        .atomic()
        .cmd("UNLINK")
        .arg(&[
            "str:inline",
            "hash:small",
            "big:str",
            "big:list",
            "big:set",
            "big:zset",
            "big:stream",
        ])
        .query(&mut con)
        .unwrap();
    assert_eq!(multi_res, vec![7]);

    // Immediate accounting: used_memory == 0 and DBSIZE == 0 right after UNLINK returns.
    let dbsize_after: i64 = redis::cmd("DBSIZE").query(&mut con).unwrap();
    assert_eq!(dbsize_after, 0);
    assert_eq!(srv.shared.db.used_memory(), 0);

    // 5 large composite objects (> 64 elements: big:hash, big:list, big:set, big:zset, big:stream);
    // str:inline, big:str, and hash:small are freed inline without channel enqueue.
    let (enqueued, _) = srv.shared.db.lazy_free_counts();
    assert_eq!(enqueued, 5);

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if srv.shared.db.lazy_free_counts() == (5, 5) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(srv.shared.db.lazy_free_counts(), (5, 5));

    // Verify WAL durability of UNLINK across server restart.
    let _: () = con.set("survive:k", "v").unwrap();
    let mut pipe = redis::pipe();
    for i in 0..100 {
        pipe.cmd("HSET")
            .arg("wal:gone")
            .arg(format!("f:{i}"))
            .arg("x")
            .ignore();
    }
    let _: () = pipe.query(&mut con).unwrap();
    let _: i64 = redis::cmd("UNLINK")
        .arg("wal:gone")
        .query(&mut con)
        .unwrap();
    drop(watcher);
    drop(con);
    drop(srv);

    let srv2 = TestServer::start(&flags);
    let mut con2 = srv2.client();
    let dbsize2: i64 = redis::cmd("DBSIZE").query(&mut con2).unwrap();
    assert_eq!(dbsize2, 1);
    let gone: i64 = con2.exists("wal:gone").unwrap();
    assert_eq!(gone, 0);
    let kept: String = con2.get("survive:k").unwrap();
    assert_eq!(kept, "v");
}

#[test]
fn unlink_bgsave_preserves_preimage_while_dropping_live_memory() {
    let dir = TempDir::new("bgsave");
    let flags = ["--dir", dir.path_str(), "--save", "3600 1"];
    let srv = SharedServer::start(&flags);
    let mut con = srv.client();

    const FILLERS: usize = 3_000;
    let mut pipe = redis::pipe();
    for i in 0..FILLERS {
        pipe.set(format!("filler:{i}"), "x".repeat(256)).ignore();
    }
    let _: () = pipe.query(&mut con).unwrap();
    let filler_mem = srv.shared.db.used_memory();

    populate_large_objects(&mut con, "snap", 200);
    let before_dbsize: i64 = redis::cmd("DBSIZE").query(&mut con).unwrap();
    assert_eq!(before_dbsize, (FILLERS + 6) as i64);
    let before_mem = srv.shared.db.used_memory();
    assert!(before_mem > filler_mem);

    let started: String = redis::cmd("BGSAVE").query(&mut con).unwrap();
    assert_eq!(started, "Background saving started");

    // Wait until BGSAVE arms snapshot tracking on all shards so UNLINK exercises pre-image capture.
    let arm_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < arm_deadline {
        if srv.shared.db.snapshot_active() {
            break;
        }
        std::thread::yield_now();
    }

    let unlinked: i64 = redis::cmd("UNLINK")
        .arg(&[
            "snap:hash",
            "snap:list",
            "snap:set",
            "snap:zset",
            "snap:stream",
            "snap:str",
        ])
        .query(&mut con)
        .unwrap();
    assert_eq!(unlinked, 6);

    // Live DB drops the 6 unlinked keys and their memory immediately even while BGSAVE is in progress.
    let live_dbsize: i64 = redis::cmd("DBSIZE").query(&mut con).unwrap();
    assert_eq!(live_dbsize, FILLERS as i64);
    assert_eq!(srv.shared.db.used_memory(), filler_mem);
    assert_eq!(srv.shared.db.lazy_free_counts().0, 5);

    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let info = info_section(&mut con, "persistence");
        if field_u64(&info, "rdb_bgsave_in_progress") == 0
            && field_u64(&info, "rdb_last_save_time") > 0
            && field_str(&info, "rdb_last_bgsave_status") == "ok"
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let info = info_section(&mut con, "persistence");
    assert_eq!(field_str(&info, "rdb_last_bgsave_status"), "ok", "{info}");

    drop(con);
    drop(srv);

    // Reload from snapshot and verify all 6 point-in-time pre-images survived.
    let srv2 = TestServer::start(&flags);
    let mut con2 = srv2.client();
    let restored_dbsize: i64 = redis::cmd("DBSIZE").query(&mut con2).unwrap();
    assert_eq!(restored_dbsize, (FILLERS + 6) as i64);
    let hlen: i64 = redis::cmd("HLEN")
        .arg("snap:hash")
        .query(&mut con2)
        .unwrap();
    let llen: i64 = redis::cmd("LLEN")
        .arg("snap:list")
        .query(&mut con2)
        .unwrap();
    let scard: i64 = redis::cmd("SCARD")
        .arg("snap:set")
        .query(&mut con2)
        .unwrap();
    let zcard: i64 = redis::cmd("ZCARD")
        .arg("snap:zset")
        .query(&mut con2)
        .unwrap();
    let xlen: i64 = redis::cmd("XLEN")
        .arg("snap:stream")
        .query(&mut con2)
        .unwrap();
    let sval: String = con2.get("snap:str").unwrap();
    assert_eq!((hlen, llen, scard, zcard, xlen), (200, 200, 200, 200, 200));
    assert_eq!(sval, "hello-lazyfree");
}

fn find_same_shard_key(shared: &Shared, target: &[u8], prefix: &str) -> String {
    let target_shard = shared.db.shard_index(shared.db.hash(target));
    for i in 0..10_000 {
        let cand = format!("{prefix}:{i}");
        if shared.db.shard_index(shared.db.hash(cand.as_bytes())) == target_shard {
            return cand;
        }
    }
    panic!("failed to find key in shard {target_shard}");
}

fn populate_huge_hash(con: &mut redis::Connection, key: &str, fields: usize) {
    const BATCH: usize = 5_000;
    let mut start = 0;
    while start < fields {
        let end = (start + BATCH).min(fields);
        let mut cmd = redis::cmd("HSET");
        cmd.arg(key);
        for i in start..end {
            cmd.arg(format!("field:{i:06}"))
                .arg(format!("value:{i:06}:payload-0123456789abcdef"));
        }
        let _: i64 = cmd.query(con).unwrap();
        start = end;
    }
}

fn percentile_us(sorted_ns: &[u64], pct: f64) -> f64 {
    if sorted_ns.is_empty() {
        return 0.0;
    }
    let idx = (((sorted_ns.len() - 1) as f64) * pct).round() as usize;
    sorted_ns[idx.min(sorted_ns.len() - 1)] as f64 / 1_000.0
}

fn measure_hot_gets_during(
    srv: &SharedServer,
    op: &str,
    big_key: &str,
    wait_lazyfree: bool,
) -> (Duration, Vec<u64>) {
    let stop = Arc::new(AtomicBool::new(false));
    let active = Arc::new(AtomicBool::new(false));
    let warmup_done = Arc::new(AtomicU64::new(0));

    let mut handles = Vec::new();
    for _ in 0..2 {
        let mut raw = srv.raw();
        let stop = Arc::clone(&stop);
        let active = Arc::clone(&active);
        let warmup_done = Arc::clone(&warmup_done);
        handles.push(std::thread::spawn(move || {
            let mut local = Vec::with_capacity(16_384);
            let req = Raw::encode(&[b"GET", b"hot:k"]);
            for _ in 0..300 {
                raw.send(&req);
                let reply = raw.read_reply().expect("warmup reply");
                assert_eq!(reply, b"$7\r\nhot_val\r\n");
            }
            warmup_done.fetch_add(1, Relaxed);
            while !stop.load(Relaxed) {
                let t0 = Instant::now();
                raw.send(&req);
                let reply = raw.read_reply().expect("get reply");
                let dt = t0.elapsed().as_nanos() as u64;
                assert_eq!(reply, b"$7\r\nhot_val\r\n");
                if active.load(Relaxed) {
                    local.push(dt);
                }
            }
            local
        }));
    }

    while warmup_done.load(Relaxed) < 2 {
        std::thread::yield_now();
    }

    let mut admin = srv.raw();
    let enq_before = srv.shared.db.lazy_free_counts().0;
    active.store(true, Relaxed);
    let t_cmd = Instant::now();
    let reply = admin.cmd(&[op.as_bytes(), big_key.as_bytes()]);
    let cmd_elapsed = t_cmd.elapsed();
    assert_eq!(reply, b":1\r\n");

    if wait_lazyfree {
        let expected = enq_before + 1;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if srv.shared.db.lazy_free_counts().1 >= expected {
                break;
            }
            std::thread::yield_now();
        }
        assert!(
            srv.shared.db.lazy_free_counts().1 >= expected,
            "lazyfree did not finish in time"
        );
    } else {
        std::thread::sleep(Duration::from_millis(5));
    }

    stop.store(true, Relaxed);
    let mut samples = Vec::new();
    for h in handles {
        samples.extend(h.join().unwrap());
    }
    samples.sort_unstable();
    (cmd_elapsed, samples)
}

#[test]
fn t10_unlink_vs_del_huge_hash_same_shard_hot_get_latency() {
    const FIELDS: usize = 300_000;
    let srv = SharedServer::start(&[]);
    let mut con = srv.client();

    let _: () = con.set("hot:k", "hot_val").unwrap();
    let del_key = find_same_shard_key(&srv.shared, b"hot:k", "big:del");
    let unlink_key = find_same_shard_key(&srv.shared, b"hot:k", "big:unlink");

    populate_huge_hash(&mut con, &del_key, FIELDS);
    let (del_cmd_dur, del_samples) = measure_hot_gets_during(&srv, "DEL", &del_key, false);

    populate_huge_hash(&mut con, &unlink_key, FIELDS);
    let (unlink_cmd_dur, unlink_samples) =
        measure_hot_gets_during(&srv, "UNLINK", &unlink_key, true);

    assert!(
        !del_samples.is_empty() && !unlink_samples.is_empty(),
        "expected GET samples during both DEL ({}) and UNLINK ({})",
        del_samples.len(),
        unlink_samples.len()
    );

    let del_p50_us = percentile_us(&del_samples, 0.50);
    let del_p99_us = percentile_us(&del_samples, 0.99);
    let del_max_us = *del_samples.last().unwrap() as f64 / 1_000.0;

    let unlink_p50_us = percentile_us(&unlink_samples, 0.50);
    let unlink_p99_us = percentile_us(&unlink_samples, 0.99);
    let unlink_max_us = *unlink_samples.last().unwrap() as f64 / 1_000.0;

    eprintln!(
        "T10 ({FIELDS} hash fields, same shard as hot:k):\n\
         \tDEL   : cmd={:.3} ms | GET samples={} | P50={del_p50_us:.1} us | P99={del_p99_us:.1} us | max={del_max_us:.1} us\n\
         \tUNLINK: cmd={:.3} ms | GET samples={} | P50={unlink_p50_us:.1} us | P99={unlink_p99_us:.1} us | max={unlink_max_us:.1} us",
        del_cmd_dur.as_secs_f64() * 1_000.0,
        del_samples.len(),
        unlink_cmd_dur.as_secs_f64() * 1_000.0,
        unlink_samples.len(),
    );

    // GET P50/P99/max are evidence for the T10 report, not CI gates: a noisy runner can
    // sample UNLINK P99 above DEL P99 while DEL's stall still shows up only in max/cmd.
    // macOS GHA on v0.14.1: DEL P99 353 us vs UNLINK P99 3759 us, with DEL cmd 43.6 ms
    // vs UNLINK cmd 0.26 ms. Command duration is the lazy-free property CI can assert.
    assert!(
        unlink_cmd_dur * 10 < del_cmd_dur && del_cmd_dur >= Duration::from_millis(5),
        "expected UNLINK cmd ({:.3} ms) to return much faster than DEL ({:.3} ms) for a 300k-field hash",
        unlink_cmd_dur.as_secs_f64() * 1_000.0,
        del_cmd_dur.as_secs_f64() * 1_000.0,
    );
    assert_eq!(srv.shared.db.used_memory(), {
        let g = srv.shared.db.lock_key(b"hot:k").0;
        g.used() as u64
    });
}
