//! Phase 6B replication tests: forkless `.crab` full sync (including CrabPack Zstd dicts & all
//! data types), continuous WAL streaming + `WAIT`, read-only enforcement + `REPLICAOF NO ONE`
//! failover, and circular-backlog partial resync.

mod common;

use common::{Raw, TestServer, session_json, wait_for_packed};
use redis::Commands;
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

fn info_repl(con: &mut redis::Connection) -> String {
    redis::cmd("INFO").arg("replication").query(con).unwrap()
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

#[test]
fn full_sync_forkless_crabpack_and_all_types_across_two_replicas() {
    let primary = TestServer::start(&[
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
    let mut p_con = primary.client();

    // Populate compressed CrabPack keys (Zstd dictionary-trained).
    const PACK_N: u64 = 1100;
    let mut expected_sessions = HashMap::new();
    let mut pipe = redis::pipe();
    for i in 0..PACK_N {
        let key = format!("sess:{i}");
        let val = session_json(i);
        expected_sessions.insert(key.clone(), val.clone());
        pipe.set(key, val).ignore();
    }
    let _: () = pipe.query(&mut p_con).unwrap();

    let mut raw_p = primary.raw();
    let packed = wait_for_packed(&mut raw_p, 800, Duration::from_secs(15));
    assert!(packed >= 800, "expected >= 800 packed keys, got {packed}");

    // Populate plain String, TTLs, Hash, ZSet, List, Set, Stream.
    let _: () = p_con.set("plain:str", b"hello-crabcache-repl").unwrap();
    let _: () = redis::cmd("SETEX")
        .arg("ttl:key")
        .arg(60)
        .arg("ephemeral-val")
        .query(&mut p_con)
        .unwrap();
    let _: () = redis::cmd("SETEX")
        .arg("persisted:key")
        .arg(60)
        .arg("stay-forever")
        .query(&mut p_con)
        .unwrap();
    let _: () = redis::cmd("PERSIST")
        .arg("persisted:key")
        .query(&mut p_con)
        .unwrap();

    let _: () = redis::cmd("HSET")
        .arg("hash:user")
        .arg("name")
        .arg("Alice")
        .arg("role")
        .arg("admin")
        .query(&mut p_con)
        .unwrap();
    let _: () = redis::cmd("ZADD")
        .arg("zset:board")
        .arg(10.5)
        .arg("p1")
        .arg(42.0)
        .arg("p2")
        .query(&mut p_con)
        .unwrap();
    let _: () = redis::cmd("RPUSH")
        .arg("list:jobs")
        .arg("j1")
        .arg("j2")
        .arg("j3")
        .query(&mut p_con)
        .unwrap();
    let _: () = redis::cmd("SADD")
        .arg("set:tags")
        .arg("rust")
        .arg("cache")
        .arg("forkless")
        .query(&mut p_con)
        .unwrap();
    let xid1: String = redis::cmd("XADD")
        .arg("stream:events")
        .arg("1000-1")
        .arg("evt")
        .arg("signup")
        .query(&mut p_con)
        .unwrap();
    let xid2: String = redis::cmd("XADD")
        .arg("stream:events")
        .arg("1000-2")
        .arg("evt")
        .arg("purchase")
        .query(&mut p_con)
        .unwrap();
    let _: () = redis::cmd("XGROUP")
        .arg("CREATE")
        .arg("stream:events")
        .arg("workers")
        .arg("0")
        .query(&mut p_con)
        .unwrap();

    // Start 2 replicas: replica1 via runtime REPLICAOF, replica2 via CLI --replicaof.
    let replica1 = TestServer::start(&[]);
    let replicaof_flag = format!("{}:{}", primary.addr.ip(), primary.addr.port());
    let replica2 = TestServer::start(&["--replicaof", &replicaof_flag]);

    let mut r1_con = replica1.client();
    let mut r2_con = replica2.client();

    let res: String = redis::cmd("REPLICAOF")
        .arg(primary.addr.ip().to_string())
        .arg(primary.addr.port())
        .query(&mut r1_con)
        .unwrap();
    assert_eq!(res, "OK");

    wait_until(Duration::from_secs(10), || {
        let p_info = info_repl(&mut p_con);
        let r1_info = info_repl(&mut r1_con);
        let r2_info = info_repl(&mut r2_con);
        field_u64(&p_info, "connected_slaves") == 2
            && field_str(&r1_info, "master_link_status") == "up"
            && field_str(&r2_info, "master_link_status") == "up"
    });

    let p_info = info_repl(&mut p_con);
    assert_eq!(field_str(&p_info, "role"), "master");
    assert_eq!(field_u64(&p_info, "connected_slaves"), 2);
    assert_eq!(field_u64(&p_info, "repl_backlog_active"), 1);
    assert_eq!(field_u64(&p_info, "repl_backlog_size"), 16 * 1024 * 1024);
    assert_eq!(field_str(&p_info, "master_replid").len(), 40);
    assert!(p_info.contains("slave0:ip="));
    assert!(p_info.contains("state=online"));
    assert!(p_info.contains("slave1:ip="));

    for r_con in [&mut r1_con, &mut r2_con] {
        let info = info_repl(r_con);
        assert_eq!(field_str(&info, "role"), "slave");
        assert_eq!(
            field_str(&info, "master_host"),
            primary.addr.ip().to_string()
        );
        assert_eq!(
            field_u64(&info, "master_port"),
            u64::from(primary.addr.port())
        );
        assert_eq!(field_str(&info, "master_link_status"), "up");
        assert_eq!(field_u64(&info, "slave_read_only"), 1);
    }

    // Verify byte-for-byte parity across all CrabPack compressed keys and all data types.
    for r_con in [&mut r1_con, &mut r2_con] {
        for i in (0..PACK_N).step_by(17) {
            let key = format!("sess:{i}");
            let got: Vec<u8> = r_con.get(&key).unwrap();
            assert_eq!(got, expected_sessions[&key], "mismatch for {key}");
        }
        let plain: Vec<u8> = r_con.get("plain:str").unwrap();
        assert_eq!(plain, b"hello-crabcache-repl");

        let ttl_val: Vec<u8> = r_con.get("ttl:key").unwrap();
        assert_eq!(ttl_val, b"ephemeral-val");
        let ttl: i64 = r_con.ttl("ttl:key").unwrap();
        assert!(ttl > 0 && ttl <= 60, "unexpected ttl {ttl}");

        let p_ttl: i64 = r_con.ttl("persisted:key").unwrap();
        assert_eq!(p_ttl, -1);

        let hash: BTreeMap<String, String> = r_con.hgetall("hash:user").unwrap();
        assert_eq!(
            hash,
            BTreeMap::from([
                ("name".into(), "Alice".into()),
                ("role".into(), "admin".into())
            ])
        );

        let zset: Vec<(String, f64)> = redis::cmd("ZRANGE")
            .arg("zset:board")
            .arg(0)
            .arg(-1)
            .arg("WITHSCORES")
            .query(r_con)
            .unwrap();
        assert_eq!(zset, vec![("p1".into(), 10.5), ("p2".into(), 42.0)]);

        let list: Vec<String> = r_con.lrange("list:jobs", 0, -1).unwrap();
        assert_eq!(list, vec!["j1", "j2", "j3"]);

        let mut set: Vec<String> = r_con.smembers("set:tags").unwrap();
        set.sort();
        assert_eq!(set, vec!["cache", "forkless", "rust"]);

        let xrange: Vec<(String, Vec<(String, String)>)> = redis::cmd("XRANGE")
            .arg("stream:events")
            .arg("-")
            .arg("+")
            .query(r_con)
            .unwrap();
        assert_eq!(
            xrange,
            vec![
                (xid1.clone(), vec![("evt".into(), "signup".into())]),
                (xid2.clone(), vec![("evt".into(), "purchase".into())]),
            ]
        );
    }
}

#[test]
fn continuous_streaming_concurrent_writes_and_wait() {
    let primary = TestServer::start(&[]);
    let target = format!("{}:{}", primary.addr.ip(), primary.addr.port());
    let replica1 = TestServer::start(&["--replicaof", &target]);
    let replica2 = TestServer::start(&["--replicaof", &target]);

    let mut p_con = primary.client();
    let mut r1_con = replica1.client();
    let mut r2_con = replica2.client();

    wait_until(Duration::from_secs(10), || {
        field_u64(&info_repl(&mut p_con), "connected_slaves") == 2
    });

    // Seed keys to test DEL and PREFIX.DEL over continuous streaming.
    let _: () = p_con.set("to_del", "gone").unwrap();
    let _: () = p_con.set("tenanta:1", "v1").unwrap();
    let _: () = p_con.set("tenanta:2", "v2").unwrap();
    let _: () = p_con.set("tenantb:1", "keep").unwrap();

    // Concurrent writers across multiple types.
    let p_url = primary.url();
    let mut handles = Vec::new();
    for worker in 0..4 {
        let url = p_url.clone();
        handles.push(std::thread::spawn(move || {
            let mut con = redis::Client::open(url).unwrap().get_connection().unwrap();
            for i in 0..50 {
                let k = format!("w:{worker}:{i}");
                let _: () = con.set(&k, format!("val-{worker}-{i}")).unwrap();
                let _: () = redis::cmd("HSET")
                    .arg(format!("hw:{worker}"))
                    .arg(format!("f{i}"))
                    .arg(format!("v{i}"))
                    .query(&mut con)
                    .unwrap();
                let _: () = redis::cmd("LPUSH")
                    .arg(format!("lw:{worker}"))
                    .arg(format!("item-{i}"))
                    .query(&mut con)
                    .unwrap();
                let _: String = redis::cmd("XADD")
                    .arg(format!("sw:{worker}"))
                    .arg("*")
                    .arg("seq")
                    .arg(i)
                    .query(&mut con)
                    .unwrap();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let _: i64 = p_con.del("to_del").unwrap();
    let _: i64 = redis::cmd("PREFIX.DEL")
        .arg("tenanta:")
        .query(&mut p_con)
        .unwrap();
    assert_eq!(p_con.get::<_, Option<String>>("tenanta:1").unwrap(), None);

    // WAIT 2 5000 must return 2 and guarantee both replicas are caught up.
    let acked: i64 = redis::cmd("WAIT")
        .arg(2)
        .arg(5000)
        .query(&mut p_con)
        .unwrap();
    assert_eq!(acked, 2, "expected WAIT 2 5000 to return 2");

    let p_off = field_u64(&info_repl(&mut p_con), "master_repl_offset");
    assert!(p_off > 0);

    for r_con in [&mut r1_con, &mut r2_con] {
        let r_off = field_u64(&info_repl(r_con), "master_repl_offset");
        assert_eq!(r_off, p_off);

        let gone: Option<String> = r_con.get("to_del").unwrap();
        assert_eq!(gone, None);
        let pdel1: Option<String> = r_con.get("tenanta:1").unwrap();
        let pdel2: Option<String> = r_con.get("tenanta:2").unwrap();
        let pkeep: Option<String> = r_con.get("tenantb:1").unwrap();
        assert_eq!(pdel1, None);
        assert_eq!(pdel2, None);
        assert_eq!(pkeep.as_deref(), Some("keep"));

        for worker in 0..4 {
            for i in [0, 25, 49] {
                let got: String = r_con.get(format!("w:{worker}:{i}")).unwrap();
                assert_eq!(got, format!("val-{worker}-{i}"));
                let hgot: String = r_con.hget(format!("hw:{worker}"), format!("f{i}")).unwrap();
                assert_eq!(hgot, format!("v{i}"));
            }
            let llen: i64 = r_con.llen(format!("lw:{worker}")).unwrap();
            assert_eq!(llen, 50);
            let xlen: i64 = redis::cmd("XLEN")
                .arg(format!("sw:{worker}"))
                .query(r_con)
                .unwrap();
            assert_eq!(xlen, 50);

            // Compare list order byte-for-byte with primary.
            let p_list: Vec<Vec<u8>> = p_con.lrange(format!("lw:{worker}"), 0, -1).unwrap();
            let r_list: Vec<Vec<u8>> = r_con.lrange(format!("lw:{worker}"), 0, -1).unwrap();
            assert_eq!(r_list, p_list);
        }
    }
}

#[test]
fn read_only_rejection_and_failover_with_replicaof_no_one() {
    let primary = TestServer::start(&[]);
    let target = format!("{}:{}", primary.addr.ip(), primary.addr.port());
    let replica = TestServer::start(&["--replicaof", &target]);

    let mut p_con = primary.client();
    let mut r_con = replica.client();

    let _: () = p_con.set("before_failover", "survives").unwrap();
    let _: () = redis::cmd("HSET")
        .arg("hash_keep")
        .arg("k")
        .arg("v")
        .query(&mut p_con)
        .unwrap();

    wait_until(Duration::from_secs(10), || {
        field_u64(&info_repl(&mut p_con), "connected_slaves") == 1
    });
    let acked: i64 = redis::cmd("WAIT")
        .arg(1)
        .arg(5000)
        .query(&mut p_con)
        .unwrap();
    assert_eq!(acked, 1);

    let old_master_id = field_str(&info_repl(&mut p_con), "master_replid").to_string();

    // Verify READONLY error on replica writes.
    let mut raw_r = replica.raw();
    let err_reply = raw_r.cmd(&[b"SET", b"should_fail", b"1"]);
    assert_eq!(
        err_reply,
        b"-READONLY You can't write against a read only replica.\r\n"
    );
    let del_err = raw_r.cmd(&[b"DEL", b"before_failover"]);
    assert_eq!(
        del_err,
        b"-READONLY You can't write against a read only replica.\r\n"
    );
    let eval_err = raw_r.cmd(&[b"EVAL", b"return 1", b"0"]);
    assert_eq!(
        eval_err,
        b"-READONLY You can't write against a read only replica.\r\n"
    );
    // Read-only Lua script is still permitted on replica.
    let eval_ro: i64 = redis::cmd("EVAL_RO")
        .arg("return 42")
        .arg(0)
        .query(&mut r_con)
        .unwrap();
    assert_eq!(eval_ro, 42);

    // Tear down the primary!
    drop(p_con);
    drop(primary);

    wait_until(Duration::from_secs(5), || {
        field_str(&info_repl(&mut r_con), "master_link_status") == "down"
    });

    // Promote replica via REPLICAOF NO ONE.
    let promo: String = redis::cmd("REPLICAOF")
        .arg("NO")
        .arg("ONE")
        .query(&mut r_con)
        .unwrap();
    assert_eq!(promo, "OK");

    let r_info = info_repl(&mut r_con);
    assert_eq!(field_str(&r_info, "role"), "master");
    let new_master_id = field_str(&r_info, "master_replid");
    assert_eq!(new_master_id.len(), 40);
    assert_ne!(new_master_id, old_master_id);

    // Immediately accepts writes and preserves all prior data.
    let _: () = r_con.set("after_failover", "accepted").unwrap();
    let kept: String = r_con.get("before_failover").unwrap();
    let hkept: String = r_con.hget("hash_keep", "k").unwrap();
    let new_val: String = r_con.get("after_failover").unwrap();
    assert_eq!(kept, "survives");
    assert_eq!(hkept, "v");
    assert_eq!(new_val, "accepted");
}

struct DropProxy {
    addr: SocketAddr,
    drop_active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl DropProxy {
    fn start(target: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let drop_active = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let drop_c = Arc::clone(&drop_active);
        let stop_c = Arc::clone(&stop);

        std::thread::spawn(move || {
            while !stop_c.load(Relaxed) {
                match listener.accept() {
                    Ok((client, _)) => {
                        let drop_conn = Arc::clone(&drop_c);
                        let stop_conn = Arc::clone(&stop_c);
                        std::thread::spawn(move || {
                            let Ok(upstream) = TcpStream::connect(target) else {
                                return;
                            };
                            let _ = client.set_nodelay(true);
                            let _ = upstream.set_nodelay(true);
                            let _ = client.set_read_timeout(Some(Duration::from_millis(50)));
                            let _ = upstream.set_read_timeout(Some(Duration::from_millis(50)));

                            let mut c_r = client.try_clone().unwrap();
                            let mut u_w = upstream.try_clone().unwrap();
                            let d1 = Arc::clone(&drop_conn);
                            let s1 = Arc::clone(&stop_conn);
                            let t1 = std::thread::spawn(move || {
                                let mut buf = [0u8; 8192];
                                while !s1.load(Relaxed) && !d1.load(Relaxed) {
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
                            while !stop_conn.load(Relaxed) && !drop_conn.load(Relaxed) {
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
            drop_active,
            stop,
        }
    }
}

impl Drop for DropProxy {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

#[test]
fn partial_resync_resumes_from_circular_backlog_without_full_sync() {
    let primary = TestServer::start(&["--repl-backlog-size", "1mb"]);
    let proxy = DropProxy::start(primary.addr);
    let proxy_target = format!("{}:{}", proxy.addr.ip(), proxy.addr.port());
    let replica = TestServer::start(&["--replicaof", &proxy_target]);

    let mut p_con = primary.client();
    let mut r_con = replica.client();

    let _: () = p_con.set("base:1", "initial").unwrap();
    wait_until(Duration::from_secs(10), || {
        field_u64(&info_repl(&mut p_con), "connected_slaves") == 1
            && field_u64(&info_repl(&mut p_con), "sync_full") == 1
    });
    let acked: i64 = redis::cmd("WAIT")
        .arg(1)
        .arg(5000)
        .query(&mut p_con)
        .unwrap();
    assert_eq!(acked, 1);

    let repl_id = field_str(&info_repl(&mut p_con), "master_replid").to_string();
    let off_before_drop = field_u64(&info_repl(&mut p_con), "master_repl_offset");

    // Break the link through the proxy and hold it broken while primary accepts writes.
    proxy.drop_active.store(true, Relaxed);
    wait_until(Duration::from_secs(5), || {
        field_u64(&info_repl(&mut p_con), "connected_slaves") == 0
            && field_str(&info_repl(&mut r_con), "master_link_status") == "down"
    });

    for i in 0..100 {
        let _: () = p_con
            .set(format!("missed:{i}"), format!("value-{i}"))
            .unwrap();
    }
    let off_after_writes = field_u64(&info_repl(&mut p_con), "master_repl_offset");
    assert!(off_after_writes > off_before_drop);

    // Allow proxy to forward again -> replica reconnects with REPLSYNC <repl_id> <off_before_drop>.
    proxy.drop_active.store(false, Relaxed);

    wait_until(Duration::from_secs(10), || {
        let info = info_repl(&mut p_con);
        field_u64(&info, "connected_slaves") == 1 && field_u64(&info, "sync_partial_ok") >= 1
    });

    let acked2: i64 = redis::cmd("WAIT")
        .arg(1)
        .arg(5000)
        .query(&mut p_con)
        .unwrap();
    assert_eq!(acked2, 1);

    let p_info = info_repl(&mut p_con);
    assert_eq!(
        field_u64(&p_info, "sync_full"),
        1,
        "partial resync must NOT trigger another full sync:\n{p_info}"
    );
    assert!(field_u64(&p_info, "sync_partial_ok") >= 1);

    for i in 0..100 {
        let got: String = r_con.get(format!("missed:{i}")).unwrap();
        assert_eq!(got, format!("value-{i}"));
    }
    assert_eq!(r_con.get::<_, String>("base:1").unwrap(), "initial");

    // Also verify raw REPLSYNC protocol directly: partial resync returns +CONTINUE.
    let mut raw = Raw::connect(primary.addr);
    let reply = raw.cmd(&[
        b"REPLSYNC",
        repl_id.as_bytes(),
        off_before_drop.to_string().as_bytes(),
    ]);
    let reply_str = String::from_utf8_lossy(&reply);
    assert!(
        reply_str.starts_with(&format!("+CONTINUE {repl_id} {off_before_drop}")),
        "expected +CONTINUE, got {reply_str}"
    );
}

#[test]
fn slaveof_alias_writable_replica_wait_timeout_and_backlog_overflow() {
    let primary = TestServer::start(&["--repl-backlog-size", "512"]);
    let replica = TestServer::start(&["--replica-read-only", "false"]);
    let mut p_con = primary.client();
    let mut r_con = replica.client();

    let res: String = redis::cmd("SLAVEOF")
        .arg(primary.addr.ip().to_string())
        .arg(primary.addr.port())
        .query(&mut r_con)
        .unwrap();
    assert_eq!(res, "OK");

    wait_until(Duration::from_secs(10), || {
        field_u64(&info_repl(&mut p_con), "connected_slaves") == 1
    });

    // WAIT 3 150 with only 1 replica connected must time out and return 1.
    let _: () = p_con.set("k0", "v0").unwrap();
    let synced: i64 = redis::cmd("WAIT")
        .arg(3)
        .arg(150)
        .query(&mut p_con)
        .unwrap();
    assert_eq!(synced, 1);

    // Writable replica when --replica-read-only false.
    let r_info = info_repl(&mut r_con);
    assert_eq!(field_u64(&r_info, "slave_read_only"), 0);
    let _: () = r_con.set("local_only", "ok").unwrap();
    assert_eq!(r_con.get::<_, String>("local_only").unwrap(), "ok");

    // Overflow the 512-byte backlog and verify stale offset triggers +FULLRESYNC.
    let repl_id = field_str(&info_repl(&mut p_con), "master_replid").to_string();
    let stale_off = field_u64(&info_repl(&mut p_con), "master_repl_offset");
    for i in 0..30 {
        let _: () = p_con.set(format!("big:{i}"), "x".repeat(64)).unwrap();
    }
    let mut raw = Raw::connect(primary.addr);
    let reply = raw.cmd(&[
        b"REPLSYNC",
        repl_id.as_bytes(),
        stale_off.to_string().as_bytes(),
    ]);
    let text = String::from_utf8_lossy(&reply);
    assert!(
        text.starts_with(&format!("+FULLRESYNC {repl_id} ")),
        "expected +FULLRESYNC on evicted offset, got {text}"
    );
}

#[test]
fn tls_and_masterauth_replication_roundtrip() {
    use clap::Parser;
    use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};

    let dir = std::env::temp_dir().join(format!(
        "crabcache-repl-tls-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();

    let mut ca_params = CertificateParams::new(vec!["CrabCache Repl CA".into()]).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();

    let srv_params = CertificateParams::new(vec!["127.0.0.1".into(), "localhost".into()]).unwrap();
    let srv_key = KeyPair::generate().unwrap();
    let srv_cert = srv_params.signed_by(&srv_key, &ca_cert, &ca_key).unwrap();

    let cli_params = CertificateParams::new(vec!["replica.crabcache.local".into()]).unwrap();
    let cli_key = KeyPair::generate().unwrap();
    let cli_cert = cli_params.signed_by(&cli_key, &ca_cert, &ca_key).unwrap();

    let ca_path = dir.join("ca.pem");
    let srv_cert_path = dir.join("srv.pem");
    let srv_key_path = dir.join("srv.key");
    let cli_cert_path = dir.join("cli.pem");
    let cli_key_path = dir.join("cli.key");
    std::fs::write(&ca_path, ca_cert.pem()).unwrap();
    std::fs::write(&srv_cert_path, srv_cert.pem()).unwrap();
    std::fs::write(&srv_key_path, srv_key.serialize_pem()).unwrap();
    std::fs::write(&cli_cert_path, cli_cert.pem()).unwrap();
    std::fs::write(&cli_key_path, cli_key.serialize_pem()).unwrap();

    // Enabling tls-replication without a CA file must fail cleanly during Shared::try_new.
    let bad_cfg = crabcache::config::Config::parse_from([
        "crabcache",
        "--port",
        "0",
        "--threads",
        "2",
        "--tls-replication",
        "true",
    ]);
    assert!(crabcache::commands::Shared::try_new(bad_cfg).is_err());

    let plain_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let tls_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();

    let primary_cfg = crabcache::config::Config::parse_from([
        "crabcache",
        "--port",
        &plain_port.to_string(),
        "--threads",
        "2",
        "--shards",
        "16",
        "--requirepass",
        "replpass",
        "--tls-port",
        &tls_port.to_string(),
        "--tls-cert-file",
        srv_cert_path.to_str().unwrap(),
        "--tls-key-file",
        srv_key_path.to_str().unwrap(),
        "--tls-ca-cert-file",
        ca_path.to_str().unwrap(),
    ]);
    let (p_addr_tx, p_addr_rx) = std::sync::mpsc::channel();
    let (p_stop_tx, p_stop_rx) = tokio::sync::oneshot::channel::<()>();
    let p_thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let server = crabcache::server::Server::bind(primary_cfg)
                .await
                .expect("bind primary");
            p_addr_tx
                .send((
                    server.tcp_local_addr().unwrap().unwrap(),
                    server.tls_local_addr().unwrap().unwrap(),
                ))
                .unwrap();
            server
                .run(async {
                    let _ = p_stop_rx.await;
                })
                .await;
        });
    });
    let (p_tcp_addr, p_tls_addr) = p_addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let mut p_con = redis::Client::open(format!("redis://:replpass@{p_tcp_addr}/"))
        .unwrap()
        .get_connection()
        .unwrap();
    let _: () = p_con.set("tls:before", "v1").unwrap();

    let replica = TestServer::start(&[
        "--masterauth",
        "replpass",
        "--tls-replication",
        "true",
        "--tls-ca-cert-file",
        ca_path.to_str().unwrap(),
        "--tls-cert-file",
        cli_cert_path.to_str().unwrap(),
        "--tls-key-file",
        cli_key_path.to_str().unwrap(),
        "--replicaof",
        &format!("127.0.0.1:{}", p_tls_addr.port()),
    ]);
    let mut r_con = replica.client();

    // Redacted masterauth & active tls-replication via CONFIG GET.
    let cfg_vals: Vec<String> = redis::cmd("CONFIG")
        .arg("GET")
        .arg("masterauth")
        .query(&mut r_con)
        .unwrap();
    assert_eq!(cfg_vals, vec!["masterauth", "********"]);
    let tls_vals: Vec<String> = redis::cmd("CONFIG")
        .arg("GET")
        .arg("tls-replication")
        .query(&mut r_con)
        .unwrap();
    assert_eq!(tls_vals, vec!["tls-replication", "yes"]);

    wait_until(Duration::from_secs(10), || {
        field_str(&info_repl(&mut r_con), "master_link_status") == "up"
    });
    assert_eq!(r_con.get::<_, String>("tls:before").unwrap(), "v1");

    // Live streamed mutation over mTLS replication link.
    let _: () = p_con.set("tls:streamed", "v2").unwrap();
    let acked: i64 = redis::cmd("WAIT")
        .arg(1)
        .arg(5000)
        .query(&mut p_con)
        .unwrap();
    assert_eq!(acked, 1);
    assert_eq!(r_con.get::<_, String>("tls:streamed").unwrap(), "v2");

    drop(p_con);
    drop(r_con);
    drop(replica);
    let _ = p_stop_tx.send(());
    let _ = p_thread.join();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_only_replica_rejects_migrate() {
    let primary = TestServer::start(&[]);
    let replica = TestServer::start(&["--replicaof", &primary.addr.to_string()]);
    let mut raw_r = replica.raw();

    let reply = raw_r.cmd(&[b"MIGRATE", b"127.0.0.1", b"6379", b"k1", b"0", b"1000"]);
    assert_eq!(
        reply,
        b"-READONLY You can't write against a read only replica.\r\n"
    );
}
