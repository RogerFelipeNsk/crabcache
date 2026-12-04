//! Integration tests for Phase 5A: sandboxed Lua scripting (EVAL, EVALSHA, EVAL_RO, EVALSHA_RO, SCRIPT).

mod common;

use common::TestServer;
use redis::Commands;
use std::sync::{
    Arc, Barrier,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

fn temp_dir(label: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "crabcache-lua-{label}-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn redlock_safe_release_and_concurrency() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();

    let unlock_script = r#"
        if redis.call("GET", KEYS[1]) == ARGV[1] then
            return redis.call("DEL", KEYS[1])
        else
            return 0
        end
    "#;

    // Acquire lock with token A.
    let ok: Option<String> = redis::cmd("SET")
        .arg("lock:res1")
        .arg("token-A")
        .arg("NX")
        .arg("PX")
        .arg(10_000)
        .query(&mut con)
        .unwrap();
    assert_eq!(ok.as_deref(), Some("OK"));

    // Wrong token must NOT delete the lock.
    let res: i64 = redis::Script::new(unlock_script)
        .key("lock:res1")
        .arg("token-B")
        .invoke(&mut con)
        .unwrap();
    assert_eq!(res, 0);
    assert_eq!(con.get::<_, String>("lock:res1").unwrap(), "token-A");

    // Correct token atomically deletes the lock.
    let res: i64 = redis::Script::new(unlock_script)
        .key("lock:res1")
        .arg("token-A")
        .invoke(&mut con)
        .unwrap();
    assert_eq!(res, 1);
    assert_eq!(con.get::<_, Option<String>>("lock:res1").unwrap(), None);

    // Concurrent contention: 8 threads try to acquire + increment counter + safe release.
    let sha: String = redis::cmd("SCRIPT")
        .arg("LOAD")
        .arg(unlock_script)
        .query(&mut con)
        .unwrap();
    let srv = Arc::new(srv);
    let barrier = Arc::new(Barrier::new(8));
    let releases = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();

    for tid in 0..8 {
        let srv = Arc::clone(&srv);
        let barrier = Arc::clone(&barrier);
        let releases = Arc::clone(&releases);
        let sha = sha.clone();
        handles.push(std::thread::spawn(move || {
            let mut c = srv.client();
            let token = format!("worker-{tid}");
            barrier.wait();
            for iter in 0..25 {
                let tok = format!("{token}-{iter}");
                loop {
                    let got: Option<String> = redis::cmd("SET")
                        .arg("lock:shared")
                        .arg(&tok)
                        .arg("NX")
                        .arg("PX")
                        .arg(5_000)
                        .query(&mut c)
                        .unwrap();
                    if got.is_some() {
                        let _: i64 = c.incr("counter:protected", 1).unwrap();
                        let deleted: i64 = redis::cmd("EVALSHA")
                            .arg(&sha)
                            .arg(1)
                            .arg("lock:shared")
                            .arg(&tok)
                            .query(&mut c)
                            .unwrap();
                        assert_eq!(deleted, 1, "owner token must release its own lock");
                        releases.fetch_add(1, Ordering::Relaxed);
                        break;
                    }
                    std::thread::yield_now();
                }
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(releases.load(Ordering::Relaxed), 200);
    assert_eq!(con.get::<_, i64>("counter:protected").unwrap(), 200);
}

#[test]
fn atomic_rate_limiter_via_script_load_and_evalsha() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();

    let rate_limit_script = r#"
        local current = redis.call("INCR", KEYS[1])
        if current == 1 then
            redis.call("PEXPIRE", KEYS[1], ARGV[1])
        end
        local limit = tonumber(ARGV[2])
        if current > limit then
            return {0, current}
        end
        return {1, current}
    "#;

    let sha: String = redis::cmd("SCRIPT")
        .arg("LOAD")
        .arg(rate_limit_script)
        .query(&mut con)
        .unwrap();
    assert_eq!(sha.len(), 40);

    // SCRIPT EXISTS checks valid, uppercase, missing, and malformed SHAs.
    let exists: Vec<i64> = redis::cmd("SCRIPT")
        .arg("EXISTS")
        .arg(&sha)
        .arg(sha.to_ascii_uppercase())
        .arg("0".repeat(40))
        .arg("not-a-sha")
        .query(&mut con)
        .unwrap();
    assert_eq!(exists, vec![1, 1, 0, 0]);

    for expected in 1..=3 {
        let res: Vec<i64> = redis::cmd("EVALSHA")
            .arg(&sha)
            .arg(1)
            .arg("rl:user:42")
            .arg(60_000)
            .arg(3)
            .query(&mut con)
            .unwrap();
        assert_eq!(res, vec![1, expected]);
    }
    let blocked: Vec<i64> = redis::cmd("EVALSHA")
        .arg(&sha)
        .arg(1)
        .arg("rl:user:42")
        .arg(60_000)
        .arg(3)
        .query(&mut con)
        .unwrap();
    assert_eq!(blocked, vec![0, 4]);
    let pttl: i64 = redis::cmd("PTTL")
        .arg("rl:user:42")
        .query(&mut con)
        .unwrap();
    assert!(pttl > 0 && pttl <= 60_000);

    // SCRIPT FLUSH removes cached scripts and makes EVALSHA return -NOSCRIPT.
    let flushed: String = redis::cmd("SCRIPT").arg("FLUSH").query(&mut con).unwrap();
    assert_eq!(flushed, "OK");
    let exists_after: Vec<i64> = redis::cmd("SCRIPT")
        .arg("EXISTS")
        .arg(&sha)
        .query(&mut con)
        .unwrap();
    assert_eq!(exists_after, vec![0]);

    let mut raw = srv.raw();
    let reply = raw.cmd(&[b"EVALSHA", sha.as_bytes(), b"0"]);
    assert_eq!(reply, b"-NOSCRIPT No matching script. Please use EVAL.\r\n");
}

#[test]
fn type_conversions_errors_cjson_and_readonly_scripts() {
    let srv = TestServer::start(&[]);
    let mut raw = srv.raw();

    // nil and false -> RESP2 bulk null ($-1\r\n); true -> :1\r\n; float -> truncated i64.
    assert_eq!(raw.cmd(&[b"EVAL", b"return nil", b"0"]), b"$-1\r\n");
    assert_eq!(raw.cmd(&[b"EVAL", b"return false", b"0"]), b"$-1\r\n");
    assert_eq!(raw.cmd(&[b"EVAL", b"return true", b"0"]), b":1\r\n");
    assert_eq!(raw.cmd(&[b"EVAL", b"return 3.9", b"0"]), b":3\r\n");
    assert_eq!(raw.cmd(&[b"EVAL", b"return -3.9", b"0"]), b":-3\r\n");
    assert_eq!(
        raw.cmd(&[b"EVAL", b"return 'hello'", b"0"]),
        b"$5\r\nhello\r\n"
    );

    // status_reply and error_reply / {ok=...} and {err=...}.
    assert_eq!(
        raw.cmd(&[b"EVAL", b"return redis.status_reply('CUSTOM')", b"0"]),
        b"+CUSTOM\r\n"
    );
    assert_eq!(raw.cmd(&[b"EVAL", b"return {ok='OK2'}", b"0"]), b"+OK2\r\n");
    assert_eq!(
        raw.cmd(&[b"EVAL", b"return redis.error_reply('ERR custom')", b"0"]),
        b"-ERR custom\r\n"
    );
    assert_eq!(
        raw.cmd(&[b"EVAL", b"return {err='ERR tbl'}", b"0"]),
        b"-ERR tbl\r\n"
    );

    // Array table + KEYS/ARGV binary safety + redis.sha1hex + bit library.
    assert_eq!(
        raw.cmd(&[
            b"EVAL",
            b"return {KEYS[1], ARGV[1], false, 7, {1, 2}}",
            b"1",
            b"k\x001",
            b"a\x001",
        ]),
        b"*5\r\n$3\r\nk\x001\r\n$3\r\na\x001\r\n$-1\r\n:7\r\n*2\r\n:1\r\n:2\r\n"
    );
    assert_eq!(
        raw.cmd(&[b"EVAL", b"return redis.sha1hex('abc')", b"0"]),
        b"$40\r\na9993e364706816aba3e25717850c26c9cd0d89d\r\n"
    );
    assert_eq!(
        raw.cmd(&[b"EVAL", b"return bit.band(0xff, 0x0f)", b"0"]),
        b":15\r\n"
    );

    // cjson encode/decode/null.
    assert_eq!(
        raw.cmd(&[b"EVAL", b"return cjson.encode({})", b"0"]),
        b"$2\r\n{}\r\n"
    );
    assert_eq!(
        raw.cmd(&[b"EVAL", b"return cjson.encode({10, 20, 30})", b"0"]),
        b"$10\r\n[10,20,30]\r\n"
    );
    assert_eq!(
        raw.cmd(&[
            b"EVAL",
            b"local d = cjson.decode('{\"a\":42,\"b\":null,\"c\":[1,2]}'); return {d.a, d.b == cjson.null, d.c[2]}",
            b"0"
        ]),
        b"*3\r\n:42\r\n:1\r\n:2\r\n"
    );

    // redis.call vs redis.pcall on WRONGTYPE.
    assert_eq!(raw.cmd(&[b"HSET", b"h1", b"f", b"v"]), b":1\r\n");
    let call_err = raw.cmd(&[b"EVAL", b"return redis.call('INCR', 'h1')", b"0"]);
    assert!(
        call_err.starts_with(b"-WRONGTYPE "),
        "unexpected error: {}",
        String::from_utf8_lossy(&call_err)
    );
    let pcall_err = raw.cmd(&[b"EVAL", b"return redis.pcall('INCR', 'h1')", b"0"]);
    assert!(pcall_err.starts_with(b"-WRONGTYPE "));

    // EVAL_RO & EVALSHA_RO allow reads and block writes.
    assert_eq!(raw.cmd(&[b"SET", b"ro:k", b"val"]), b"+OK\r\n");
    let ro_script = b"return redis.call('GET', KEYS[1])";
    assert_eq!(
        raw.cmd(&[b"EVAL_RO", ro_script, b"1", b"ro:k"]),
        b"$3\r\nval\r\n"
    );
    let ro_sha: String = {
        let r = raw.cmd(&[b"SCRIPT", b"LOAD", ro_script]);
        assert!(r.starts_with(b"$40\r\n"));
        String::from_utf8(r[5..45].to_vec()).unwrap()
    };
    assert_eq!(
        raw.cmd(&[b"EVALSHA_RO", ro_sha.as_bytes(), b"1", b"ro:k"]),
        b"$3\r\nval\r\n"
    );

    let ro_write_err = raw.cmd(&[
        b"EVAL_RO",
        b"return redis.call('SET', 'ro:k', 'mutated')",
        b"0",
    ]);
    let msg = String::from_utf8_lossy(&ro_write_err);
    assert!(
        msg.contains("Write commands are not allowed from read-only scripts"),
        "got: {msg}"
    );
    assert_eq!(raw.cmd(&[b"GET", b"ro:k"]), b"$3\r\nval\r\n");

    // Global isolation between scripts.
    assert_eq!(
        raw.cmd(&[b"EVAL", b"leaked = 99; return leaked", b"0"]),
        b":99\r\n"
    );
    assert_eq!(
        raw.cmd(&[b"EVAL", b"return leaked == nil", b"0"]),
        b":1\r\n"
    );

    // RESP3 null handling (`HELLO 3` returns `_\r\n` for nil/false).
    let hello = raw.cmd(&[b"HELLO", b"3"]);
    assert!(hello.starts_with(b"%"));
    assert_eq!(raw.cmd(&[b"EVAL", b"return false", b"0"]), b"_\r\n");
    assert_eq!(
        raw.cmd(&[b"EVAL", b"return redis.call('GET', 'missing')", b"0"]),
        b"_\r\n"
    );

    // MULTI/EXEC containing EVAL works atomically.
    assert_eq!(raw.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(
        raw.cmd(&[b"EVAL", b"return redis.call('INCR', 'txn:k')", b"0"]),
        b"+QUEUED\r\n"
    );
    assert_eq!(
        raw.cmd(&[b"EVAL", b"return redis.call('GET', 'txn:k')", b"0"]),
        b"+QUEUED\r\n"
    );
    assert_eq!(raw.cmd(&[b"EXEC"]), b"*2\r\n:1\r\n$1\r\n1\r\n");
}

#[test]
fn sandbox_and_lua_time_limit_abort_without_hanging_server() {
    let srv = TestServer::start(&["--lua-time-limit", "50"]);
    let mut con = srv.client();

    // Dangerous libraries must not exist.
    let checks = [
        "return os == nil",
        "return io == nil",
        "return package == nil",
        "return debug == nil",
        "return dofile == nil",
        "return loadfile == nil",
        "return require == nil",
    ];
    for script in checks {
        let is_nil: i64 = redis::Script::new(script).invoke(&mut con).unwrap();
        assert_eq!(is_nil, 1, "failed sandbox check: {script}");
    }

    let err = redis::Script::new("return os.execute('echo pwned')")
        .invoke::<i64>(&mut con)
        .unwrap_err();
    assert!(err.to_string().contains("os"));

    // Infinite loop aborts within lua-time-limit.
    let start = Instant::now();
    let loop_err = redis::Script::new("while true do end")
        .invoke::<i64>(&mut con)
        .unwrap_err();
    assert!(
        loop_err.to_string().contains("lua-time-limit"),
        "expected timeout error, got: {loop_err}"
    );
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "infinite loop took too long: {:?}",
        start.elapsed()
    );

    // Even pcall-wrapped infinite loops cannot bypass lua-time-limit.
    let pcall_loop_err =
        redis::Script::new("while true do pcall(function() while true do end end) end")
            .invoke::<i64>(&mut con)
            .unwrap_err();
    assert!(pcall_loop_err.to_string().contains("lua-time-limit"));

    // Server stays healthy and responsive after aborted scripts.
    let pong: String = redis::cmd("PING").query(&mut con).unwrap();
    assert_eq!(pong, "PONG");
    let sum: i64 = redis::Script::new("return tonumber(ARGV[1]) + tonumber(ARGV[2])")
        .arg(10)
        .arg(32)
        .invoke(&mut con)
        .unwrap();
    assert_eq!(sum, 42);

    // CONFIG GET / SET lua-time-limit works dynamically.
    let cfg: Vec<String> = redis::cmd("CONFIG")
        .arg("GET")
        .arg("lua-time-limit")
        .query(&mut con)
        .unwrap();
    assert_eq!(cfg, vec!["lua-time-limit", "50"]);

    let set_ok: String = redis::cmd("CONFIG")
        .arg("SET")
        .arg("lua-time-limit")
        .arg("80")
        .query(&mut con)
        .unwrap();
    assert_eq!(set_ok, "OK");

    let cfg2: Vec<String> = redis::cmd("CONFIG")
        .arg("GET")
        .arg("lua-time-limit")
        .query(&mut con)
        .unwrap();
    assert_eq!(cfg2, vec!["lua-time-limit", "80"]);
}

#[test]
fn lua_mutations_survive_wal_restart() {
    let dir = temp_dir("wal");
    let dir_str = dir.to_str().unwrap().to_string();

    {
        let srv = TestServer::start(&[
            "--dir",
            &dir_str,
            "--appendonly",
            "true",
            "--appendfsync",
            "always",
        ]);
        let mut con = srv.client();

        let res: String = redis::Script::new(
            r#"
            redis.call("SET", KEYS[1], ARGV[1])
            redis.call("INCR", KEYS[2])
            redis.call("INCR", KEYS[2])
            redis.call("HSET", KEYS[3], "field", "val")
            redis.call("ZADD", KEYS[4], 10, "member1")
            return "done"
            "#,
        )
        .key("lua:str")
        .key("lua:cnt")
        .key("lua:hash")
        .key("lua:zset")
        .arg("persisted-value")
        .invoke(&mut con)
        .unwrap();
        assert_eq!(res, "done");
    }

    {
        let srv = TestServer::start(&[
            "--dir",
            &dir_str,
            "--appendonly",
            "true",
            "--appendfsync",
            "always",
        ]);
        let mut con = srv.client();

        assert_eq!(con.get::<_, String>("lua:str").unwrap(), "persisted-value");
        assert_eq!(con.get::<_, i64>("lua:cnt").unwrap(), 2);
        assert_eq!(
            con.hget::<_, _, String>("lua:hash", "field").unwrap(),
            "val"
        );
        let score: f64 = redis::cmd("ZSCORE")
            .arg("lua:zset")
            .arg("member1")
            .query(&mut con)
            .unwrap();
        assert_eq!(score, 10.0);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn entry_stays_16_bytes() {
    assert_eq!(std::mem::size_of::<crabcache::store::Entry>(), 16);
}

struct MultiThreadServer {
    addr: std::net::SocketAddr,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MultiThreadServer {
    fn start(extra_flags: &[&str]) -> Self {
        use clap::Parser;
        use crabcache::config::Config;
        use crabcache::server::Server;

        let mut argv = vec![
            "crabcache",
            "--port",
            "0",
            "--threads",
            "4",
            "--shards",
            "16",
            "--io-conns-per-thread",
            "1",
        ];
        argv.extend_from_slice(extra_flags);
        let config = Config::parse_from(argv);
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let server = Server::bind(config).await.expect("bind");
                addr_tx.send(server.local_addr().unwrap()).unwrap();
                server
                    .run(async {
                        let _ = stop_rx.await;
                    })
                    .await;
            });
        });
        let addr = addr_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("server start");
        Self {
            addr,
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

    fn raw(&self) -> common::Raw {
        common::Raw::connect(self.addr)
    }
}

impl Drop for MultiThreadServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[test]
fn concurrent_same_key_rmw_atomicity() {
    let srv = Arc::new(MultiThreadServer::start(&[]));
    let mut setup = srv.client();

    let rmw_script = r#"
        local cur = redis.call("GET", KEYS[1])
        local next = (cur and tonumber(cur) or 0) + 1
        redis.call("SET", KEYS[1], tostring(next))
        return next
    "#;
    let rmw_sha: String = redis::cmd("SCRIPT")
        .arg("LOAD")
        .arg(rmw_script)
        .query(&mut setup)
        .unwrap();

    // 16 concurrent clients doing non-atomic GET+SET+1 on the same key must serialize cleanly.
    const TASKS: usize = 16;
    const ITERS: usize = 100;
    let barrier = Arc::new(Barrier::new(TASKS));
    let mut handles = Vec::with_capacity(TASKS);
    for _ in 0..TASKS {
        let srv = Arc::clone(&srv);
        let barrier = Arc::clone(&barrier);
        let sha = rmw_sha.clone();
        handles.push(std::thread::spawn(move || {
            let mut c = srv.client();
            barrier.wait();
            for _ in 0..ITERS {
                let _: i64 = redis::cmd("EVALSHA")
                    .arg(&sha)
                    .arg(1)
                    .arg("rmw:shared")
                    .query(&mut c)
                    .unwrap();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(
        setup.get::<_, i64>("rmw:shared").unwrap(),
        (TASKS * ITERS) as i64
    );

    // Multi-key transfer in opposing key orders (KEYS={A,B} vs KEYS={B,A}) must never deadlock
    // and must preserve the total balance invariant.
    let _: () = setup.set("acct:a", 5_000).unwrap();
    let _: () = setup.set("acct:b", 5_000).unwrap();
    let transfer_script = r#"
        local from_v = tonumber(redis.call("GET", KEYS[1]))
        local to_v = tonumber(redis.call("GET", KEYS[2]))
        redis.call("SET", KEYS[1], tostring(from_v - 1))
        redis.call("SET", KEYS[2], tostring(to_v + 1))
        return from_v + to_v
    "#;
    let transfer_sha: String = redis::cmd("SCRIPT")
        .arg("LOAD")
        .arg(transfer_script)
        .query(&mut setup)
        .unwrap();

    let barrier = Arc::new(Barrier::new(TASKS));
    let mut handles = Vec::with_capacity(TASKS);
    for tid in 0..TASKS {
        let srv = Arc::clone(&srv);
        let barrier = Arc::clone(&barrier);
        let sha = transfer_sha.clone();
        handles.push(std::thread::spawn(move || {
            let mut c = srv.client();
            let (k1, k2) = if tid % 2 == 0 {
                ("acct:a", "acct:b")
            } else {
                ("acct:b", "acct:a")
            };
            barrier.wait();
            for _ in 0..50 {
                let sum: i64 = redis::cmd("EVALSHA")
                    .arg(&sha)
                    .arg(2)
                    .arg(k1)
                    .arg(k2)
                    .query(&mut c)
                    .unwrap();
                assert_eq!(sum, 10_000);
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let final_a: i64 = setup.get("acct:a").unwrap();
    let final_b: i64 = setup.get("acct:b").unwrap();
    assert_eq!(final_a + final_b, 10_000);
}

#[test]
fn parallel_distinct_keys_and_concurrent_script_flush() {
    let srv = Arc::new(MultiThreadServer::start(&[]));

    // Checks global isolation (leaked == nil) AND KEYS/ARGV table reuse (no stale elements).
    let script_one = r#"
        assert(leaked == nil, "global variable leaked across invocations")
        assert(KEYS[2] == nil, "stale KEYS[2] leaked")
        assert(ARGV[2] == nil, "stale ARGV[2] leaked")
        leaked = tonumber(ARGV[1])
        return redis.call("INCR", KEYS[1])
    "#;
    let script_two = r#"
        assert(leaked == nil, "global variable leaked across invocations")
        assert(#KEYS == 2, "expected 2 KEYS")
        assert(#ARGV == 3, "expected 3 ARGV")
        leaked = 999
        return redis.call("INCRBY", KEYS[1], tonumber(ARGV[1]) + tonumber(ARGV[2]) + tonumber(ARGV[3]))
    "#;

    let mut setup = srv.client();
    let sha1: String = redis::cmd("SCRIPT")
        .arg("LOAD")
        .arg(script_one)
        .query(&mut setup)
        .unwrap();
    let sha2: String = redis::cmd("SCRIPT")
        .arg("LOAD")
        .arg(script_two)
        .query(&mut setup)
        .unwrap();

    const WORKERS: usize = 8;
    const ITERS: usize = 80;
    let barrier = Arc::new(Barrier::new(WORKERS + 1));
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut handles = Vec::new();

    for tid in 0..WORKERS {
        let srv = Arc::clone(&srv);
        let barrier = Arc::clone(&barrier);
        let sha1 = sha1.clone();
        let sha2 = sha2.clone();
        handles.push(std::thread::spawn(move || {
            let mut c = srv.client();
            let k1 = format!("distinct:{tid}:primary");
            let k2 = format!("distinct:{tid}:secondary");
            barrier.wait();
            let mut expected = 0i64;
            for iter in 0..ITERS {
                if iter % 2 == 0 {
                    let res = redis::cmd("EVALSHA")
                        .arg(&sha1)
                        .arg(1)
                        .arg(&k1)
                        .arg(iter as i64)
                        .query::<i64>(&mut c);
                    let val = match res {
                        Ok(v) => v,
                        Err(e) if e.code() == Some("NOSCRIPT") => redis::cmd("EVAL")
                            .arg(script_one)
                            .arg(1)
                            .arg(&k1)
                            .arg(iter as i64)
                            .query::<i64>(&mut c)
                            .unwrap(),
                        Err(e) => panic!("unexpected EVALSHA error: {e}"),
                    };
                    expected += 1;
                    assert_eq!(val, expected);
                } else {
                    let res = redis::cmd("EVALSHA")
                        .arg(&sha2)
                        .arg(2)
                        .arg(&k1)
                        .arg(&k2)
                        .arg(1)
                        .arg(2)
                        .arg(3)
                        .query::<i64>(&mut c);
                    let val = match res {
                        Ok(v) => v,
                        Err(e) if e.code() == Some("NOSCRIPT") => redis::cmd("EVAL")
                            .arg(script_two)
                            .arg(2)
                            .arg(&k1)
                            .arg(&k2)
                            .arg(1)
                            .arg(2)
                            .arg(3)
                            .query::<i64>(&mut c)
                            .unwrap(),
                        Err(e) => panic!("unexpected EVALSHA error: {e}"),
                    };
                    expected += 6;
                    assert_eq!(val, expected);
                }
            }
            assert_eq!(c.get::<_, i64>(&k1).unwrap(), expected);
        }));
    }

    let flusher = {
        let srv = Arc::clone(&srv);
        let barrier = Arc::clone(&barrier);
        let done = Arc::clone(&done);
        std::thread::spawn(move || {
            let mut c = srv.client();
            barrier.wait();
            while !done.load(Ordering::Relaxed) {
                let ok: String = redis::cmd("SCRIPT").arg("FLUSH").query(&mut c).unwrap();
                assert_eq!(ok, "OK");
                std::thread::yield_now();
            }
        })
    };

    for h in handles {
        h.join().unwrap();
    }
    done.store(true, Ordering::Relaxed);
    flusher.join().unwrap();
}

#[test]
fn acl_isolation_eval_ro_and_timeout_under_pool() {
    // Also run a second independent server concurrently to verify engine_id VM isolation.
    let other_srv = MultiThreadServer::start(&["--lua-time-limit", "500"]);
    let srv = Arc::new(MultiThreadServer::start(&["--lua-time-limit", "40"]));

    {
        let mut other_c = other_srv.client();
        let v: i64 = redis::Script::new("return 777")
            .invoke(&mut other_c)
            .unwrap();
        assert_eq!(v, 777);
    }

    let mut admin = srv.raw();
    assert_eq!(
        admin.cmd(&[
            b"ACL",
            b"SETUSER",
            b"alice",
            b"on",
            b">passA",
            b"~alice:*",
            b"+@read",
            b"+@write",
            b"+@scripting",
        ]),
        b"+OK\r\n"
    );
    assert_eq!(
        admin.cmd(&[
            b"ACL",
            b"SETUSER",
            b"bob",
            b"on",
            b">passB",
            b"~bob:*",
            b"+@read",
            b"+@scripting",
            b"-@write",
        ]),
        b"+OK\r\n"
    );
    assert_eq!(admin.cmd(&[b"SET", b"bob:secret", b"42"]), b"+OK\r\n");

    let write_script = b"return redis.call('SET', KEYS[1], ARGV[1])";
    let read_script = b"return redis.call('GET', KEYS[1])";
    let cross_read = b"return redis.call('GET', 'bob:secret')";
    let loop_script = b"while true do end";

    let load_sha = |raw: &mut common::Raw, s: &[u8]| -> Vec<u8> {
        let r = raw.cmd(&[b"SCRIPT", b"LOAD", s]);
        assert!(r.starts_with(b"$40\r\n"), "bad sha reply: {r:?}");
        r[5..45].to_vec()
    };
    let write_sha = load_sha(&mut admin, write_script);
    let read_sha = load_sha(&mut admin, read_script);
    let cross_sha = load_sha(&mut admin, cross_read);
    let loop_sha = load_sha(&mut admin, loop_script);

    let barrier = Arc::new(Barrier::new(6));
    let mut handles = Vec::new();

    for tid in 0..4 {
        let srv = Arc::clone(&srv);
        let barrier = Arc::clone(&barrier);
        let write_sha = write_sha.clone();
        let read_sha = read_sha.clone();
        let cross_sha = cross_sha.clone();
        handles.push(std::thread::spawn(move || {
            let mut c = srv.raw();
            assert_eq!(c.cmd(&[b"AUTH", b"alice", b"passA"]), b"+OK\r\n");
            let key = format!("alice:k{tid}");
            barrier.wait();

            for round in 0..20 {
                let val = format!("v{round}");
                assert_eq!(
                    c.cmd(&[b"EVALSHA", &write_sha, b"1", key.as_bytes(), val.as_bytes(),]),
                    b"+OK\r\n"
                );
                let expected_bulk = format!("${}\r\n{}\r\n", val.len(), val);
                assert_eq!(
                    c.cmd(&[b"EVALSHA_RO", &read_sha, b"1", key.as_bytes()]),
                    expected_bulk.as_bytes()
                );

                // EVALSHA_RO must reject writes even for a user with +@write.
                let ro_err = c.cmd(&[b"EVALSHA_RO", &write_sha, b"1", key.as_bytes(), b"mutated"]);
                assert!(
                    String::from_utf8_lossy(&ro_err)
                        .contains("Write commands are not allowed from read-only scripts"),
                    "expected read-only error, got: {}",
                    String::from_utf8_lossy(&ro_err)
                );

                // Cross-tenant key access inside Lua must be rejected by ACL.
                let acl_err = c.cmd(&[b"EVALSHA", &cross_sha, b"0"]);
                let acl_msg = String::from_utf8_lossy(&acl_err);
                assert!(
                    acl_msg.contains("NOPERM"),
                    "expected NOPERM, got: {acl_msg}"
                );
                // Cross-tenant key declared in KEYS must also be rejected upfront by ACL.
                let direct_acl_err = c.cmd(&[b"EVALSHA", &read_sha, b"1", b"bob:secret"]);
                assert!(
                    direct_acl_err.starts_with(b"-NOPERM "),
                    "expected -NOPERM, got: {}",
                    String::from_utf8_lossy(&direct_acl_err)
                );
            }
        }));
    }

    // Bob has read-only ACL and cannot write via EVAL/EVALSHA.
    handles.push(std::thread::spawn({
        let srv = Arc::clone(&srv);
        let barrier = Arc::clone(&barrier);
        let write_sha = write_sha.clone();
        let read_sha = read_sha.clone();
        move || {
            let mut c = srv.raw();
            assert_eq!(c.cmd(&[b"AUTH", b"bob", b"passB"]), b"+OK\r\n");
            barrier.wait();
            assert_eq!(
                c.cmd(&[b"EVAL_RO", read_script, b"1", b"bob:secret"]),
                b"$2\r\n42\r\n"
            );
            assert_eq!(
                c.cmd(&[b"EVALSHA_RO", &read_sha, b"1", b"bob:secret"]),
                b"$2\r\n42\r\n"
            );
            let deny = c.cmd(&[b"EVALSHA", &write_sha, b"1", b"bob:secret", b"99"]);
            let deny_msg = String::from_utf8_lossy(&deny);
            assert!(
                deny_msg.contains("NOPERM"),
                "expected NOPERM, got: {deny_msg}"
            );
            assert_eq!(c.cmd(&[b"GET", b"bob:secret"]), b"$2\r\n42\r\n");
        }
    }));

    // Timeout enforcement under the VM pool.
    handles.push(std::thread::spawn({
        let srv = Arc::clone(&srv);
        let barrier = Arc::clone(&barrier);
        move || {
            let mut c = srv.raw();
            barrier.wait();
            let err = c.cmd(&[b"EVALSHA", &loop_sha, b"0"]);
            assert!(
                String::from_utf8_lossy(&err).contains("lua-time-limit"),
                "expected timeout, got: {}",
                String::from_utf8_lossy(&err)
            );
            assert_eq!(c.cmd(&[b"PING"]), b"+PONG\r\n");
        }
    }));

    for h in handles {
        h.join().unwrap();
    }

    // Other independent server instance remains completely unaffected.
    let mut other_c = other_srv.client();
    let v: i64 = redis::Script::new("return 777")
        .invoke(&mut other_c)
        .unwrap();
    assert_eq!(v, 777);
}
