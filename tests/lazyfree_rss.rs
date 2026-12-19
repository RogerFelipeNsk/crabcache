//! RSS after `FLUSHALL ASYNC` on the real binary. `used_memory` is zeroed at once; the resident set only
//! shrinks when the `crab-lazyfree` thread has freed the entries and the allocator has returned the pages, so this
//! measures the process from the outside (`ps`), one fresh process per mode.

#![cfg(unix)]

use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_crabcache");
const KEYS: usize = 1_000_000;

struct Proc(Child, u16);

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start() -> Proc {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let child = Command::new(BIN)
        .args([
            "--bind",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--threads",
            "2",
            "--shards",
            "16",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn crabcache");
    let p = Proc(child, port);
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Ok(mut c) = redis::Client::open(format!("redis://127.0.0.1:{port}/"))
            .unwrap()
            .get_connection()
            && redis::cmd("PING").query::<String>(&mut c).is_ok()
        {
            return p;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("server did not start");
}

fn rss_mb(p: &Proc) -> u64 {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &p.0.id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .unwrap()
        / 1024
}

fn used_memory(con: &mut redis::Connection) -> u64 {
    let info: String = redis::cmd("INFO").arg("memory").query(con).unwrap();
    info.lines()
        .find_map(|l| l.strip_prefix("used_memory:"))
        .and_then(|v| v.trim().parse().ok())
        .expect("used_memory")
}

fn run(mode: &str) -> (u64, u64, u64, u64, u64) {
    let p = start();
    let mut con = redis::Client::open(format!("redis://127.0.0.1:{}/", p.1))
        .unwrap()
        .get_connection()
        .unwrap();
    for start in (0..KEYS).step_by(20_000) {
        let mut pipe = redis::pipe();
        for i in start..start + 20_000 {
            pipe.cmd("SET")
                .arg(format!("bulk:{i:07}"))
                .arg(format!(
                    "value:{i:07}:payload-0123456789abcdef-0123456789abcdef"
                ))
                .ignore();
        }
        let _: () = pipe.query(&mut con).unwrap();
    }
    let rss_full = rss_mb(&p);
    let t = Instant::now();
    let _: () = redis::cmd("FLUSHALL").arg(mode).query(&mut con).unwrap();
    let cmd = t.elapsed();
    let used_right_after = used_memory(&mut con);
    let rss_right_after = rss_mb(&p);
    // Give the background free and the allocator time to hand pages back.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut rss_settled = rss_right_after;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
        rss_settled = rss_mb(&p);
        if rss_settled * 2 < rss_full {
            break;
        }
    }
    // mimalloc hands a page freed by another thread back to the OS only when its owning thread allocates again,
    // so an idle server may keep part of what the lazy-free thread released. Light traffic over many connections
    // reaches every I/O thread, which is what a live server sees.
    let rss_idle = rss_settled;
    let mut conns: Vec<redis::Connection> = (0..16)
        .map(|_| {
            redis::Client::open(format!("redis://127.0.0.1:{}/", p.1))
                .unwrap()
                .get_connection()
                .unwrap()
        })
        .collect();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut rss_traffic = rss_idle;
    while Instant::now() < deadline && rss_traffic * 2 >= rss_full {
        for (n, c) in conns.iter_mut().enumerate() {
            for j in 0..200 {
                let k = format!("touch:{n}:{j}");
                let _: () = redis::cmd("SET").arg(&k).arg("v").query(c).unwrap();
                let _: i64 = redis::cmd("DEL").arg(&k).query(c).unwrap();
            }
        }
        std::thread::sleep(Duration::from_millis(250));
        rss_traffic = rss_mb(&p);
    }
    eprintln!(
        "RSS {mode}: populated={rss_full} MB, cmd={:.2} ms, used_memory right after={used_right_after}, RSS right after={rss_right_after} MB, idle={rss_idle} MB, after light traffic={rss_traffic} MB",
        cmd.as_secs_f64() * 1e3
    );
    (
        rss_full,
        rss_right_after,
        rss_idle,
        used_right_after,
        rss_traffic,
    )
}

// The resident set depends on the allocator and on thread timing (it varied from 3 MB to 109 MB left of 109 MB
// across runs, in both modes), so RSS is printed as evidence and never asserted. What is deterministic is
// `used_memory`: zero as soon as the command returns. One test runs both modes so only one 1M-key server is alive
// at a time under nextest.
#[test]
fn flush_modes_zero_used_memory_at_once_and_report_rss() {
    for mode in ["ASYNC", "SYNC"] {
        let (_full, _right_after, _idle, used, _later) = run(mode);
        assert_eq!(
            used, 0,
            "FLUSHALL {mode}: used_memory must be zero when the command returns"
        );
    }
}
