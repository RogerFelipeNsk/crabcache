//! End-to-end tests for native rustls TLS/mTLS, HTTP `/metrics` + `/healthz`, and `--maxmemory-rss`.

mod common;

use clap::Parser;
use common::{Raw, TestServer};
use crabcache::config::Config;
use crabcache::server::Server;
use rcgen::{BasicConstraints, Certificate, CertificateParams, IsCa, KeyPair};
use redis::Commands;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::TlsConnector;

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "crabcache-p2b-{label}-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct CertBundle {
    dir: PathBuf,
    ca_path: PathBuf,
    server_cert_path: PathBuf,
    server_key_path: PathBuf,
    client_cert_path: PathBuf,
    client_key_path: PathBuf,
    rogue_cert_path: PathBuf,
    rogue_key_path: PathBuf,
}

impl Drop for CertBundle {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn make_ca() -> (Certificate, KeyPair) {
    let mut params = CertificateParams::new(vec!["CrabCache Test CA".into()]).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let key = KeyPair::generate().unwrap();
    let cert = params.self_signed(&key).unwrap();
    (cert, key)
}

fn make_leaf(sans: Vec<String>, ca: &Certificate, ca_key: &KeyPair) -> (Certificate, KeyPair) {
    let params = CertificateParams::new(sans).unwrap();
    let key = KeyPair::generate().unwrap();
    let cert = params.signed_by(&key, ca, ca_key).unwrap();
    (cert, key)
}

fn write_pem(dir: &Path, name: &str, pem: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, pem).unwrap();
    path
}

fn generate_certs(label: &str) -> CertBundle {
    let dir = temp_dir(label);
    let (ca_cert, ca_key) = make_ca();
    let (srv_cert, srv_key) = make_leaf(
        vec!["localhost".into(), "127.0.0.1".into()],
        &ca_cert,
        &ca_key,
    );
    let (cli_cert, cli_key) = make_leaf(vec!["client.crabcache.local".into()], &ca_cert, &ca_key);

    let (rogue_ca, rogue_ca_key) = make_ca();
    let (rogue_cert, rogue_key) = make_leaf(
        vec!["rogue.crabcache.local".into()],
        &rogue_ca,
        &rogue_ca_key,
    );

    CertBundle {
        ca_path: write_pem(&dir, "ca.pem", &ca_cert.pem()),
        server_cert_path: write_pem(&dir, "server.crt", &srv_cert.pem()),
        server_key_path: write_pem(&dir, "server.key", &srv_key.serialize_pem()),
        client_cert_path: write_pem(&dir, "client.crt", &cli_cert.pem()),
        client_key_path: write_pem(&dir, "client.key", &cli_key.serialize_pem()),
        rogue_cert_path: write_pem(&dir, "rogue.crt", &rogue_cert.pem()),
        rogue_key_path: write_pem(&dir, "rogue.key", &rogue_key.serialize_pem()),
        dir,
    }
}

struct RunningServer {
    tcp_addr: Option<SocketAddr>,
    tls_addr: Option<SocketAddr>,
    metrics_addr: Option<SocketAddr>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl RunningServer {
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
                    server.tcp_local_addr().and_then(Result::ok),
                    server.tls_local_addr().and_then(Result::ok),
                    server.metrics_local_addr().and_then(Result::ok),
                );
                tx.send(addrs).unwrap();
                server
                    .run(async {
                        let _ = stop_rx.await;
                    })
                    .await;
            });
        });
        let (tcp_addr, tls_addr, metrics_addr) = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("server start");
        Self {
            tcp_addr,
            tls_addr,
            metrics_addr,
            shutdown: Some(stop_tx),
            thread: Some(thread),
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The same *ring* provider the server uses (`src/tls.rs`); see there for why the deprecation is silenced.
#[allow(deprecated)]
fn ring_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn client_tls_config(ca_path: &Path, client_auth: Option<(&Path, &Path)>) -> ClientConfig {
    let mut roots = RootCertStore::empty();
    for item in CertificateDer::pem_file_iter(ca_path).unwrap() {
        roots.add(item.unwrap()).unwrap();
    }
    let builder = ClientConfig::builder_with_provider(ring_provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots);
    if let Some((cert_path, key_path)) = client_auth {
        let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_path)
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let key = PrivateKeyDer::from_pem_file(key_path).unwrap();
        builder.with_client_auth_cert(certs, key).unwrap()
    } else {
        builder.with_no_client_auth()
    }
}

fn tls_roundtrip(
    addr: SocketAddr,
    cfg: ClientConfig,
    commands: &[&[&[u8]]],
) -> Result<Vec<Vec<u8>>, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let connector = TlsConnector::from(Arc::new(cfg));
        let tcp = tokio::net::TcpStream::connect(addr)
            .await
            .map_err(|e| format!("tcp connect: {e}"))?;
        let domain = ServerName::try_from("localhost").unwrap();
        let mut tls = connector
            .connect(domain, tcp)
            .await
            .map_err(|e| format!("tls connect: {e}"))?;
        let mut replies = Vec::with_capacity(commands.len());
        let mut buf = Vec::new();
        for args in commands {
            let wire = Raw::encode(args);
            tls.write_all(&wire)
                .await
                .map_err(|e| format!("tls write: {e}"))?;
            tls.flush().await.map_err(|e| format!("tls flush: {e}"))?;
            loop {
                if let Some(len) = common::reply_len(&buf, 0) {
                    replies.push(buf.drain(..len).collect());
                    break;
                }
                let mut chunk = [0u8; 4096];
                let n = tls
                    .read(&mut chunk)
                    .await
                    .map_err(|e| format!("tls read: {e}"))?;
                if n == 0 {
                    return Err("tls eof before reply".into());
                }
                buf.extend_from_slice(&chunk[..n]);
            }
        }
        Ok(replies)
    })
}

fn http_request(addr: SocketAddr, raw_req: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.write_all(raw_req.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).unwrap();
    resp
}

#[test]
fn tls_startup_validation_rejects_missing_or_invalid_pem() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let port = free_port().to_string();

    // Missing cert/key files when --tls-port > 0
    let cfg = Config::parse_from(["crabcache", "--port", "0", "--tls-port", &port]);
    let err = rt.block_on(Server::bind(cfg)).err().expect("must fail");
    assert!(err.to_string().contains("tls-cert-file"), "{err}");

    let dir = temp_dir("bad-pem");
    let bad_cert = write_pem(&dir, "bad.crt", "not a pem certificate");
    let bad_key = write_pem(&dir, "bad.key", "not a pem key");
    let cfg = Config::parse_from([
        "crabcache",
        "--port",
        "0",
        "--tls-port",
        &port,
        "--tls-cert-file",
        bad_cert.to_str().unwrap(),
        "--tls-key-file",
        bad_key.to_str().unwrap(),
    ]);
    let err = rt.block_on(Server::bind(cfg)).err().expect("must fail");
    assert!(err.to_string().contains("PEM"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tls_end_to_end_tcp_and_tls_only() {
    let certs = generate_certs("tls-e2e");
    let tls_port = free_port().to_string();
    let srv = RunningServer::start(&[
        "--port",
        "0",
        "--tls-port",
        &tls_port,
        "--tls-cert-file",
        certs.server_cert_path.to_str().unwrap(),
        "--tls-key-file",
        certs.server_key_path.to_str().unwrap(),
    ]);
    assert_eq!(
        srv.tcp_addr, None,
        "--port 0 with --tls-port > 0 is TLS-only"
    );
    let tls_addr = srv.tls_addr.expect("tls listener bound");

    let cfg = client_tls_config(&certs.ca_path, None);
    let replies = tls_roundtrip(
        tls_addr,
        cfg,
        &[
            &[b"PING"],
            &[b"SET", b"tls:k", b"hello"],
            &[b"GET", b"tls:k"],
            &[b"HSET", b"tls:h", b"f1", b"v1"],
            &[b"HGET", b"tls:h", b"f1"],
            &[b"ZADD", b"tls:z", b"1.5", b"m1"],
            &[b"ZSCORE", b"tls:z", b"m1"],
        ],
    )
    .unwrap();
    assert_eq!(
        replies,
        vec![
            b"+PONG\r\n".to_vec(),
            b"+OK\r\n".to_vec(),
            b"$5\r\nhello\r\n".to_vec(),
            b":1\r\n".to_vec(),
            b"$2\r\nv1\r\n".to_vec(),
            b":1\r\n".to_vec(),
            b"$3\r\n1.5\r\n".to_vec(),
        ]
    );
    drop(srv);

    // Dual-stack: both plain TCP and TLS running simultaneously.
    let tcp_port = free_port().to_string();
    let tls_port2 = free_port().to_string();
    let dual = RunningServer::start(&[
        "--port",
        &tcp_port,
        "--tls-port",
        &tls_port2,
        "--tls-cert-file",
        certs.server_cert_path.to_str().unwrap(),
        "--tls-key-file",
        certs.server_key_path.to_str().unwrap(),
    ]);
    let tcp_addr = dual.tcp_addr.expect("tcp bound");
    let tls_addr2 = dual.tls_addr.expect("tls bound");

    let mut plain = Raw::connect(tcp_addr);
    assert_eq!(plain.cmd(&[b"SET", b"shared", b"from-tcp"]), b"+OK\r\n");

    let cfg2 = client_tls_config(&certs.ca_path, None);
    let tls_replies = tls_roundtrip(tls_addr2, cfg2, &[&[b"GET", b"shared"]]).unwrap();
    assert_eq!(tls_replies, vec![b"$8\r\nfrom-tcp\r\n".to_vec()]);
}

#[test]
fn mtls_requires_valid_ca_signed_client_certificate() {
    let certs = generate_certs("mtls");
    let tls_port = free_port().to_string();
    let srv = RunningServer::start(&[
        "--port",
        "0",
        "--tls-port",
        &tls_port,
        "--tls-cert-file",
        certs.server_cert_path.to_str().unwrap(),
        "--tls-key-file",
        certs.server_key_path.to_str().unwrap(),
        "--tls-ca-cert-file",
        certs.ca_path.to_str().unwrap(),
    ]);
    let tls_addr = srv.tls_addr.unwrap();

    // 1. Client without certificate must fail.
    let no_cert = client_tls_config(&certs.ca_path, None);
    assert!(
        tls_roundtrip(tls_addr, no_cert, &[&[b"PING"]]).is_err(),
        "mTLS accepted client without certificate"
    );

    // 2. Client with certificate from an untrusted CA must fail.
    let rogue_cert = client_tls_config(
        &certs.ca_path,
        Some((&certs.rogue_cert_path, &certs.rogue_key_path)),
    );
    assert!(
        tls_roundtrip(tls_addr, rogue_cert, &[&[b"PING"]]).is_err(),
        "mTLS accepted client signed by untrusted CA"
    );

    // 3. Client with valid CA-signed certificate succeeds.
    let valid_cert = client_tls_config(
        &certs.ca_path,
        Some((&certs.client_cert_path, &certs.client_key_path)),
    );
    let replies = tls_roundtrip(
        tls_addr,
        valid_cert,
        &[&[b"PING"], &[b"SET", b"mtls", b"ok"], &[b"GET", b"mtls"]],
    )
    .unwrap();
    assert_eq!(
        replies,
        vec![
            b"+PONG\r\n".to_vec(),
            b"+OK\r\n".to_vec(),
            b"$2\r\nok\r\n".to_vec(),
        ]
    );
}

#[test]
fn metrics_and_healthz_http_endpoints_work() {
    let metrics_port = free_port().to_string();
    let tcp_port = free_port().to_string();
    let srv = RunningServer::start(&[
        "--port",
        &tcp_port,
        "--metrics-port",
        &metrics_port,
        "--metrics-bind",
        "127.0.0.1",
    ]);
    let tcp_addr = srv.tcp_addr.unwrap();
    let metrics_addr = srv.metrics_addr.unwrap();

    let health = http_request(
        metrics_addr,
        "GET /healthz HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert!(health.starts_with("HTTP/1.1 200 OK\r\n"), "{health}");
    assert!(health.ends_with("\r\n\r\nok\n"), "{health}");

    let nope = http_request(
        metrics_addr,
        "GET /nope HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert!(nope.starts_with("HTTP/1.1 404 Not Found\r\n"), "{nope}");

    let bad_method = http_request(
        metrics_addr,
        "POST /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert!(
        bad_method.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"),
        "{bad_method}"
    );

    let mut con = redis::Client::open(format!("redis://{tcp_addr}/"))
        .unwrap()
        .get_connection()
        .unwrap();
    let _: () = con.set("m:1", "val").unwrap();
    let _: Option<String> = con.get("m:1").unwrap();
    let _: Option<String> = con.get("m:missing").unwrap();
    let _: i64 = con.hset("m:h", "f", "1").unwrap();
    let _: i64 = con.zadd("m:z", "a", 1.0).unwrap();

    let metrics = http_request(
        metrics_addr,
        "GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    let (head, body) = metrics.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(
        head.contains("Content-Type: text/plain; version=0.0.4; charset=utf-8"),
        "{head}"
    );

    let metric_val = |name: &str| -> i64 {
        body.lines()
            .find_map(|line| {
                let rest = line.strip_prefix(name)?;
                rest.strip_prefix(' ')?.trim().parse::<i64>().ok()
            })
            .unwrap_or_else(|| panic!("missing metric {name} in:\n{body}"))
    };
    assert_eq!(metric_val("crabcache_up"), 1);
    assert!(metric_val("crabcache_connected_clients") >= 1);
    assert!(metric_val("crabcache_connections_received_total") >= 1);
    assert!(metric_val("crabcache_commands_processed_total") >= 5);
    assert_eq!(metric_val("crabcache_keys_total"), 3);
    assert_eq!(metric_val("crabcache_hits_total"), 1);
    assert_eq!(metric_val("crabcache_misses_total"), 1);
    assert!(metric_val("crabcache_used_memory_bytes") > 0);
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        assert!(metric_val("crabcache_used_memory_rss_bytes") > 0);
    }
    for required in [
        "crabcache_rejected_connections_total",
        "crabcache_expired_total",
        "crabcache_evicted_total",
        "crabcache_maxmemory_bytes",
        "crabcache_maxmemory_rss_bytes",
        "crabcache_compression_keys",
        "crabcache_compression_zstd_keys",
        "crabcache_compression_lz4_keys",
        "crabcache_compression_net_memory_saved_bytes",
        "crabcache_compression_observed_p95_us",
        "crabcache_compression_observed_p99_us",
        "crabcache_persistence_bgsave_in_progress",
        "crabcache_persistence_changes_since_last_save",
        "crabcache_persistence_aof_size_bytes",
    ] {
        let _ = metric_val(required);
    }
}

#[test]
fn maxmemory_rss_enforces_noeviction_and_eviction_without_stalling() {
    // 1. noeviction with --maxmemory-rss 1 blocks allocating writes, allows reads/DEL/PING.
    let srv = TestServer::start(&["--maxmemory-rss", "1", "--maxmemory-policy", "noeviction"]);
    let mut con = srv.client();

    let info: String = redis::cmd("INFO").arg("memory").query(&mut con).unwrap();
    assert!(info.contains("maxmemory_rss:1\r\n"), "{info}");
    assert!(info.contains("maxmemory_rss_human:1B\r\n"), "{info}");

    let err = con.set::<_, _, ()>("k1", "v1").unwrap_err().to_string();
    assert!(err.contains("maxmemory-rss"), "{err}");
    let err_h = con
        .hset::<_, _, _, ()>("h1", "f", "v")
        .unwrap_err()
        .to_string();
    assert!(err_h.contains("maxmemory-rss"), "{err_h}");
    let err_z = con
        .zadd::<_, _, _, ()>("z1", "m", 1.0)
        .unwrap_err()
        .to_string();
    assert!(err_z.contains("maxmemory-rss"), "{err_z}");

    assert_eq!(
        redis::cmd("PING").query::<String>(&mut con).unwrap(),
        "PONG"
    );
    assert_eq!(con.get::<_, Option<String>>("k1").unwrap(), None);
    assert_eq!(con.del::<_, i64>("k1").unwrap(), 0);

    // Disabling maxmemory-rss at runtime immediately unblocks writes.
    let _: () = redis::cmd("CONFIG")
        .arg("SET")
        .arg("maxmemory-rss")
        .arg("0")
        .query(&mut con)
        .unwrap();
    let _: () = con.set("k1", "v1").unwrap();
    assert_eq!(con.get::<_, String>("k1").unwrap(), "v1");
    drop(con);
    drop(srv);

    // 2. allkeys-lru with maxmemory-rss triggers bounded eviction and does not hang.
    let srv = TestServer::start(&["--maxmemory-policy", "allkeys-lru"]);
    let mut con = srv.client();
    for i in 0..200 {
        let _: () = con.set(format!("rss:{i}"), "x".repeat(512)).unwrap();
    }
    let _: () = redis::cmd("CONFIG")
        .arg("SET")
        .arg("maxmemory-rss")
        .arg("1")
        .query(&mut con)
        .unwrap();

    for i in 200..260 {
        let _: () = con.set(format!("rss:{i}"), "y".repeat(512)).unwrap();
    }
    std::thread::sleep(Duration::from_millis(100));
    let stats: String = redis::cmd("INFO").arg("stats").query(&mut con).unwrap();
    let evicted: u64 = stats
        .lines()
        .find_map(|l| l.strip_prefix("evicted_keys:"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(evicted > 0, "expected RSS eviction, stats:\n{stats}");

    let _: () = redis::cmd("CONFIG")
        .arg("SET")
        .arg("maxmemory-rss")
        .arg("0")
        .query(&mut con)
        .unwrap();
    let _: () = con.set("after:rss", "ok").unwrap();
    assert_eq!(con.get::<_, String>("after:rss").unwrap(), "ok");
}

#[test]
fn tls_port_only_disables_tcp_and_mtls_cn_binds_acl_user() {
    use rcgen::DnType;

    let dir = temp_dir("mtls-acl");
    let (ca_cert, ca_key) = make_ca();
    let (srv_cert, srv_key) = make_leaf(
        vec!["localhost".into(), "127.0.0.1".into()],
        &ca_cert,
        &ca_key,
    );

    let mut alice_params = CertificateParams::new(vec!["alice".into()]).unwrap();
    alice_params
        .distinguished_name
        .push(DnType::CommonName, "alice");
    let alice_key = KeyPair::generate().unwrap();
    let alice_cert = alice_params
        .signed_by(&alice_key, &ca_cert, &ca_key)
        .unwrap();

    let mut stranger_params = CertificateParams::new(vec!["stranger".into()]).unwrap();
    stranger_params
        .distinguished_name
        .push(DnType::CommonName, "stranger");
    let stranger_key = KeyPair::generate().unwrap();
    let stranger_cert = stranger_params
        .signed_by(&stranger_key, &ca_cert, &ca_key)
        .unwrap();

    let ca_path = write_pem(&dir, "ca.pem", &ca_cert.pem());
    let srv_cert_path = write_pem(&dir, "srv.pem", &srv_cert.pem());
    let srv_key_path = write_pem(&dir, "srv.key", &srv_key.serialize_pem());
    let alice_cert_path = write_pem(&dir, "alice.pem", &alice_cert.pem());
    let alice_key_path = write_pem(&dir, "alice.key", &alice_key.serialize_pem());
    let stranger_cert_path = write_pem(&dir, "stranger.pem", &stranger_cert.pem());
    let stranger_key_path = write_pem(&dir, "stranger.key", &stranger_key.serialize_pem());

    // Start with --tls-port ONLY (no --port flag): plaintext TCP listener must be disabled.
    let tls_port = free_port();
    let cfg = Config::parse_from([
        "crabcache",
        "--tls-port",
        &tls_port.to_string(),
        "--tls-cert-file",
        srv_cert_path.to_str().unwrap(),
        "--tls-key-file",
        srv_key_path.to_str().unwrap(),
        "--tls-ca-cert-file",
        ca_path.to_str().unwrap(),
        "--threads",
        "2",
    ]);
    assert_eq!(cfg.effective_port(), 0);

    let (tx, rx) = mpsc::channel();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let t = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let server = Server::bind(cfg).await.unwrap();
            assert!(
                server.tcp_local_addr().is_none(),
                "plaintext TCP listener must be disabled when only --tls-port is passed"
            );
            // Register ACL user `alice` restricted to `alice:*`.
            server
                .shared()
                .acl
                .set_user(
                    "alice",
                    &["on", ">alicepass", "~alice:*", "+@read", "+@write"],
                )
                .unwrap();
            let tls_addr = server.tls_local_addr().unwrap().unwrap();
            tx.send(tls_addr).unwrap();
            server
                .run(async {
                    let _ = stop_rx.await;
                })
                .await;
        });
    });
    let tls_addr = rx.recv_timeout(Duration::from_secs(5)).unwrap();

    // Helper to send a single RESP command over mTLS.
    let run_mtls = |cert_p: &Path, key_p: &Path, cmds: &[&[&[u8]]]| -> Vec<u8> {
        let ca_p = ca_path.clone();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let mut roots = RootCertStore::empty();
            for c in CertificateDer::pem_file_iter(&ca_p).unwrap() {
                roots.add(c.unwrap()).unwrap();
            }
            let certs: Vec<_> = CertificateDer::pem_file_iter(cert_p)
                .unwrap()
                .map(|c| c.unwrap())
                .collect();
            let key = PrivateKeyDer::from_pem_file(key_p).unwrap();
            let cfg = ClientConfig::builder_with_provider(ring_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_client_auth_cert(certs, key)
                .unwrap();
            let connector = TlsConnector::from(Arc::new(cfg));
            let tcp = tokio::net::TcpStream::connect(tls_addr).await.unwrap();
            let mut tls = connector
                .connect(ServerName::try_from("localhost").unwrap(), tcp)
                .await
                .unwrap();
            for cmd in cmds {
                let mut frame = format!("*{}\r\n", cmd.len()).into_bytes();
                for a in *cmd {
                    frame.extend_from_slice(format!("${}\r\n", a.len()).as_bytes());
                    frame.extend_from_slice(a);
                    frame.extend_from_slice(b"\r\n");
                }
                tls.write_all(&frame).await.unwrap();
            }
            tls.flush().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = tls.read(&mut buf).await.unwrap();
            buf.truncate(n);
            buf
        })
    };

    // 1. Client presenting CN=alice automatically binds to `alice` without AUTH.
    let resp_alice = run_mtls(&alice_cert_path, &alice_key_path, &[&[b"ACL", b"WHOAMI"]]);
    assert_eq!(resp_alice, b"$5\r\nalice\r\n");

    let resp_set_ok = run_mtls(
        &alice_cert_path,
        &alice_key_path,
        &[&[b"SET", b"alice:1", b"v1"]],
    );
    assert_eq!(resp_set_ok, b"+OK\r\n");

    let resp_set_denied = run_mtls(
        &alice_cert_path,
        &alice_key_path,
        &[&[b"SET", b"bob:1", b"v1"]],
    );
    assert!(
        String::from_utf8_lossy(&resp_set_denied).contains("NOPERM"),
        "{:?}",
        String::from_utf8_lossy(&resp_set_denied)
    );

    // 2. Client presenting unknown CN=stranger does NOT auto-authenticate when non-default ACL exists.
    let resp_stranger = run_mtls(
        &stranger_cert_path,
        &stranger_key_path,
        &[&[b"GET", b"alice:1"]],
    );
    assert_eq!(resp_stranger, b"-NOAUTH Authentication required.\r\n");

    let _ = stop_tx.send(());
    let _ = t.join();
    let _ = std::fs::remove_dir_all(&dir);
}
