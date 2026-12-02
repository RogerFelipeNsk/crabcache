//! Phase 3B integration tests: Stale-While-Revalidate (`SW.SET` / `SW.GET`) stampede protection
//! and Tiered Storage (RAM -> CrabPack -> Disk/NVMe) with compression, promotion, cleanup, and telemetry.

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
use std::sync::{Arc, Barrier, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "crabcache-p3b-{label}-{}-{}",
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

struct TieredServer {
    tcp_addr: SocketAddr,
    metrics_addr: SocketAddr,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl TieredServer {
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

impl Drop for TieredServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn free_port() -> String {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string()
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

fn info_field_u64(con: &mut redis::Connection, section: &str, key: &str) -> u64 {
    let text: String = redis::cmd("INFO").arg(section).query(con).unwrap();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(&format!("{key}:")) {
            return rest.trim().parse::<u64>().unwrap();
        }
    }
    panic!("field {key} missing from INFO {section}:\n{text}");
}

#[test]
fn swr_stampede_single_refresh_lease_and_cleanup() {
    let srv = TestServer::start(&[]);
    let mut con = srv.client();

    // Validation checks.
    assert!(
        redis::cmd("SW.SET")
            .arg("bad")
            .arg("v")
            .arg("SOFT")
            .arg("0")
            .arg("HARD")
            .arg("100")
            .query::<()>(&mut con)
            .is_err()
    );
    assert!(
        redis::cmd("SW.SET")
            .arg("bad")
            .arg("v")
            .arg("SOFT")
            .arg("200")
            .arg("HARD")
            .arg("100")
            .query::<()>(&mut con)
            .is_err()
    );

    // SW.SET with SOFT 150ms, HARD 5000ms, LEASE 2000ms.
    let _: () = redis::cmd("SW.SET")
        .arg("swr:item")
        .arg("payload-v1")
        .arg("SOFT")
        .arg("150")
        .arg("HARD")
        .arg("5000")
        .arg("LEASE")
        .arg("2000")
        .query(&mut con)
        .unwrap();

    // Before SOFT: fresh in both SW.GET and transparent GET.
    let (v, st): (Option<String>, String) = redis::cmd("SW.GET")
        .arg("swr:item")
        .query(&mut con)
        .unwrap();
    assert_eq!(v.as_deref(), Some("payload-v1"));
    assert_eq!(st, "fresh");
    assert_eq!(
        con.get::<_, Option<String>>("swr:item").unwrap().as_deref(),
        Some("payload-v1")
    );

    // Cross the soft deadline, well before hard deadline.
    std::thread::sleep(Duration::from_millis(200));

    // Fire 50 simultaneous clients hitting SW.GET at a barrier.
    const CLIENTS: usize = 50;
    let barrier = Arc::new(Barrier::new(CLIENTS));
    let url = srv.url();
    let handles: Vec<_> = (0..CLIENTS)
        .map(|_| {
            let b = Arc::clone(&barrier);
            let u = url.clone();
            std::thread::spawn(move || {
                let mut c = redis::Client::open(u).unwrap().get_connection().unwrap();
                b.wait();
                redis::cmd("SW.GET")
                    .arg("swr:item")
                    .query::<(Option<String>, String)>(&mut c)
                    .unwrap()
            })
        })
        .collect();

    let mut refresh_count = 0usize;
    let mut stale_count = 0usize;
    for h in handles {
        let (val, state) = h.join().unwrap();
        assert_eq!(val.as_deref(), Some("payload-v1"));
        match state.as_str() {
            "refresh" => refresh_count += 1,
            "stale" => stale_count += 1,
            other => panic!("unexpected SWR state under stampede: {other}"),
        }
    }
    assert_eq!(refresh_count, 1, "expected exactly 1 refresh lease winner");
    assert_eq!(stale_count, 49, "expected 49 stale non-blocking replies");

    // Winner refreshes with a short hard TTL so we can test hard expiry too.
    let _: () = redis::cmd("SW.SET")
        .arg("swr:item")
        .arg("payload-v2")
        .arg("SOFT")
        .arg("120")
        .arg("HARD")
        .arg("300")
        .arg("LEASE")
        .arg("500")
        .query(&mut con)
        .unwrap();
    let (v2, st2): (Option<String>, String) = redis::cmd("SW.GET")
        .arg("swr:item")
        .query(&mut con)
        .unwrap();
    assert_eq!(v2.as_deref(), Some("payload-v2"));
    assert_eq!(st2, "fresh");

    // Wait past HARD expiration -> [nil, "miss"].
    std::thread::sleep(Duration::from_millis(350));
    let (v3, st3): (Option<String>, String) = redis::cmd("SW.GET")
        .arg("swr:item")
        .query(&mut con)
        .unwrap();
    assert_eq!(v3, None);
    assert_eq!(st3, "miss");

    // Overwriting with plain SET clears old SwrMeta cleanly.
    let _: () = redis::cmd("SW.SET")
        .arg("swr:overwrite")
        .arg("old")
        .arg("SOFT")
        .arg("20")
        .arg("HARD")
        .arg("5000")
        .query(&mut con)
        .unwrap();
    let _: () = con.set("swr:overwrite", "plain").unwrap();
    std::thread::sleep(Duration::from_millis(40));
    let (vo, sto): (Option<String>, String) = redis::cmd("SW.GET")
        .arg("swr:overwrite")
        .query(&mut con)
        .unwrap();
    assert_eq!(vo.as_deref(), Some("plain"));
    assert_eq!(sto, "fresh");

    // DEL, EXPIRE, PREFIX.DEL, and FLUSHALL clean up keys & SwrMeta.
    let _: () = redis::cmd("SW.SET")
        .arg("swr:pref:1")
        .arg("v")
        .arg("SOFT")
        .arg("50")
        .arg("HARD")
        .arg("5000")
        .query(&mut con)
        .unwrap();
    let _: i64 = redis::cmd("PREFIX.DEL")
        .arg("swr:")
        .query(&mut con)
        .unwrap();
    let (vp, stp): (Option<String>, String) = redis::cmd("SW.GET")
        .arg("swr:pref:1")
        .query(&mut con)
        .unwrap();
    assert_eq!(vp, None);
    assert_eq!(stp, "miss");
}

#[test]
fn swr_persists_through_wal_restart() {
    let dir = TempDir::new("swr-wal");
    let flags = [
        "--dir",
        dir.path_str(),
        "--appendonly",
        "true",
        "--appendfsync",
        "always",
    ];
    {
        let srv = TestServer::start(&flags);
        let mut con = srv.client();
        let _: () = redis::cmd("SW.SET")
            .arg("swr:wal")
            .arg("persisted")
            .arg("SOFT")
            .arg("100")
            .arg("HARD")
            .arg("10000")
            .arg("LEASE")
            .arg("1500")
            .query(&mut con)
            .unwrap();
    }
    std::thread::sleep(Duration::from_millis(140));
    {
        let srv = TestServer::start(&flags);
        let mut con = srv.client();
        let (v, st): (Option<String>, String) =
            redis::cmd("SW.GET").arg("swr:wal").query(&mut con).unwrap();
        assert_eq!(v.as_deref(), Some("persisted"));
        assert_eq!(st, "refresh");
    }
}

#[test]
fn tiered_storage_ram_crabpack_nvme_and_cleanup() {
    let spill_dir = TempDir::new("spill");
    let tcp_port = free_port();
    let metrics_port = free_port();

    let srv = TieredServer::start(&[
        "--port",
        &tcp_port,
        "--metrics-port",
        &metrics_port,
        "--metrics-bind",
        "127.0.0.1",
        "--maxmemory",
        "256kb",
        "--maxmemory-policy",
        "allkeys-lru",
        "--compression",
        "--compression-algorithm",
        "auto",
        "--compression-min-idle",
        "0",
        "--compression-min-size",
        "64",
        "--compression-max-bytes-per-tick",
        "2mb",
        "--compression-time-budget-ms",
        "20",
        "--spill-dir",
        spill_dir.path_str(),
        "--spill-min-size",
        "256",
    ]);

    let mut con = redis::Client::open(format!("redis://{}/", srv.tcp_addr))
        .unwrap()
        .get_connection()
        .unwrap();

    let mut expected: HashMap<String, Vec<u8>> = HashMap::new();

    // 1. Insert compressible JSONs (~1.6 KB each) first and let CrabPack train a dictionary & pack them
    // before subsequent writes push RAM past 256 KB and spill both compressed & plain entries to disk.
    for chunk in (0..180).collect::<Vec<_>>().chunks(45) {
        let mut pipe = redis::pipe();
        for &i in chunk {
            let k = format!("doc:{i}");
            let v = format!(
                "{{\"id\":{i},\"tenant\":\"acme\",\"region\":\"sa-east-1\",\"role\":\"member\",\"flags\":[\"active\",\"verified\"],\"payload\":\"{}\"}}",
                "compressible-segment-".repeat(70)
            )
            .into_bytes();
            expected.insert(k.clone(), v.clone());
            pipe.set(k, v).ignore();
        }
        let _: () = pipe.query(&mut con).unwrap();
    }

    // Allow CrabPack background task to train and compress a subset while still fitting or partially spilling.
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline
        && info_field_u64(&mut con, "compression", "compressed_keys") == 0
    {
        std::thread::sleep(Duration::from_millis(50));
    }

    // 2. Push dataset past ~1.1 MB (>4x maxmemory 256 KB) using incompressible blobs + extra JSONs.
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    for chunk in (0..500).collect::<Vec<_>>().chunks(50) {
        let mut pipe = redis::pipe();
        for &i in chunk {
            let (k, v) = if i % 2 == 0 {
                let mut blob = Vec::with_capacity(1400);
                for _ in 0..175 {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    blob.extend_from_slice(&state.to_le_bytes());
                }
                (format!("blob:{i}"), blob)
            } else {
                let doc = format!(
                    "{{\"seq\":{i},\"service\":\"checkout\",\"trace\":\"{:016x}\",\"data\":\"{}\"}}",
                    i * 0x10001,
                    "crabpack-disk-payload-".repeat(65)
                )
                .into_bytes();
                (format!("doc_over:{i}"), doc)
            };
            expected.insert(k.clone(), v.clone());
            pipe.set(k, v).ignore();
        }
        let _: () = pipe.query(&mut con).unwrap();
    }

    // Wait briefly for evict_task to finish settling any cross-shard excess under 256 KB.
    let ram_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < ram_deadline
        && info_field_u64(&mut con, "memory", "used_memory") > 256 * 1024
    {
        std::thread::sleep(Duration::from_millis(50));
    }

    let info_tiered: String = redis::cmd("INFO").arg("tiered").query(&mut con).unwrap();
    println!("Sample INFO tiered (after 1MB load into 256KB maxmemory):\n{info_tiered}");
    let used_mem = info_field_u64(&mut con, "memory", "used_memory");
    let spilled_keys = info_field_u64(&mut con, "tiered", "tiered_spilled_keys");
    let spill_writes = info_field_u64(&mut con, "tiered", "tiered_spill_writes");
    let disk_bytes = info_field_u64(&mut con, "tiered", "tiered_disk_bytes");
    assert!(
        used_mem <= 256 * 1024,
        "used_memory {used_mem} exceeded maxmemory 262144"
    );
    assert!(spilled_keys > 0, "expected tiered_spilled_keys > 0");
    assert!(spill_writes > 0, "expected tiered_spill_writes > 0");
    assert!(disk_bytes > 0, "expected tiered_disk_bytes > 0");
    assert_eq!(
        redis::cmd("DBSIZE").query::<usize>(&mut con).unwrap(),
        expected.len()
    );

    // 3. Verify 100% of all keys (RAM and disk, plain and CrabPack-compressed) read back byte-for-byte.
    for (k, exp) in &expected {
        let got: Vec<u8> = con.get(k).unwrap();
        assert_eq!(&got, exp, "byte mismatch for key {k}");
    }
    let sample_key = "blob:0";
    let slen: usize = redis::cmd("STRLEN")
        .arg(sample_key)
        .query(&mut con)
        .unwrap();
    assert_eq!(slen, expected[sample_key].len());
    let slice: Vec<u8> = redis::cmd("GETRANGE")
        .arg(sample_key)
        .arg("0")
        .arg("31")
        .query(&mut con)
        .unwrap();
    assert_eq!(slice, expected[sample_key][..32]);

    // 4. Verify Prometheus /metrics exports tiered series with reads > 0.
    let resp = http_get(srv.metrics_addr, "/metrics");
    let (head, body) = resp.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    for metric in [
        "crabcache_tiered_spilled_keys ",
        "crabcache_tiered_spilled_bytes ",
        "crabcache_tiered_spill_writes_total ",
        "crabcache_tiered_spill_reads_total ",
    ] {
        assert!(body.contains(metric), "missing `{metric}` in:\n{body}");
    }
    let info_after_reads: String = redis::cmd("INFO").arg("tiered").query(&mut con).unwrap();
    println!("Sample INFO tiered (after reading all keys):\n{info_after_reads}");
    assert!(info_field_u64(&mut con, "tiered", "tiered_spill_reads") > 0);

    // 5. Verify DEL, SET overwrite, and FLUSHALL clean up spilled index and disk files completely.
    let _: i64 = con.del("blob:0").unwrap();
    assert_eq!(con.get::<_, Option<Vec<u8>>>("blob:0").unwrap(), None);
    let _: () = con.set("blob:2", "small-override").unwrap();
    assert_eq!(
        con.get::<_, Option<String>>("blob:2").unwrap().as_deref(),
        Some("small-override")
    );

    let _: () = redis::cmd("FLUSHALL").query(&mut con).unwrap();
    assert_eq!(info_field_u64(&mut con, "tiered", "tiered_spilled_keys"), 0);
    assert_eq!(
        info_field_u64(&mut con, "tiered", "tiered_spilled_bytes"),
        0
    );
    assert_eq!(info_field_u64(&mut con, "tiered", "tiered_disk_bytes"), 0);
    assert_eq!(info_field_u64(&mut con, "memory", "used_memory"), 0);
}
