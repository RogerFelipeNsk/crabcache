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
