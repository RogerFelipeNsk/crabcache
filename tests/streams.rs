//! Integration tests for Phase 5B: Redis Streams, Consumer Groups, XREAD BLOCK, Persistence, and Lua.

mod common;

use common::TestServer;
use redis::Value;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

fn temp_dir(label: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "crabcache-streams-{label}-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn xadd_xlen_xrange_xrevrange_xdel_xtrim_and_wrongtype() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    let mut raw = srv.raw();

    // NOMKSTREAM on missing key returns nil and does not create stream.
    let nomk: Option<String> = redis::cmd("XADD")
        .arg("missing")
        .arg("NOMKSTREAM")
        .arg("*")
        .arg("f")
        .arg("v")
        .query(&mut con)
        .unwrap();
    assert_eq!(nomk, None);
    let t: String = redis::cmd("TYPE").arg("missing").query(&mut con).unwrap();
    assert_eq!(t, "none");

    // 0-0 and out-of-order errors.
    assert_eq!(
        raw.cmd(&[b"XADD", b"s1", b"0-0", b"a", b"1"]),
        b"-ERR The ID specified in XADD must be greater than 0-0\r\n"
    );
    let id1: String = redis::cmd("XADD")
        .arg("s1")
        .arg("100-0")
        .arg("a")
        .arg("1")
        .query(&mut con)
        .unwrap();
    assert_eq!(id1, "100-0");

    assert_eq!(
        raw.cmd(&[b"XADD", b"s1", b"100-0", b"a", b"2"]),
        b"-ERR The ID specified in XADD is equal or smaller than the target stream top item\r\n"
    );
    assert_eq!(
        raw.cmd(&[b"XADD", b"s1", b"99-9", b"a", b"2"]),
        b"-ERR The ID specified in XADD is equal or smaller than the target stream top item\r\n"
    );

    // TYPE and XLEN.
    let t: String = redis::cmd("TYPE").arg("s1").query(&mut con).unwrap();
    assert_eq!(t, "stream");
    let len: i64 = redis::cmd("XLEN").arg("s1").query(&mut con).unwrap();
    assert_eq!(len, 1);

    // Partial auto-seq and *.
    let id2: String = redis::cmd("XADD")
        .arg("s1")
        .arg("100-*")
        .arg("b")
        .arg("2")
        .query(&mut con)
        .unwrap();
    assert_eq!(id2, "100-1");

    let id3: String = redis::cmd("XADD")
        .arg("s1")
        .arg("*")
        .arg("c")
        .arg("3")
        .arg("d")
        .arg("4")
        .query(&mut con)
        .unwrap();
    let id4: String = redis::cmd("XADD")
        .arg("s1")
        .arg("*")
        .arg("e")
        .arg("5")
        .query(&mut con)
        .unwrap();
    assert_ne!(id3, id4);

    // XRANGE with -, +, partial ms, exclusive (, and COUNT.
    let partial: Vec<Value> = redis::cmd("XRANGE")
        .arg("s1")
        .arg("100")
        .arg("100")
        .query(&mut con)
        .unwrap();
    assert_eq!(partial.len(), 2);

    let excl: Vec<Value> = redis::cmd("XRANGE")
        .arg("s1")
        .arg("(100-0")
        .arg("+")
        .arg("COUNT")
        .arg(2)
        .query(&mut con)
        .unwrap();
    assert_eq!(excl.len(), 2);

    let rev: Vec<Value> = redis::cmd("XREVRANGE")
        .arg("s1")
        .arg("+")
        .arg("-")
        .arg("COUNT")
        .arg(2)
        .query(&mut con)
        .unwrap();
    assert_eq!(rev.len(), 2);

    // XDEL leaves stream intact even if emptied.
    let deleted: i64 = redis::cmd("XDEL")
        .arg("s1")
        .arg("100-0")
        .query(&mut con)
        .unwrap();
    assert_eq!(deleted, 1);
    assert_eq!(
        redis::cmd("XLEN").arg("s1").query::<i64>(&mut con).unwrap(),
        3
    );

    // XADD MAXLEN = 2 and XTRIM MAXLEN ~ 1 and XTRIM MAXLEN 0.
    let _: String = redis::cmd("XADD")
        .arg("s1")
        .arg("MAXLEN")
        .arg("=")
        .arg(2)
        .arg("*")
        .arg("x")
        .arg("9")
        .query(&mut con)
        .unwrap();
    assert_eq!(
        redis::cmd("XLEN").arg("s1").query::<i64>(&mut con).unwrap(),
        2
    );

    let trimmed: i64 = redis::cmd("XTRIM")
        .arg("s1")
        .arg("MAXLEN")
        .arg("~")
        .arg(1)
        .query(&mut con)
        .unwrap();
    assert!(trimmed >= 1);

    let _: i64 = redis::cmd("XTRIM")
        .arg("s1")
        .arg("MAXLEN")
        .arg(0)
        .query(&mut con)
        .unwrap();
    assert_eq!(
        redis::cmd("XLEN").arg("s1").query::<i64>(&mut con).unwrap(),
        0
    );
    assert_eq!(
        redis::cmd("TYPE")
            .arg("s1")
            .query::<String>(&mut con)
            .unwrap(),
        "stream"
    );

    // WRONGTYPE checks both ways.
    assert_eq!(raw.cmd(&[b"SET", b"strkey", b"hello"]), b"+OK\r\n");
    assert!(
        raw.cmd(&[b"XADD", b"strkey", b"*", b"a", b"1"])
            .starts_with(b"-WRONGTYPE ")
    );
    assert!(raw.cmd(&[b"XLEN", b"strkey"]).starts_with(b"-WRONGTYPE "));
    assert!(
        raw.cmd(&[b"XRANGE", b"strkey", b"-", b"+"])
            .starts_with(b"-WRONGTYPE ")
    );
    assert!(raw.cmd(&[b"GET", b"s1"]).starts_with(b"-WRONGTYPE "));

    // Memory accounting resets on FLUSHALL.
    let _: String = redis::cmd("XADD")
        .arg("s_mem")
        .arg("*")
        .arg("k")
        .arg("val")
        .query(&mut con)
        .unwrap();
    let mem_usage: Option<i64> = redis::cmd("MEMORY")
        .arg("USAGE")
        .arg("s_mem")
        .query(&mut con)
        .unwrap();
    assert!(mem_usage.unwrap_or(0) > 64);
    let _: () = redis::cmd("FLUSHALL").query(&mut con).unwrap();
    let info: String = redis::cmd("INFO").arg("memory").query(&mut con).unwrap();
    let used_line = info
        .lines()
        .find(|l| l.starts_with("used_memory:"))
        .unwrap();
    assert_eq!(used_line.trim(), "used_memory:0");
}

#[test]
fn xread_blocking_wakes_on_concurrent_xadd_and_times_out_with_nil() {
    let srv = Arc::new(TestServer::start(&[]));
    let mut con = srv.client();

    // Seed an entry so `$` resolves to `100-0`.
    let _: String = redis::cmd("XADD")
        .arg("blk_stream")
        .arg("100-0")
        .arg("seed")
        .arg("0")
        .query(&mut con)
        .unwrap();

    // Timeout returns nil in RESP2 (`*-1`) and RESP3 (`_`).
    let mut raw2 = srv.raw();
    let start = Instant::now();
    let rep2 = raw2.cmd(&[b"XREAD", b"BLOCK", b"40", b"STREAMS", b"blk_stream", b"$"]);
    assert_eq!(rep2, b"*-1\r\n");
    assert!(start.elapsed() >= Duration::from_millis(30));

    let mut raw3 = srv.raw();
    assert!(raw3.cmd(&[b"HELLO", b"3"]).starts_with(b"%"));
    let rep3 = raw3.cmd(&[b"XREAD", b"BLOCK", b"30", b"STREAMS", b"blk_stream", b"$"]);
    assert_eq!(rep3, b"_\r\n");

    // Concurrent wakeup: waiter blocks with `$` (2s timeout), producer adds after 50ms.
    let srv_bg = Arc::clone(&srv);
    let handle = thread::spawn(move || {
        let mut c = srv_bg.client();
        let t0 = Instant::now();
        let val: Value = redis::cmd("XREAD")
            .arg("BLOCK")
            .arg(2000)
            .arg("STREAMS")
            .arg("blk_stream")
            .arg("$")
            .query(&mut c)
            .unwrap();
        (val, t0.elapsed())
    });

    thread::sleep(Duration::from_millis(50));
    let added_id: String = redis::cmd("XADD")
        .arg("blk_stream")
        .arg("101-0")
        .arg("msg")
        .arg("wake")
        .query(&mut con)
        .unwrap();
    assert_eq!(added_id, "101-0");

    let (val, elapsed) = handle.join().unwrap();
    assert!(
        elapsed < Duration::from_millis(1000),
        "XREAD BLOCK took too long to wake: {elapsed:?}"
    );
    let rendered = format!("{val:?}");
    assert!(
        rendered.contains("101-0") && rendered.contains("wake"),
        "unexpected XREAD reply: {rendered}"
    );

    // RESP3 XREAD returns a map `%1`.
    let _: String = redis::cmd("XADD")
        .arg("r3s")
        .arg("1-0")
        .arg("f")
        .arg("v")
        .query(&mut con)
        .unwrap();
    let r3 = raw3.cmd(&[b"XREAD", b"STREAMS", b"r3s", b"0-0"]);
    assert!(
        r3.starts_with(b"%1\r\n$3\r\nr3s\r\n"),
        "expected RESP3 map reply, got: {}",
        String::from_utf8_lossy(&r3)
    );
}

#[test]
fn consumer_group_full_lifecycle_xpending_xclaim_xack_and_xinfo() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    let mut raw = srv.raw();

    // XGROUP CREATE ... MKSTREAM creates stream and group.
    let ok: String = redis::cmd("XGROUP")
        .arg("CREATE")
        .arg("jobs")
        .arg("workers")
        .arg("$")
        .arg("MKSTREAM")
        .query(&mut con)
        .unwrap();
    assert_eq!(ok, "OK");

    // Duplicate group returns BUSYGROUP.
    let busy = raw.cmd(&[b"XGROUP", b"CREATE", b"jobs", b"workers", b"0"]);
    assert!(busy.starts_with(b"-BUSYGROUP "));

    // Add two jobs.
    let id1: String = redis::cmd("XADD")
        .arg("jobs")
        .arg("200-0")
        .arg("task")
        .arg("one")
        .query(&mut con)
        .unwrap();
    let id2: String = redis::cmd("XADD")
        .arg("jobs")
        .arg("200-1")
        .arg("task")
        .arg("two")
        .query(&mut con)
        .unwrap();

    // Consumer A reads 1 entry with >.
    let read1: Value = redis::cmd("XREADGROUP")
        .arg("GROUP")
        .arg("workers")
        .arg("consumerA")
        .arg("COUNT")
        .arg(1)
        .arg("STREAMS")
        .arg("jobs")
        .arg(">")
        .query(&mut con)
        .unwrap();
    let s1 = format!("{read1:?}");
    assert!(s1.contains(&id1) && !s1.contains(&id2), "got: {s1}");

    // Consumer A reads second entry with NOACK -> not added to PEL.
    let read2: Value = redis::cmd("XREADGROUP")
        .arg("GROUP")
        .arg("workers")
        .arg("consumerA")
        .arg("NOACK")
        .arg("STREAMS")
        .arg("jobs")
        .arg(">")
        .query(&mut con)
        .unwrap();
    let s2 = format!("{read2:?}");
    assert!(s2.contains(&id2), "got: {s2}");

    // XPENDING summary: only 1 pending (id1, owned by consumerA).
    let pend: Value = redis::cmd("XPENDING")
        .arg("jobs")
        .arg("workers")
        .query(&mut con)
        .unwrap();
    let pend_s = format!("{pend:?}");
    assert!(
        pend_s.contains("int(1)") && pend_s.contains("200-0") && pend_s.contains("consumerA"),
        "unexpected XPENDING summary: {pend_s}"
    );

    // XPENDING range form.
    let pend_range: Vec<Value> = redis::cmd("XPENDING")
        .arg("jobs")
        .arg("workers")
        .arg("-")
        .arg("+")
        .arg(10)
        .arg("consumerA")
        .query(&mut con)
        .unwrap();
    assert_eq!(pend_range.len(), 1);

    // XCLAIM with high min-idle-time does not claim fresh entry.
    let not_claimed: Vec<Value> = redis::cmd("XCLAIM")
        .arg("jobs")
        .arg("workers")
        .arg("consumerB")
        .arg(60_000)
        .arg(&id1)
        .query(&mut con)
        .unwrap();
    assert!(not_claimed.is_empty());

    // Sleep 40ms, then consumerB claims id1 with min-idle-time 20ms.
    thread::sleep(Duration::from_millis(40));
    let claimed: Vec<Value> = redis::cmd("XCLAIM")
        .arg("jobs")
        .arg("workers")
        .arg("consumerB")
        .arg(20)
        .arg(&id1)
        .query(&mut con)
        .unwrap();
    assert_eq!(claimed.len(), 1);
    let cs = format!("{claimed:?}");
    assert!(cs.contains("200-0") && cs.contains("one"), "got: {cs}");

    // Verify XPENDING now attributes 200-0 to consumerB with delivery_count = 2.
    let pend_b: Vec<Value> = redis::cmd("XPENDING")
        .arg("jobs")
        .arg("workers")
        .arg("-")
        .arg("+")
        .arg(10)
        .arg("consumerB")
        .query(&mut con)
        .unwrap();
    assert_eq!(pend_b.len(), 1);
    assert!(format!("{pend_b:?}").contains("int(2)"));

    // XINFO STREAM and XINFO GROUPS before XACK.
    let xinfo_s: Value = redis::cmd("XINFO")
        .arg("STREAM")
        .arg("jobs")
        .query(&mut con)
        .unwrap();
    let xinfo_str = format!("{xinfo_s:?}");
    assert!(
        xinfo_str.contains("length") && xinfo_str.contains("200-1") && xinfo_str.contains("groups"),
        "unexpected XINFO STREAM: {xinfo_str}"
    );
    let xinfo_g: Vec<Value> = redis::cmd("XINFO")
        .arg("GROUPS")
        .arg("jobs")
        .query(&mut con)
        .unwrap();
    assert_eq!(xinfo_g.len(), 1);
    let xg_str = format!("{xinfo_g:?}");
    assert!(xg_str.contains("workers") && xg_str.contains("pending"));

    // XACK clears PEL.
    let acked: i64 = redis::cmd("XACK")
        .arg("jobs")
        .arg("workers")
        .arg(&id1)
        .query(&mut con)
        .unwrap();
    assert_eq!(acked, 1);

    let pend_after: Value = redis::cmd("XPENDING")
        .arg("jobs")
        .arg("workers")
        .query(&mut con)
        .unwrap();
    let pa_str = format!("{pend_after:?}");
    assert!(pa_str.contains("int(0)"), "expected 0 pending: {pa_str}");

    // DELCONSUMER and DESTROY.
    let del_c: i64 = redis::cmd("XGROUP")
        .arg("DELCONSUMER")
        .arg("jobs")
        .arg("workers")
        .arg("consumerB")
        .query(&mut con)
        .unwrap();
    assert_eq!(del_c, 0);
    let destroyed: i64 = redis::cmd("XGROUP")
        .arg("DESTROY")
        .arg("jobs")
        .arg("workers")
        .query(&mut con)
        .unwrap();
    assert_eq!(destroyed, 1);
}

#[test]
fn snapshot_and_wal_recovery_preserve_streams_groups_and_pel() {
    // Part 1: Snapshot (.crab) roundtrip.
    let snap_dir = temp_dir("snap");
    let snap_dir_str = snap_dir.to_str().unwrap().to_string();
    {
        let srv = TestServer::start(&["--dir", &snap_dir_str, "--save", "3600 1"]);
        let mut con = srv.client();

        let _: String = redis::cmd("XADD")
            .arg("events")
            .arg("500-0")
            .arg("ev")
            .arg("login")
            .query(&mut con)
            .unwrap();
        let _: String = redis::cmd("XADD")
            .arg("events")
            .arg("500-1")
            .arg("ev")
            .arg("purchase")
            .query(&mut con)
            .unwrap();
        let _: String = redis::cmd("XGROUP")
            .arg("CREATE")
            .arg("events")
            .arg("cg1")
            .arg("0")
            .query(&mut con)
            .unwrap();
        // Deliver only 500-0 so 500-0 is in PEL and 500-1 is still unread.
        let _: Value = redis::cmd("XREADGROUP")
            .arg("GROUP")
            .arg("cg1")
            .arg("c1")
            .arg("COUNT")
            .arg(1)
            .arg("STREAMS")
            .arg("events")
            .arg(">")
            .query(&mut con)
            .unwrap();
        // Also persist an empty stream created via MKSTREAM.
        let _: String = redis::cmd("XGROUP")
            .arg("CREATE")
            .arg("empty_s")
            .arg("g_empty")
            .arg("$")
            .arg("MKSTREAM")
            .query(&mut con)
            .unwrap();

        let save_ok: String = redis::cmd("SAVE").query(&mut con).unwrap();
        assert_eq!(save_ok, "OK");
    }

    {
        let srv = TestServer::start(&["--dir", &snap_dir_str, "--save", "3600 1"]);
        let mut con = srv.client();

        assert_eq!(
            redis::cmd("TYPE")
                .arg("events")
                .query::<String>(&mut con)
                .unwrap(),
            "stream"
        );
        assert_eq!(
            redis::cmd("XLEN")
                .arg("events")
                .query::<i64>(&mut con)
                .unwrap(),
            2
        );
        assert_eq!(
            redis::cmd("TYPE")
                .arg("empty_s")
                .query::<String>(&mut con)
                .unwrap(),
            "stream"
        );

        // PEL still holds 500-0 for c1.
        let pend: Value = redis::cmd("XPENDING")
            .arg("events")
            .arg("cg1")
            .query(&mut con)
            .unwrap();
        let ps = format!("{pend:?}");
        assert!(
            ps.contains("int(1)") && ps.contains("500-0") && ps.contains("c1"),
            "{ps}"
        );

        // Next XREADGROUP > yields 500-1 (last_delivered_id preserved).
        let next: Value = redis::cmd("XREADGROUP")
            .arg("GROUP")
            .arg("cg1")
            .arg("c2")
            .arg("STREAMS")
            .arg("events")
            .arg(">")
            .query(&mut con)
            .unwrap();
        let ns = format!("{next:?}");
        assert!(ns.contains("500-1") && !ns.contains("500-0"), "{ns}");
    }
    let _ = std::fs::remove_dir_all(&snap_dir);

    // Part 2: WAL crash recovery (no SAVE, plus torn tail bytes).
    let wal_dir = temp_dir("wal");
    let wal_dir_str = wal_dir.to_str().unwrap().to_string();
    {
        let srv = TestServer::start(&[
            "--dir",
            &wal_dir_str,
            "--appendonly",
            "true",
            "--appendfsync",
            "always",
        ]);
        let mut con = srv.client();

        let _: String = redis::cmd("XADD")
            .arg("orders")
            .arg("700-0")
            .arg("item")
            .arg("book")
            .query(&mut con)
            .unwrap();
        let _: String = redis::cmd("XADD")
            .arg("orders")
            .arg("700-1")
            .arg("item")
            .arg("pen")
            .query(&mut con)
            .unwrap();
        let _: String = redis::cmd("XADD")
            .arg("orders")
            .arg("700-2")
            .arg("item")
            .arg("lamp")
            .query(&mut con)
            .unwrap();
        let _: String = redis::cmd("XGROUP")
            .arg("CREATE")
            .arg("orders")
            .arg("billing")
            .arg("0")
            .query(&mut con)
            .unwrap();
        let _: Value = redis::cmd("XREADGROUP")
            .arg("GROUP")
            .arg("billing")
            .arg("worker1")
            .arg("COUNT")
            .arg(2)
            .arg("STREAMS")
            .arg("orders")
            .arg(">")
            .query(&mut con)
            .unwrap();
        // Claim 700-1 to worker2 and ack 700-0.
        let _: Value = redis::cmd("XCLAIM")
            .arg("orders")
            .arg("billing")
            .arg("worker2")
            .arg(0)
            .arg("700-1")
            .query(&mut con)
            .unwrap();
        let _: i64 = redis::cmd("XACK")
            .arg("orders")
            .arg("billing")
            .arg("700-0")
            .query(&mut con)
            .unwrap();
    }

    // Append garbage bytes to simulate a torn WAL tail on crash.
    let wal_path = wal_dir.join("appendonly.wal");
    {
        let mut f = OpenOptions::new().append(true).open(&wal_path).unwrap();
        f.write_all(&[0x10, 0x00, 0x00, 0x00, 0xAA, 0xBB]).unwrap();
        f.sync_all().unwrap();
    }
    let _ = OpenOptions::new()
        .read(true)
        .open(&wal_path)
        .and_then(|mut f| {
            let mut buf = Vec::new();
            f.seek(SeekFrom::Start(0))?;
            f.read_to_end(&mut buf)?;
            assert!(!buf.is_empty());
            Ok(())
        });

    {
        let srv = TestServer::start(&[
            "--dir",
            &wal_dir_str,
            "--appendonly",
            "true",
            "--appendfsync",
            "always",
        ]);
        let mut con = srv.client();

        assert_eq!(
            redis::cmd("XLEN")
                .arg("orders")
                .query::<i64>(&mut con)
                .unwrap(),
            3
        );
        // Only 700-1 should remain in PEL, owned by worker2 with delivery_count = 2.
        let pend: Vec<Value> = redis::cmd("XPENDING")
            .arg("orders")
            .arg("billing")
            .arg("-")
            .arg("+")
            .arg(10)
            .query(&mut con)
            .unwrap();
        assert_eq!(pend.len(), 1);
        let ps = format!("{pend:?}");
        assert!(
            ps.contains("700-1") && ps.contains("worker2") && ps.contains("int(2)"),
            "unexpected WAL-recovered PEL: {ps}"
        );

        // Next > returns 700-2.
        let next: Value = redis::cmd("XREADGROUP")
            .arg("GROUP")
            .arg("billing")
            .arg("worker1")
            .arg("STREAMS")
            .arg("orders")
            .arg(">")
            .query(&mut con)
            .unwrap();
        let ns = format!("{next:?}");
        assert!(ns.contains("700-2") && !ns.contains("700-1"), "{ns}");
    }
    let _ = std::fs::remove_dir_all(&wal_dir);

    // Part 3: BGSAVE forkless pre-image preserves stream state as of BGSAVE start.
    let bg_dir = temp_dir("bgsave");
    let bg_dir_str = bg_dir.to_str().unwrap().to_string();
    {
        let srv = TestServer::start(&["--dir", &bg_dir_str, "--save", "3600 1"]);
        let mut con = srv.client();
        for i in 1..=50u64 {
            let _: String = redis::cmd("XADD")
                .arg("bg_s")
                .arg(format!("{i}-0"))
                .arg("n")
                .arg(i)
                .query(&mut con)
                .unwrap();
        }
        let _: String = redis::cmd("XGROUP")
            .arg("CREATE")
            .arg("bg_s")
            .arg("bg_g")
            .arg("0")
            .query(&mut con)
            .unwrap();
        let started: String = redis::cmd("BGSAVE").query(&mut con).unwrap();
        assert_eq!(started, "Background saving started");
        // Mutate after BGSAVE starts; snapshot must keep pre-image.
        for i in 51..=60u64 {
            let _: String = redis::cmd("XADD")
                .arg("bg_s")
                .arg(format!("{i}-0"))
                .arg("n")
                .arg(i)
                .query(&mut con)
                .unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let info: String = redis::cmd("INFO")
                .arg("persistence")
                .query(&mut con)
                .unwrap();
            let in_prog = info
                .lines()
                .find_map(|l| l.strip_prefix("rdb_bgsave_in_progress:"))
                .unwrap_or("1")
                .trim();
            let status = info
                .lines()
                .find_map(|l| l.strip_prefix("rdb_last_bgsave_status:"))
                .unwrap_or("")
                .trim();
            let last_time: u64 = info
                .lines()
                .find_map(|l| l.strip_prefix("rdb_last_save_time:"))
                .unwrap_or("0")
                .trim()
                .parse()
                .unwrap_or(0);
            if in_prog == "0" && last_time > 0 && status == "ok" {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    {
        let srv = TestServer::start(&["--dir", &bg_dir_str, "--save", "3600 1"]);
        let mut con = srv.client();
        let len: i64 = redis::cmd("XLEN").arg("bg_s").query(&mut con).unwrap();
        assert!(
            (50..=60).contains(&len),
            "expected BGSAVE stream length in 50..=60, got {len}"
        );
        let groups: Vec<Value> = redis::cmd("XINFO")
            .arg("GROUPS")
            .arg("bg_s")
            .query(&mut con)
            .unwrap();
        assert_eq!(groups.len(), 1);
    }
    let _ = std::fs::remove_dir_all(&bg_dir);
}

#[test]
fn lua_write_command_checks_for_streams() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();
    let mut raw = srv.raw();

    // EVAL can write via XADD.
    let id: String = redis::cmd("EVAL")
        .arg(r#"return redis.call("XADD", KEYS[1], "*", "k", ARGV[1])"#)
        .arg(1)
        .arg("lua_s")
        .arg("v1")
        .query(&mut con)
        .unwrap();
    assert!(!id.is_empty());

    let _: String = redis::cmd("XGROUP")
        .arg("CREATE")
        .arg("lua_s")
        .arg("g1")
        .arg("0")
        .query(&mut con)
        .unwrap();

    // EVAL_RO allows XLEN and XRANGE.
    let len: i64 = redis::cmd("EVAL_RO")
        .arg(r#"return redis.call("XLEN", KEYS[1])"#)
        .arg(1)
        .arg("lua_s")
        .query(&mut con)
        .unwrap();
    assert_eq!(len, 1);

    // EVAL_RO rejects stream write commands.
    for cmd in [
        r#"return redis.call("XADD", KEYS[1], "*", "a", "b")"#,
        r#"return redis.call("XDEL", KEYS[1], "1-0")"#,
        r#"return redis.call("XTRIM", KEYS[1], "MAXLEN", "0")"#,
        r#"return redis.call("XGROUP", "DESTROY", KEYS[1], "g1")"#,
        r#"return redis.call("XACK", KEYS[1], "g1", "1-0")"#,
        r#"return redis.call("XCLAIM", KEYS[1], "g1", "c1", "0", "1-0")"#,
        r#"return redis.call("XREADGROUP", "GROUP", "g1", "c1", "STREAMS", KEYS[1], ">")"#,
    ] {
        let rep = raw.cmd(&[b"EVAL_RO", cmd.as_bytes(), b"1", b"lua_s"]);
        assert!(
            String::from_utf8_lossy(&rep).contains("Write commands are not allowed"),
            "expected read-only rejection for `{cmd}`, got: {}",
            String::from_utf8_lossy(&rep)
        );
    }
}
