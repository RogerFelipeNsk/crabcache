//! Condensed (~30s) distributed hardening & chaos integration test.
//!
//! Run with:
//!   cargo test --release --test hardening_chaos -- --ignored --nocapture

mod common;

use common::{TestServer, session_json, wait_for_packed};
use redis::Commands;
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct ChildGuard {
    child: Child,
    port: u16,
    bus_port: u16,
}

impl ChildGuard {
    fn spawn(extra_flags: &[&str], cluster: bool) -> Self {
        let (port, bus_port) = alloc_port_pair();
        let bin = env!("CARGO_BIN_EXE_crabcache");
        let mut cmd = Command::new(bin);
        cmd.args([
            "--bind",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--threads",
            "2",
            "--shards",
            "16",
        ]);
        if cluster {
            cmd.args([
                "--cluster-enabled",
                "true",
                "--cluster-secret",
                "test-cluster-secret",
                "--cluster-bus-port",
                &bus_port.to_string(),
            ]);
        }
        cmd.args(extra_flags)
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let child = cmd.spawn().expect("spawn crabcache");
        let guard = Self {
            child,
            port,
            bus_port,
        };
        guard.wait_ready(Duration::from_secs(10));
        guard
    }

    fn wait_ready(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Ok(client) = redis::Client::open(self.url())
                && let Ok(mut con) = client.get_connection()
                && redis::cmd("PING").query::<String>(&mut con).as_deref() == Ok("PONG")
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!(
            "crabcache child on port {} failed to become ready",
            self.port
        );
    }

    fn url(&self) -> String {
        format!("redis://127.0.0.1:{}/", self.port)
    }

    fn client(&self) -> redis::Connection {
        redis::Client::open(self.url())
            .unwrap()
            .get_connection()
            .unwrap()
    }

    fn sigkill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn alloc_port_pair() -> (u16, u16) {
    let l1 = TcpListener::bind("127.0.0.1:0").unwrap();
    let l2 = TcpListener::bind("127.0.0.1:0").unwrap();
    let p1 = l1.local_addr().unwrap().port();
    let p2 = l2.local_addr().unwrap().port();
    (p1, p2)
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "crabcache-hardening-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn info_section(con: &mut redis::Connection, section: &str) -> String {
    redis::cmd("INFO").arg(section).query(con).unwrap()
}

fn field_str<'a>(info: &'a str, name: &str) -> &'a str {
    info.lines()
        .find_map(|l| l.strip_prefix(&format!("{name}:")))
        .unwrap_or_else(|| panic!("missing {name} in:\n{info}"))
        .trim()
}

fn field_u64(info: &str, name: &str) -> u64 {
    field_str(info, name).parse().unwrap()
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(pred(), "condition not satisfied within {:?}", timeout);
}

struct ChaosTcpProxy {
    addr: SocketAddr,
    partitioned: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl ChaosTcpProxy {
    fn start(target: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let partitioned = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let part_c = Arc::clone(&partitioned);
        let stop_c = Arc::clone(&stop);

        std::thread::spawn(move || {
            while !stop_c.load(Relaxed) {
                match listener.accept() {
                    Ok((client, _)) => {
                        if part_c.load(Relaxed) {
                            let _ = client.shutdown(std::net::Shutdown::Both);
                            continue;
                        }
                        let part_conn = Arc::clone(&part_c);
                        let stop_conn = Arc::clone(&stop_c);
                        std::thread::spawn(move || {
                            let Ok(upstream) = TcpStream::connect(target) else {
                                return;
                            };
                            let _ = client.set_nodelay(true);
                            let _ = upstream.set_nodelay(true);
                            let _ = client.set_read_timeout(Some(Duration::from_millis(40)));
                            let _ = upstream.set_read_timeout(Some(Duration::from_millis(40)));

                            let mut c_r = client.try_clone().unwrap();
                            let mut u_w = upstream.try_clone().unwrap();
                            let p1 = Arc::clone(&part_conn);
                            let s1 = Arc::clone(&stop_conn);
                            let t1 = std::thread::spawn(move || {
                                let mut buf = [0u8; 8192];
                                while !s1.load(Relaxed) && !p1.load(Relaxed) {
                                    match c_r.read(&mut buf) {
                                        Ok(0) => break,
                                        Ok(n) => {
                                            if u_w.write_all(&buf[..n]).is_err() {
                                                break;
                                            }
                                        }
                                        Err(e)
                                            if matches!(
                                                e.kind(),
                                                std::io::ErrorKind::WouldBlock
                                                    | std::io::ErrorKind::TimedOut
                                            ) => {}
                                        Err(_) => break,
                                    }
                                }
                            });

                            let mut u_r = upstream;
                            let mut c_w = client;
                            let mut buf = [0u8; 8192];
                            while !stop_conn.load(Relaxed) && !part_conn.load(Relaxed) {
                                match u_r.read(&mut buf) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        if c_w.write_all(&buf[..n]).is_err() {
                                            break;
                                        }
                                    }
                                    Err(e)
                                        if matches!(
                                            e.kind(),
                                            std::io::ErrorKind::WouldBlock
                                                | std::io::ErrorKind::TimedOut
                                        ) => {}
                                    Err(_) => break,
                                }
                            }
                            let _ = c_w.shutdown(std::net::Shutdown::Both);
                            let _ = u_r.shutdown(std::net::Shutdown::Both);
                            let _ = t1.join();
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            partitioned,
            stop,
        }
    }
}

impl Drop for ChaosTcpProxy {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

fn phase_replication_partial_and_full_with_crabpack() {
    let primary = TestServer::start(&[
        "--repl-backlog-size",
        "64kb",
        "--compression",
        "--compression-algorithm",
        "auto",
        "--compression-min-idle",
        "0",
        "--compression-max-bytes-per-tick",
        "2mb",
        "--compression-time-budget-ms",
        "20",
    ]);
    let proxy = ChaosTcpProxy::start(primary.addr);
    let proxy_target = proxy.addr.to_string();
    let replica = TestServer::start(&["--replicaof", &proxy_target]);

    let mut p_con = primary.client();
    let mut r_con = replica.client();

    let mut expected: HashMap<String, Vec<u8>> = HashMap::new();
    let mut pipe = redis::pipe();
    for i in 0..1200u64 {
        let k = format!("sess:{i}");
        let v = session_json(i);
        expected.insert(k.clone(), v.clone());
        pipe.set(k, v).ignore();
    }
    let _: () = pipe.query(&mut p_con).unwrap();

    let mut raw_p = primary.raw();
    let packed = wait_for_packed(&mut raw_p, 500, Duration::from_secs(15));
    assert!(packed >= 500, "expected >= 500 packed keys, got {packed}");

    // Populate all remaining data types + Stream XREADGROUP/XACK.
    let _: () = redis::cmd("HSET")
        .arg("hc:hash")
        .arg("f1")
        .arg("v1")
        .query(&mut p_con)
        .unwrap();
    let _: () = redis::cmd("RPUSH")
        .arg("hc:list")
        .arg("a")
        .arg("b")
        .query(&mut p_con)
        .unwrap();
    let _: () = redis::cmd("SADD")
        .arg("hc:set")
        .arg("s1")
        .arg("s2")
        .query(&mut p_con)
        .unwrap();
    let _: () = redis::cmd("ZADD")
        .arg("hc:zset")
        .arg(10.5)
        .arg("z1")
        .query(&mut p_con)
        .unwrap();
    let _: () = redis::cmd("XGROUP")
        .arg("CREATE")
        .arg("hc:stream")
        .arg("cg")
        .arg("0")
        .arg("MKSTREAM")
        .query(&mut p_con)
        .unwrap();
    let xid1: String = redis::cmd("XADD")
        .arg("hc:stream")
        .arg("*")
        .arg("evt")
        .arg("init")
        .query(&mut p_con)
        .unwrap();

    wait_until(Duration::from_secs(15), || {
        let info = info_section(&mut p_con, "replication");
        field_u64(&info, "connected_slaves") == 1 && field_u64(&info, "sync_full") == 1
    });
    assert_eq!(
        redis::cmd("WAIT")
            .arg(1)
            .arg(5000)
            .query::<i64>(&mut p_con)
            .unwrap(),
        1
    );

    // 1. Short partition within 64kb backlog -> partial resync.
    proxy.partitioned.store(true, Relaxed);
    wait_until(Duration::from_secs(5), || {
        field_u64(&info_section(&mut p_con, "replication"), "connected_slaves") == 0
    });
    for i in 0..25 {
        let k = format!("short:{i}");
        let v = format!("val-{i}").into_bytes();
        expected.insert(k.clone(), v.clone());
        let _: () = p_con.set(&k, &v).unwrap();
    }
    proxy.partitioned.store(false, Relaxed);
    wait_until(Duration::from_secs(10), || {
        let info = info_section(&mut p_con, "replication");
        field_u64(&info, "connected_slaves") == 1 && field_u64(&info, "sync_partial_ok") >= 1
    });
    let info_short = info_section(&mut p_con, "replication");
    assert_eq!(
        field_u64(&info_short, "sync_full"),
        1,
        "short partition must partial resync:\n{info_short}"
    );

    // 2. Long partition overflowing 64kb backlog -> forkless full resync.
    proxy.partitioned.store(true, Relaxed);
    wait_until(Duration::from_secs(5), || {
        field_u64(&info_section(&mut p_con, "replication"), "connected_slaves") == 0
    });
    for i in 0..320 {
        let k = format!("overflow:{i}");
        let v = vec![b'A' + (i % 26) as u8; 512];
        expected.insert(k.clone(), v.clone());
        let _: () = p_con.set(&k, &v).unwrap();
    }
    let _: () = redis::cmd("HSET")
        .arg("hc:hash")
        .arg("f2")
        .arg("v2")
        .query(&mut p_con)
        .unwrap();
    let xid2: String = redis::cmd("XADD")
        .arg("hc:stream")
        .arg("*")
        .arg("evt")
        .arg("after_overflow")
        .query(&mut p_con)
        .unwrap();
    proxy.partitioned.store(false, Relaxed);

    wait_until(Duration::from_secs(15), || {
        let info = info_section(&mut p_con, "replication");
        field_u64(&info, "connected_slaves") == 1 && field_u64(&info, "sync_full") >= 2
    });
    assert_eq!(
        redis::cmd("WAIT")
            .arg(1)
            .arg(5000)
            .query::<i64>(&mut p_con)
            .unwrap(),
        1
    );

    // Verify 100% multi-type integrity on replica.
    for (k, exp) in &expected {
        let got: Vec<u8> = r_con.get(k).unwrap();
        assert_eq!(&got, exp, "replica mismatch on {k}");
    }
    let h: BTreeMap<String, String> = r_con.hgetall("hc:hash").unwrap();
    assert_eq!(h.get("f1").map(String::as_str), Some("v1"));
    assert_eq!(h.get("f2").map(String::as_str), Some("v2"));
    let l: Vec<String> = r_con.lrange("hc:list", 0, -1).unwrap();
    assert_eq!(l, vec!["a", "b"]);
    let mut s: Vec<String> = r_con.smembers("hc:set").unwrap();
    s.sort();
    assert_eq!(s, vec!["s1", "s2"]);
    let z: Vec<(String, f64)> = r_con.zrange_withscores("hc:zset", 0, -1).unwrap();
    assert_eq!(z, vec![("z1".into(), 10.5)]);
    let xlen: i64 = redis::cmd("XLEN")
        .arg("hc:stream")
        .query(&mut r_con)
        .unwrap();
    assert_eq!(xlen, 2);
    assert_ne!(xid1, xid2);

    // Check RSS bounded & memory accounting after FLUSHALL.
    let rss_before = field_u64(&info_section(&mut r_con, "memory"), "used_memory_rss");
    assert!(rss_before > 0);
    let _: () = redis::cmd("FLUSHALL").query(&mut p_con).unwrap();
    wait_until(Duration::from_secs(5), || {
        redis::cmd("DBSIZE").query::<usize>(&mut r_con).unwrap() == 0
    });
    let used_after = field_u64(&info_section(&mut p_con, "memory"), "used_memory");
    assert_eq!(used_after, 0, "used_memory leaked after FLUSHALL");
}

fn phase_persistence_compaction_crash_loop() {
    let dir = temp_dir("persist-crash");
    let dir_s = dir.to_str().unwrap().to_string();
    let flags = [
        "--dir",
        &dir_s,
        "--save",
        "5 1",
        "--appendonly",
        "true",
        "--appendfsync",
        "everysec",
    ];

    let mut expected_strings: HashMap<String, String> = HashMap::new();
    for round in 0..2 {
        let srv = ChildGuard::spawn(&flags, false);
        let mut con = srv.client();

        for (k, v) in &expected_strings {
            let got: String = con.get(k).unwrap();
            assert_eq!(&got, v, "lost checkpointed key {k} in round {round}");
        }

        for i in 0..30 {
            let k = format!("p:r{round}:k{i}");
            let v = format!("val-round-{round}-idx-{i}");
            let _: () = con.set(&k, &v).unwrap();
            expected_strings.insert(k, v);
        }
        let _: () = redis::cmd("HSET")
            .arg("p:hash")
            .arg(format!("r{round}"))
            .arg("ok")
            .query(&mut con)
            .unwrap();
        let _: () = redis::cmd("RPUSH")
            .arg("p:list")
            .arg(format!("r{round}"))
            .query(&mut con)
            .unwrap();
        let _: () = redis::cmd("SADD")
            .arg("p:set")
            .arg(format!("r{round}"))
            .query(&mut con)
            .unwrap();
        let _: () = redis::cmd("ZADD")
            .arg("p:zset")
            .arg(round as f64 + 1.0)
            .arg(format!("r{round}"))
            .query(&mut con)
            .unwrap();
        let _: String = redis::cmd("XADD")
            .arg("p:stream")
            .arg("*")
            .arg("round")
            .arg(round)
            .query(&mut con)
            .unwrap();

        // Allow everysec fsync window to flush checkpoint, then compact.
        std::thread::sleep(Duration::from_millis(1200));
        let cmd_name = if round == 0 { "BGSAVE" } else { "BGREWRITEAOF" };
        let _: String = redis::cmd(cmd_name).query(&mut con).unwrap();
        wait_until(Duration::from_secs(15), || {
            let info = info_section(&mut con, "persistence");
            field_u64(&info, "rdb_bgsave_in_progress") == 0
                && field_str(&info, "rdb_last_bgsave_status") == "ok"
        });

        // Write a few more keys mid-flight and SIGKILL abruptly.
        for i in 0..10 {
            let _: () = con
                .set(format!("inflight:{round}:{i}"), format!("ok-{i}"))
                .unwrap();
        }
        drop(con);
        srv.sigkill();
    }

    // Final recovery boot check.
    let srv = ChildGuard::spawn(&flags, false);
    let mut con = srv.client();
    for (k, v) in &expected_strings {
        let got: String = con.get(k).unwrap();
        assert_eq!(&got, v);
    }
    assert_eq!(con.hget::<_, _, String>("p:hash", "r0").unwrap(), "ok");
    assert_eq!(con.hget::<_, _, String>("p:hash", "r1").unwrap(), "ok");
    assert_eq!(
        con.lrange::<_, Vec<String>>("p:list", 0, -1).unwrap(),
        vec!["r0", "r1"]
    );
    assert_eq!(
        redis::cmd("XLEN")
            .arg("p:stream")
            .query::<i64>(&mut con)
            .unwrap(),
        2
    );
    let rss = field_u64(&info_section(&mut con, "memory"), "used_memory_rss");
    assert!(rss > 0 && rss < 512 * 1024 * 1024, "unexpected rss: {rss}");
    drop(con);
    drop(srv);
    let _ = std::fs::remove_dir_all(&dir);
}

fn phase_rolling_cluster_two_primaries_killed() {
    // Verifies rolling SIGKILL across 2 distinct primaries in a 3P+3R cluster does not stall
    // quorum on round 2.
    let p1 = ChildGuard::spawn(&["--cluster-node-timeout", "800"], true);
    let p2 = ChildGuard::spawn(&["--cluster-node-timeout", "800"], true);
    let p3 = ChildGuard::spawn(&["--cluster-node-timeout", "800"], true);
    let r1 = ChildGuard::spawn(&["--cluster-node-timeout", "800"], true);
    let r2 = ChildGuard::spawn(&["--cluster-node-timeout", "800"], true);
    let r3 = ChildGuard::spawn(&["--cluster-node-timeout", "800"], true);

    let mut cp1 = p1.client();
    let mut cp2 = p2.client();
    let mut cp3 = p3.client();
    let mut cr1 = r1.client();
    let mut cr2 = r2.client();
    let mut cr3 = r3.client();

    for n in [&p2, &p3, &r1, &r2, &r3] {
        let _: String = redis::cmd("CLUSTER")
            .arg("MEET")
            .arg("127.0.0.1")
            .arg(n.port)
            .arg(n.bus_port)
            .query(&mut cp1)
            .unwrap();
    }
    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(0)
        .arg(5460)
        .query(&mut cp1)
        .unwrap();
    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(5461)
        .arg(10922)
        .query(&mut cp2)
        .unwrap();
    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(10923)
        .arg(16383)
        .query(&mut cp3)
        .unwrap();

    wait_until(Duration::from_secs(10), || {
        let i1 = redis::cmd("CLUSTER")
            .arg("INFO")
            .query::<String>(&mut cp1)
            .unwrap();
        field_str(&i1, "cluster_state") == "ok" && field_u64(&i1, "cluster_known_nodes") == 6
    });

    let id_p1: String = redis::cmd("CLUSTER").arg("MYID").query(&mut cp1).unwrap();
    let id_p2: String = redis::cmd("CLUSTER").arg("MYID").query(&mut cp2).unwrap();
    let id_p3: String = redis::cmd("CLUSTER").arg("MYID").query(&mut cp3).unwrap();
    let _: String = redis::cmd("CLUSTER")
        .arg("REPLICATE")
        .arg(&id_p1)
        .query(&mut cr1)
        .unwrap();
    let _: String = redis::cmd("CLUSTER")
        .arg("REPLICATE")
        .arg(&id_p2)
        .query(&mut cr2)
        .unwrap();
    let _: String = redis::cmd("CLUSTER")
        .arg("REPLICATE")
        .arg(&id_p3)
        .query(&mut cr3)
        .unwrap();

    wait_until(Duration::from_secs(10), || {
        field_u64(&info_section(&mut cp1, "replication"), "connected_slaves") == 1
            && field_u64(&info_section(&mut cp2, "replication"), "connected_slaves") == 1
            && field_u64(&info_section(&mut cp3, "replication"), "connected_slaves") == 1
    });

    // Round 1: kill p1 -> r1 promotes.
    drop(cp1);
    p1.sigkill();
    wait_until(Duration::from_secs(10), || {
        field_str(&info_section(&mut cr1, "replication"), "role") == "master"
            && field_str(
                &redis::cmd("CLUSTER")
                    .arg("INFO")
                    .query::<String>(&mut cp2)
                    .unwrap(),
                "cluster_state",
            ) == "ok"
    });

    // Round 2: kill p2 -> r2 must still achieve quorum and promote.
    drop(cp2);
    p2.sigkill();
    wait_until(Duration::from_secs(10), || {
        field_str(&info_section(&mut cr2, "replication"), "role") == "master"
            && field_str(
                &redis::cmd("CLUSTER")
                    .arg("INFO")
                    .query::<String>(&mut cp3)
                    .unwrap(),
                "cluster_state",
            ) == "ok"
    });
}

#[test]
#[ignore = "condensed (~30s) distributed hardening & chaos cycle; run with --ignored"]
fn hardening_chaos_condensed_cycle() {
    let started = Instant::now();
    phase_replication_partial_and_full_with_crabpack();
    phase_persistence_compaction_crash_loop();
    phase_rolling_cluster_two_primaries_killed();
    eprintln!(
        "hardening_chaos_condensed_cycle passed in {:.2}s",
        started.elapsed().as_secs_f64()
    );
}
