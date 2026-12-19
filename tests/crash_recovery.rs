//! Crash recovery against the real binary: start `crabcache` with `--appendonly true`, kill it with
//! SIGKILL, restart it on the same directory and check what survived.
//!
//! What this can and cannot prove: SIGKILL kills the process but not the kernel, so every `write(2)`
//! that already returned is still in the page cache and survives. These tests therefore catch a reply
//! sent before the WAL write, a lost frame, a broken replay, a bad torn-tail or checksum path. They do
//! not catch a missing `fsync`: that needs a power cut (or a block-device fault injector), which a
//! user-space test cannot do.

#![cfg(unix)]

use redis::Commands;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_crabcache");
static SEQ: AtomicU64 = AtomicU64::new(0);

struct Dir(PathBuf);

impl Dir {
    fn new(label: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "crabcache-crash-{label}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn wal(&self) -> PathBuf {
        self.0.join("appendonly.wal")
    }

    fn snapshot(&self) -> PathBuf {
        self.0.join("dump.crab")
    }

    /// A copy of the directory, so one crashed state can be damaged several different ways.
    fn copy(&self, label: &str) -> Dir {
        let d = Dir::new(label);
        for e in fs::read_dir(&self.0).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_file() {
                fs::copy(e.path(), d.0.join(e.file_name())).unwrap();
            }
        }
        d
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A running `crabcache` process. Dropping it kills it, so a failed assertion never leaks a server.
struct Node {
    child: Child,
    addr: SocketAddr,
    log: PathBuf,
}

enum Boot {
    Up(Node),
    Failed { status: ExitStatus, log: String },
}

impl Node {
    fn spawn(dir: &Dir, fsync: &str) -> Boot {
        let port = free_port();
        let log = dir
            .path()
            .join(format!("server-{}.log", SEQ.fetch_add(1, Relaxed)));
        let out = fs::File::create(&log).unwrap();
        // The server logs through `tracing` to stdout and reports start-up failures there too.
        let child = Command::new(BIN)
            .args(["--bind", "127.0.0.1", "--port", &port.to_string()])
            .args(["--threads", "2", "--shards", "4"])
            .args(["--dir", dir.path().to_str().unwrap()])
            .args(["--appendonly", "true", "--appendfsync", fsync])
            .stdin(Stdio::null())
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .expect("spawn crabcache");
        let mut node = Node {
            child,
            addr: format!("127.0.0.1:{port}").parse().unwrap(),
            log,
        };
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = node.child.try_wait().unwrap() {
                let log = node.log_text();
                return Boot::Failed { status, log };
            }
            if TcpStream::connect_timeout(&node.addr, Duration::from_millis(100)).is_ok()
                && node.try_con().is_some()
            {
                return Boot::Up(node);
            }
            assert!(
                Instant::now() < deadline,
                "server did not come up in 15 s:\n{}",
                node.log_text()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Starts a server that must come up.
    fn start(dir: &Dir, fsync: &str) -> Node {
        match Self::spawn(dir, fsync) {
            Boot::Up(n) => n,
            Boot::Failed { status, log } => panic!("server exited at start ({status}):\n{log}"),
        }
    }

    fn try_con(&self) -> Option<redis::Connection> {
        let mut c = redis::Client::open(format!("redis://{}/", self.addr))
            .ok()?
            .get_connection()
            .ok()?;
        redis::cmd("PING").query::<String>(&mut c).ok()?;
        Some(c)
    }

    fn con(&self) -> redis::Connection {
        self.try_con().expect("connect")
    }

    fn log_text(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// SIGKILL, then reap. Returns the log written so far.
    fn kill9(mut self) -> String {
        self.child.kill().unwrap(); // SIGKILL on Unix
        self.child.wait().unwrap();
        self.log_text()
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn value_of(t: usize, i: usize) -> String {
    format!("value-{t}-{i}-{}", "x".repeat(64))
}

/// `threads` writers SET distinct keys in order until the connection dies. Returns, per thread, the
/// ack time of every acknowledged write (index = key number) once `kill` has run.
fn write_until_killed(
    node: &Node,
    threads: usize,
    prefix: &'static str,
    acked_floor: usize,
    kill: impl FnOnce(),
) -> Vec<Vec<Instant>> {
    let counters: Vec<Arc<AtomicUsize>> = (0..threads)
        .map(|_| Arc::new(AtomicUsize::new(0)))
        .collect();
    let start = Arc::new(Barrier::new(threads + 1));
    let mut handles = Vec::new();
    for (t, counter) in counters.iter().enumerate() {
        let mut con = node.con();
        let counter = counter.clone();
        let start = start.clone();
        handles.push(std::thread::spawn(move || {
            let mut acks = Vec::new();
            start.wait();
            for i in 0.. {
                let r: redis::RedisResult<String> = redis::cmd("SET")
                    .arg(format!("{prefix}:{t}:{i}"))
                    .arg(value_of(t, i))
                    .query(&mut con);
                match r {
                    Ok(s) if s == "OK" => {
                        acks.push(Instant::now());
                        counter.store(i + 1, Relaxed);
                    }
                    _ => break, // the server was killed
                }
            }
            acks
        }));
    }
    start.wait();
    let deadline = Instant::now() + Duration::from_secs(20);
    while counters.iter().map(|c| c.load(Relaxed)).sum::<usize>() < acked_floor {
        assert!(Instant::now() < deadline, "writers made no progress");
        std::thread::sleep(Duration::from_millis(5));
    }
    kill();
    handles.into_iter().map(|h| h.join().unwrap()).collect()
}

/// Number of keys `prefix:t:0..` present as an unbroken prefix, and whether any later key exists
/// (a hole would mean the log lost a frame in the middle).
fn surviving_prefix(con: &mut redis::Connection, prefix: &str, t: usize, acked: usize) -> usize {
    let mut present = 0;
    while present < acked {
        let v: Option<String> = con.get(format!("{prefix}:{t}:{present}")).unwrap();
        match v {
            Some(v) => assert_eq!(
                v,
                value_of(t, present),
                "corrupt value for {prefix}:{t}:{present}"
            ),
            None => break,
        }
        present += 1;
    }
    for i in present..acked {
        let v: Option<String> = con.get(format!("{prefix}:{t}:{i}")).unwrap();
        assert!(
            v.is_none(),
            "hole in the log: {prefix}:{t}:{present} is missing but {i} is present"
        );
    }
    present
}

// 1. appendfsync always: every write that got OK is there after SIGKILL.
#[test]
fn always_every_acknowledged_write_survives_sigkill() {
    let dir = Dir::new("always");
    let node = Node::start(&dir, "always");
    let acks = write_until_killed(&node, 4, "k", 400, || {
        std::thread::sleep(Duration::from_millis(150));
        node.child_pid_kill();
    });
    drop(node);
    let node = Node::start(&dir, "always");
    let mut con = node.con();
    let mut total = 0;
    for (t, a) in acks.iter().enumerate() {
        for i in 0..a.len() {
            let v: Option<String> = con.get(format!("k:{t}:{i}")).unwrap();
            assert_eq!(
                v.as_deref(),
                Some(value_of(t, i).as_str()),
                "acked write k:{t}:{i} lost"
            );
        }
        total += a.len();
    }
    assert!(total >= 400);
    println!("always: {total} acknowledged writes, 0 lost");
}

impl Node {
    /// SIGKILL without consuming the node, so writers can keep their handle while the kill lands.
    fn child_pid_kill(&self) {
        let pid = self.child.id() as i32;
        // SAFETY: plain kill(2) on our own child.
        let rc = unsafe { libc::kill(pid, libc::SIGKILL) };
        assert_eq!(rc, 0, "kill failed");
    }
}

// 2. appendfsync everysec: measure and bound the loss window.
#[test]
fn everysec_loss_is_bounded_by_the_fsync_window() {
    let dir = Dir::new("everysec");
    let node = Node::start(&dir, "everysec");
    let mut killed_at = None;
    let acks = write_until_killed(&node, 4, "e", 2000, || {
        std::thread::sleep(Duration::from_millis(1500));
        killed_at = Some(Instant::now());
        node.child_pid_kill();
    });
    let killed_at = killed_at.unwrap();
    drop(node);
    let node = Node::start(&dir, "everysec");
    let mut con = node.con();
    let mut acked_total = 0;
    let mut lost_total = 0;
    let mut worst_window = Duration::ZERO;
    for (t, a) in acks.iter().enumerate() {
        let present = surviving_prefix(&mut con, "e", t, a.len());
        acked_total += a.len();
        lost_total += a.len() - present;
        if present < a.len() {
            worst_window = worst_window.max(killed_at.saturating_duration_since(a[present]));
        }
    }
    println!(
        "everysec: acked {acked_total}, lost {lost_total}, oldest lost write was acked {} ms before the kill",
        worst_window.as_millis()
    );
    // The documented window is ~1 s. SIGKILL keeps the page cache, so the real loss here is usually 0;
    // the bound is what must hold.
    assert!(
        worst_window <= Duration::from_millis(1500),
        "lost a write acked {worst_window:?} before the kill (window is ~1 s)"
    );
}

fn fill(
    con: &mut redis::Connection,
    prefix: &str,
    n: usize,
    size: usize,
    expected: &mut BTreeMap<String, String>,
) {
    for chunk in (0..n).collect::<Vec<_>>().chunks(200) {
        let mut pipe = redis::pipe();
        for &i in chunk {
            let k = format!("{prefix}:{i}");
            let v = format!("{prefix}-{i}-{}", "z".repeat(size));
            pipe.cmd("SET").arg(&k).arg(&v).ignore();
            expected.insert(k, v);
        }
        let _: () = pipe.query(con).unwrap();
    }
}

fn assert_exactly(con: &mut redis::Connection, expected: &BTreeMap<String, String>) {
    let dbsize: usize = redis::cmd("DBSIZE").query(con).unwrap();
    assert_eq!(dbsize, expected.len(), "DBSIZE after recovery");
    for (k, v) in expected {
        let got: Option<String> = con.get(k).unwrap();
        assert_eq!(got.as_deref(), Some(v.as_str()), "key {k}");
    }
}

fn dir_has_snapshot_tmp(dir: &Path, marker: &str) -> bool {
    fs::read_dir(dir).unwrap().flatten().any(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        n.starts_with('.') && n.contains(marker) && n.ends_with(".tmp")
    })
}

// 3. SIGKILL while BGSAVE is writing its temp file: boot from the previous snapshot plus the WAL.
#[test]
fn sigkill_during_bgsave_recovers_from_previous_snapshot_and_wal() {
    let dir = Dir::new("bgsave");
    let node = Node::start(&dir, "always");
    let mut con = node.con();
    let mut expected = BTreeMap::new();
    fill(&mut con, "a", 500, 64, &mut expected);
    let _: String = redis::cmd("SAVE").query(&mut con).unwrap(); // snapshot v1
    assert!(dir.snapshot().exists());
    let v1 = fs::read(dir.snapshot()).unwrap();
    // After the snapshot: new keys, overwrites and deletes, all only in the WAL.
    fill(&mut con, "b", 500, 64, &mut expected);
    for i in 0..50 {
        let k = format!("a:{i}");
        let _: i64 = con.del(&k).unwrap();
        expected.remove(&k);
    }
    for i in 50..100 {
        let k = format!("a:{i}");
        let _: () = con.set(&k, "overwritten").unwrap();
        expected.insert(k, "overwritten".into());
    }
    // A big dataset so the snapshot writer is busy long enough to be caught. Loading it with an fsync per
    // command would take minutes, so it goes in under everysec; one `always` write afterwards is acknowledged
    // only after every earlier frame has been written and synced, which is what the checks below rely on.
    let _: () = redis::cmd("CONFIG")
        .arg("SET")
        .arg("appendfsync")
        .arg("everysec")
        .query(&mut con)
        .unwrap();
    fill(&mut con, "c", 20_000, 1024, &mut expected);
    let _: () = redis::cmd("CONFIG")
        .arg("SET")
        .arg("appendfsync")
        .arg("always")
        .query(&mut con)
        .unwrap();
    let _: () = con.set("barrier", "synced").unwrap();
    expected.insert("barrier".into(), "synced".into());

    let mut landed = false;
    let mut node = Some(node);
    for _attempt in 0..8 {
        let n = node.as_ref().unwrap();
        let mut con = n.con();
        let r: redis::RedisResult<String> = redis::cmd("BGSAVE").query(&mut con);
        if r.is_err() {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if dir_has_snapshot_tmp(dir.path(), "snap") {
                n.child_pid_kill();
                landed = true;
                break;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        if landed {
            break;
        }
        // BGSAVE finished before the temp file was seen; a fresh snapshot exists, try again.
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(landed, "never caught BGSAVE with its temp file on disk");
    let log = node.take().unwrap().kill9();
    assert!(!log.contains("panicked"), "{log}");
    let snapshot_after_kill = fs::read(dir.snapshot()).unwrap();
    println!(
        "bgsave: killed with a temp file present; dump.crab {} bytes (v1 was {} bytes, changed: {})",
        snapshot_after_kill.len(),
        v1.len(),
        snapshot_after_kill != v1
    );

    let node = Node::start(&dir, "always");
    let mut con = node.con();
    assert_exactly(&mut con, &expected);
}

fn wal_frame_starts(bytes: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos + 4 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        if pos + 4 + len > bytes.len() {
            break;
        }
        out.push((pos, 4 + len));
        pos += 4 + len;
    }
    out
}

fn torn_files(dir: &Dir) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("appendonly.wal.torn-"))
        })
        .collect();
    v.sort();
    v
}

// 4. A WAL cut in the middle of the last record: drop only that record, warn, and stay usable.
#[test]
fn torn_wal_tail_drops_only_the_partial_record_and_warns() {
    let dir = Dir::new("torn");
    let node = Node::start(&dir, "always");
    let mut con = node.con();
    const N: usize = 60;
    for i in 0..N {
        let _: () = con.set(format!("t:{i}"), value_of(0, i)).unwrap();
    }
    drop(con);
    node.kill9();
    let wal = fs::read(dir.wal()).unwrap();
    let frames = wal_frame_starts(&wal);
    assert_eq!(frames.len(), N, "one frame per SET");
    let (last_start, last_len) = *frames.last().unwrap();
    assert_eq!(last_start + last_len, wal.len());

    // Cut inside the length prefix, inside the epoch, mid-payload, and one byte short of the checksum.
    let cuts = [
        ("in the length prefix", last_start + 2),
        ("in the epoch", last_start + 4 + 3),
        ("mid payload", last_start + last_len / 2),
        ("one byte short", last_start + last_len - 1),
    ];
    for (what, cut) in cuts {
        let case = dir.copy("torn-case");
        let f = fs::OpenOptions::new().write(true).open(case.wal()).unwrap();
        f.set_len(cut as u64).unwrap();
        drop(f);

        let node = Node::start(&case, "always");
        let log = node.log_text();
        let mut con = node.con();
        for i in 0..N - 1 {
            let v: Option<String> = con.get(format!("t:{i}")).unwrap();
            assert_eq!(
                v.as_deref(),
                Some(value_of(0, i).as_str()),
                "cut {what}: t:{i}"
            );
        }
        let last: Option<String> = con.get(format!("t:{}", N - 1)).unwrap();
        assert!(
            last.is_none(),
            "cut {what}: the partial record must not be applied"
        );
        assert!(
            log.contains("WARN") && log.contains("torn tail"),
            "cut {what}: expected a WARN about the torn tail, log was:\n{log}"
        );

        // The removed bytes are kept, byte for byte, next to the WAL, and the log names the file.
        let saved = torn_files(&case);
        assert_eq!(
            saved.len(),
            1,
            "cut {what}: expected exactly one .torn file"
        );
        assert_eq!(
            fs::read(&saved[0]).unwrap(),
            wal[last_start..cut].to_vec(),
            "cut {what}: the .torn file must hold exactly the removed bytes"
        );
        assert!(
            log.contains(saved[0].file_name().unwrap().to_str().unwrap()),
            "cut {what}: the WARN must name the saved file:\n{log}"
        );
        assert_eq!(
            fs::metadata(case.wal()).unwrap().len() as usize,
            last_start,
            "cut {what}: WAL length after the cut"
        );

        // Two recoveries in a row: the second one has nothing left to cut.
        drop(con);
        node.kill9();
        let node = Node::start(&case, "always");
        assert_eq!(
            torn_files(&case),
            saved,
            "cut {what}: a second recovery must not cut or save anything"
        );
        assert_eq!(
            fs::metadata(case.wal()).unwrap().len() as usize,
            last_start,
            "cut {what}: second recovery changed the WAL"
        );
        let mut con = node.con();

        // The log must stay usable: a write after recovery must survive the next crash.
        let _: () = con.set("after-recovery", "ok").unwrap();
        drop(con);
        node.kill9();
        let node = Node::start(&case, "always");
        let mut con = node.con();
        let v: Option<String> = con.get("after-recovery").unwrap();
        assert_eq!(
            v.as_deref(),
            Some("ok"),
            "cut {what}: write after recovery was lost"
        );
        for i in 0..N - 1 {
            let v: Option<String> = con.get(format!("t:{i}")).unwrap();
            assert!(v.is_some(), "cut {what}: t:{i} lost after the second crash");
        }
    }
}

// 5. A flipped bit in the snapshot: refuse to start with a clear error, never panic, never touch the files.
#[test]
fn corrupt_snapshot_refuses_to_start_with_a_clear_error() {
    let dir = Dir::new("bitflip");
    let node = Node::start(&dir, "always");
    let mut con = node.con();
    for i in 0..200 {
        let _: () = con.set(format!("s:{i}"), value_of(1, i)).unwrap();
    }
    let _: String = redis::cmd("SAVE").query(&mut con).unwrap();
    drop(con);
    node.kill9();
    let snap = fs::read(dir.snapshot()).unwrap();
    let wal_before = fs::read(dir.wal()).ok();

    // Header, middle of the body, and the stored checksum itself.
    for (what, at) in [
        ("header", 3),
        ("body", snap.len() / 2),
        ("checksum", snap.len() - 1),
    ] {
        let case = dir.copy("bitflip-case");
        let mut bad = snap.clone();
        bad[at] ^= 0x01;
        fs::write(case.snapshot(), &bad).unwrap();
        match Node::spawn(&case, "always") {
            Boot::Up(_) => panic!("{what}: started on a corrupt snapshot"),
            Boot::Failed { status, log } => {
                assert!(!status.success(), "{what}: exit status {status}");
                assert!(!log.contains("panicked"), "{what}: panic in log:\n{log}");
                assert!(
                    log.contains("failed to start server")
                        && (log.contains("checksum") || log.contains("magic")),
                    "{what}: unclear error:\n{log}"
                );
            }
        }
        assert_eq!(
            fs::read(case.snapshot()).unwrap(),
            bad,
            "{what}: the snapshot was modified"
        );
        assert_eq!(
            fs::read(case.wal()).ok(),
            wal_before,
            "{what}: the WAL was modified"
        );
    }
}

// 4b. A complete frame whose checksum is wrong, with valid frames after it, is corruption, not a torn tail:
// boot fails, and nothing is cut or saved, so the valid frames behind it are not destroyed.
#[test]
fn corrupt_frame_in_the_middle_of_the_wal_fails_closed_and_cuts_nothing() {
    let dir = Dir::new("midflip");
    let node = Node::start(&dir, "always");
    let mut con = node.con();
    for i in 0..30 {
        let _: () = con.set(format!("m:{i}"), value_of(2, i)).unwrap();
    }
    drop(con);
    node.kill9();
    let wal = fs::read(dir.wal()).unwrap();
    let frames = wal_frame_starts(&wal);
    assert_eq!(frames.len(), 30);
    let (start, len) = frames[10];
    let mut bad = wal.clone();
    bad[start + len / 2] ^= 0x01; // a payload bit of frame 10; its length prefix stays intact
    fs::write(dir.wal(), &bad).unwrap();
    match Node::spawn(&dir, "always") {
        Boot::Up(_) => panic!("started on a WAL with a corrupt frame in the middle"),
        Boot::Failed { status, log } => {
            assert!(!status.success());
            assert!(!log.contains("panicked"), "{log}");
            assert!(
                log.contains("wal checksum mismatch"),
                "unclear error:\n{log}"
            );
        }
    }
    assert_eq!(
        fs::read(dir.wal()).unwrap(),
        bad,
        "the WAL must be left untouched"
    );
    assert!(torn_files(&dir).is_empty(), "nothing must be saved or cut");
}

// 4c. Known limit, pinned so a change is noticed: a flipped bit in the *length prefix* of a middle frame makes it
// claim more bytes than the file has, which is indistinguishable from a torn tail. The WAL is cut there, but the
// cut bytes (including the valid frames after it) are saved in the .torn file and the WARN names it.
#[test]
fn corrupt_length_prefix_in_the_middle_looks_like_a_torn_tail_and_is_saved() {
    let dir = Dir::new("lenflip");
    let node = Node::start(&dir, "always");
    let mut con = node.con();
    for i in 0..30 {
        let _: () = con.set(format!("l:{i}"), value_of(3, i)).unwrap();
    }
    drop(con);
    node.kill9();
    let wal = fs::read(dir.wal()).unwrap();
    let frames = wal_frame_starts(&wal);
    let (start, _) = frames[10];
    let mut bad = wal.clone();
    bad[start + 3] ^= 0x40; // top byte of the u32 length: now it claims ~1 GiB
    fs::write(dir.wal(), &bad).unwrap();
    let node = Node::start(&dir, "always");
    let log = node.log_text();
    let mut con = node.con();
    let present = (0..30)
        .filter(|i| {
            con.get::<_, Option<String>>(format!("l:{i}"))
                .unwrap()
                .is_some()
        })
        .count();
    assert_eq!(
        present, 10,
        "only the frames before the damaged one are replayed"
    );
    let saved = torn_files(&dir);
    assert_eq!(saved.len(), 1);
    assert_eq!(
        fs::read(&saved[0]).unwrap(),
        bad[start..].to_vec(),
        "frames 10..30 must be recoverable from the .torn file"
    );
    assert!(log.contains("torn tail"), "{log}");
}

/// FLUSHALL ASYNC, then SIGKILL: a snapshot and a WAL both still hold the old keys, and neither may bring them back.
fn flushall_async_then_sigkill(fsync: &str, settle: Duration) {
    let dir = Dir::new("flush-async");
    let node = Node::start(&dir, fsync);
    let mut con = node.con();
    for i in 0..300 {
        let _: () = con.set(format!("old:{i}"), value_of(5, i)).unwrap();
    }
    let _: i64 = con.hset("old:hash", "f", "v").unwrap();
    let _: i64 = con.rpush("old:list", vec!["a", "b", "c"]).unwrap();
    let _: String = redis::cmd("SAVE").query(&mut con).unwrap(); // the snapshot holds all of the above
    for i in 300..400 {
        let _: () = con.set(format!("old:{i}"), value_of(5, i)).unwrap();
    }
    let _: i64 = con.sadd("old:set", vec!["x", "y"]).unwrap(); // only in the WAL
    let reply: String = redis::cmd("FLUSHALL").arg("ASYNC").query(&mut con).unwrap();
    assert_eq!(reply, "OK");
    let _: () = con.set("after", "flush").unwrap();
    // `everysec` does not wait for the log before replying, so give the writer its second.
    std::thread::sleep(settle);
    drop(con);
    let log = node.kill9();
    assert!(!log.contains("panicked"), "{log}");

    let node = Node::start(&dir, fsync);
    let mut con = node.con();
    let dbsize: usize = redis::cmd("DBSIZE").query(&mut con).unwrap();
    assert_eq!(
        dbsize, 1,
        "only the key written after FLUSHALL ASYNC may exist"
    );
    let after: Option<String> = con.get("after").unwrap();
    assert_eq!(after.as_deref(), Some("flush"));
    for k in [
        "old:0", "old:299", "old:300", "old:399", "old:hash", "old:list", "old:set",
    ] {
        let n: i64 = con.exists(k).unwrap();
        assert_eq!(n, 0, "{k} came back after FLUSHALL ASYNC and SIGKILL");
    }
    // And a second crash right after the recovery keeps it that way.
    drop(con);
    node.kill9();
    let node = Node::start(&dir, fsync);
    let dbsize: usize = redis::cmd("DBSIZE").query(&mut node.con()).unwrap();
    assert_eq!(dbsize, 1);
}

// 7. FLUSHALL ASYNC followed by SIGKILL, with a snapshot plus WAL behind it.
#[test]
fn flushall_async_then_sigkill_does_not_resurrect_keys_everysec() {
    flushall_async_then_sigkill("everysec", Duration::from_millis(1300));
}

#[test]
fn flushall_async_then_sigkill_does_not_resurrect_keys_always() {
    flushall_async_then_sigkill("always", Duration::ZERO);
}

fn observe(con: &mut redis::Connection) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    fn put(m: &mut BTreeMap<String, String>, name: &str, v: redis::Value) {
        m.insert(name.to_string(), format!("{v:?}"));
    }
    let q = |con: &mut redis::Connection, args: &[&str]| -> redis::Value {
        let mut c = redis::cmd(args[0]);
        for a in &args[1..] {
            c.arg(*a);
        }
        c.query(con).unwrap()
    };
    put(&mut m, "str", q(con, &["GET", "str"]));
    put(&mut m, "counter", q(con, &["GET", "counter"]));
    put(&mut m, "hash", q(con, &["HGETALL", "hash"]));
    put(&mut m, "list", q(con, &["LRANGE", "list", "0", "-1"]));
    let mut members: Vec<String> = redis::cmd("SMEMBERS").arg("set").query(con).unwrap();
    members.sort();
    m.insert("set".to_string(), format!("{members:?}"));
    put(
        &mut m,
        "zset",
        q(con, &["ZRANGE", "zset", "0", "-1", "WITHSCORES"]),
    );
    put(&mut m, "stream", q(con, &["XRANGE", "stream", "-", "+"]));
    put(&mut m, "snap-only", q(con, &["GET", "snap-only"]));
    put(&mut m, "hash-ttl-type", q(con, &["TYPE", "hash-ttl"]));
    m
}

// 6. Every data type, with TTLs, across a snapshot plus WAL replay.
#[test]
fn all_types_and_ttls_survive_snapshot_and_wal_replay() {
    let dir = Dir::new("types");
    let node = Node::start(&dir, "always");
    let mut con = node.con();
    let c = |con: &mut redis::Connection, args: &[&str]| {
        let mut cmd = redis::cmd(args[0]);
        for a in &args[1..] {
            cmd.arg(*a);
        }
        let _: redis::Value = cmd.query(con).unwrap();
    };
    // Before the snapshot.
    c(&mut con, &["SET", "snap-only", "from-snapshot"]);
    c(&mut con, &["SET", "str", "v1"]);
    c(&mut con, &["RPUSH", "list", "a", "b", "c"]);
    c(&mut con, &["SADD", "set", "x", "y"]);
    let _: String = redis::cmd("SAVE").query(&mut con).unwrap();
    // After it: only in the WAL, including edits to what the snapshot holds.
    c(&mut con, &["SET", "str", "v2"]);
    c(&mut con, &["INCRBY", "counter", "41"]);
    c(&mut con, &["INCR", "counter"]);
    c(
        &mut con,
        &["HSET", "hash", "f1", "v1", "f2", "v2", "f3", "v3"],
    );
    c(&mut con, &["HDEL", "hash", "f2"]);
    c(&mut con, &["LPOP", "list"]);
    c(&mut con, &["RPUSH", "list", "d"]);
    c(&mut con, &["SADD", "set", "z"]);
    c(&mut con, &["SREM", "set", "x"]);
    c(
        &mut con,
        &["ZADD", "zset", "1", "one", "2", "two", "3", "three"],
    );
    c(&mut con, &["ZREM", "zset", "two"]);
    c(&mut con, &["XADD", "stream", "1-1", "f", "a"]);
    c(&mut con, &["XADD", "stream", "2-1", "f", "b"]);
    c(&mut con, &["XADD", "stream", "3-1", "f", "c"]);
    c(&mut con, &["XDEL", "stream", "2-1"]);
    c(&mut con, &["SET", "ttl-long", "keep", "EX", "3600"]);
    c(&mut con, &["HSET", "hash-ttl", "f", "v"]);
    c(&mut con, &["EXPIRE", "hash-ttl", "3600"]);
    c(&mut con, &["SET", "short", "gone-soon", "PX", "300"]);

    let before = observe(&mut con);
    let dbsize_before: usize = redis::cmd("DBSIZE").query(&mut con).unwrap();
    let long_before: i64 = redis::cmd("PTTL").arg("ttl-long").query(&mut con).unwrap();
    let hash_before: i64 = redis::cmd("PTTL").arg("hash-ttl").query(&mut con).unwrap();
    assert!(long_before > 3_590_000 && hash_before > 3_590_000);
    drop(con);
    let killed = Instant::now();
    node.kill9();
    // Let the short TTL run out while the server is down.
    std::thread::sleep(Duration::from_millis(500));

    let node = Node::start(&dir, "always");
    let mut con = node.con();
    let down = killed.elapsed().as_millis() as i64;
    let short: Option<String> = con.get("short").unwrap();
    assert!(
        short.is_none(),
        "the key whose TTL ran out during the downtime came back"
    );
    let dbsize_after: usize = redis::cmd("DBSIZE").query(&mut con).unwrap();
    assert_eq!(
        dbsize_after,
        dbsize_before - 1,
        "only the expired key may be gone"
    );
    assert_eq!(
        observe(&mut con),
        before,
        "state differs after crash recovery"
    );

    for (key, was) in [("ttl-long", long_before), ("hash-ttl", hash_before)] {
        let now: i64 = redis::cmd("PTTL").arg(key).query(&mut con).unwrap();
        assert!(
            now > 0 && now <= was && now >= was - down - 2000,
            "{key}: PTTL {now} ms after restart, was {was} ms before the kill ({down} ms down)"
        );
    }
    let _ = std::io::stdout().flush();
}
