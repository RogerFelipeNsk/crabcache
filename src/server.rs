//! TCP server: thread-per-core I/O, per-connection request/reply loop, background maintenance.
//!
//! An acceptor hands each new connection to one of N I/O threads. Every I/O thread runs its own
//! single-threaded tokio runtime with its own kqueue/epoll instance, so a connection is read, executed
//! and written on one thread with no cross-thread wakeups. The keyspace shards are shared by all
//! threads.
//!
//! Placement is adaptive: only `ceil(connections / io_conns_per_thread)` threads are used, and a new
//! connection goes to the least loaded of them. Spreading a light load over every thread makes each
//! one wake up per request; measured with redis-benchmark (50 clients, no pipelining) that cost 40%
//! of throughput going from 1 to 10 threads.
//!
//! Each read is followed by parsing and executing every complete command in the buffer, appending
//! replies to one output buffer that is written with a single syscall. With pipelining this batches
//! many replies per write.

use crate::commands::{self, Session, Shared, Stats};
use crate::config::Config;
use crate::metrics_http;
use crate::protocol::{Args, Parsed, Parser, reply};
use crate::pubsub::{self, PubSubMsg};
use crate::store::compress::TrainOutcome;
use crate::store::{PackBudget, PackCursor, Policy};
use crate::tls;
use bytes::{Buf, BytesMut};
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{
    AtomicBool, AtomicUsize,
    Ordering::{Acquire, Relaxed},
};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio_rustls::TlsAcceptor;
use tracing::{debug, info, warn};

const READ_CHUNK: usize = 16 * 1024;
/// Cap per-read pre-reservation so an announced huge bulk header cannot pre-allocate hundreds of MiB.
const MAX_READ_RESERVE: usize = 256 * 1024;
/// Flush replies mid-batch once this much output is pending, so a pipelined batch of large GETs does
/// not build an unbounded output buffer.
const OUT_FLUSH: usize = 64 * 1024;
/// Buffers that grew past this are released after use instead of being kept per idle connection.
const SHRINK_ABOVE: usize = 256 * 1024;
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Bounded read timeout for unauthenticated clients or partial in-flight requests.
const PRE_AUTH_READ_TIMEOUT: Duration = Duration::from_secs(30);

type Handoff = (std::net::TcpStream, SocketAddr, bool);

/// The acceptor's handle to one I/O thread.
struct Worker {
    tx: mpsc::UnboundedSender<Handoff>,
    /// Connections currently served by the thread.
    conns: Arc<AtomicUsize>,
}

/// Picks the I/O thread for a new connection: the least loaded among the first
/// `ceil(total / per_thread)` threads (all threads when `per_thread` is 0).
fn pick_worker(loads: &[usize], total: usize, per_thread: usize) -> usize {
    let active = if per_thread == 0 {
        loads.len()
    } else {
        total.div_ceil(per_thread).clamp(1, loads.len())
    };
    (0..active).min_by_key(|&i| loads[i]).unwrap_or(0)
}

/// Resolves `host:port` and binds a `TcpListener` with an explicit listen `backlog`.
async fn bind_listener(host: &str, port: u16, backlog: u32) -> io::Result<TcpListener> {
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await?.collect();
    let mut last_err = None;
    for sock_addr in addrs {
        let socket = match sock_addr {
            SocketAddr::V4(_) => TcpSocket::new_v4()?,
            SocketAddr::V6(_) => TcpSocket::new_v6()?,
        };
        socket.set_reuseaddr(true)?;
        match socket.bind(sock_addr).and_then(|()| socket.listen(backlog)) {
            Ok(listener) => return Ok(listener),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("could not resolve listen address '{host}:{port}'"),
        )
    }))
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim();
    if h.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let unbracketed = h
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(h);
    unbracketed
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

pub struct Server {
    listener: Option<TcpListener>,
    tls_listener: Option<TcpListener>,
    tls_acceptor: Option<TlsAcceptor>,
    metrics_listener: Option<TcpListener>,
    bus_listener: Option<TcpListener>,
    shared: Arc<Shared>,
}

impl Server {
    pub async fn bind(config: Config) -> io::Result<Self> {
        let cfg_port = config.effective_port();
        let bind_tcp = cfg_port > 0 || config.tls_port == 0;
        let has_requirepass = !config.requirepass.as_deref().unwrap_or("").is_empty();
        let has_mtls_only = config.tls_port > 0
            && !bind_tcp
            && !config.tls_ca_cert_file.as_deref().unwrap_or("").is_empty();
        if config.protected_mode
            && !is_loopback_host(&config.bind)
            && !has_requirepass
            && !has_mtls_only
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "non-loopback bind requires --requirepass (or TLS-only mTLS via --tls-port + --tls-ca-cert-file without plaintext --port), or set --protected-mode false",
            ));
        }
        if config.cluster_enabled
            && config
                .cluster_secret
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--cluster-enabled requires a non-empty --cluster-secret",
            ));
        }
        let tls_acceptor = tls::build_tls_acceptor(&config).map_err(io::Error::other)?;
        let shared = Arc::new(Shared::try_new(config.clone())?);
        shared.persist.bind_shared(&shared);
        shared.persist.load(&shared.db).map_err(io::Error::other)?;
        if bind_tcp && config.tls_port > 0 {
            warn!(
                port = cfg_port,
                tls_port = config.tls_port,
                "both plaintext TCP and TLS ports are enabled"
            );
        }
        let listener = if bind_tcp {
            Some(bind_listener(&config.bind, cfg_port, config.tcp_backlog).await?)
        } else {
            None
        };
        let tls_listener = if config.tls_port > 0 {
            Some(bind_listener(&config.bind, config.tls_port, config.tcp_backlog).await?)
        } else {
            None
        };
        let metrics_listener = if config.metrics_port > 0 {
            Some(
                bind_listener(
                    &config.metrics_bind,
                    config.metrics_port,
                    config.tcp_backlog,
                )
                .await?,
            )
        } else {
            None
        };
        let actual_client_port = if let Some(l) = &listener
            && let Ok(addr) = l.local_addr()
        {
            shared.repl.set_listening_port(addr.port());
            addr.port()
        } else if let Some(l) = &tls_listener
            && let Ok(addr) = l.local_addr()
        {
            shared.repl.set_listening_port(addr.port());
            addr.port()
        } else {
            cfg_port
        };
        let bus_listener = if config.cluster_enabled {
            let (bl, bus_port) =
                crate::cluster::bus::bind_bus_listener(&config, actual_client_port).await?;
            shared.cluster.set_ports(actual_client_port, bus_port);
            Some(bl)
        } else {
            None
        };
        Ok(Self {
            listener,
            tls_listener,
            tls_acceptor,
            metrics_listener,
            bus_listener,
            shared,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        if let Some(l) = &self.listener {
            l.local_addr()
        } else if let Some(l) = &self.tls_listener {
            l.local_addr()
        } else {
            Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "no RESP listener bound",
            ))
        }
    }

    pub fn tcp_local_addr(&self) -> Option<io::Result<SocketAddr>> {
        self.listener.as_ref().map(TcpListener::local_addr)
    }

    pub fn tls_local_addr(&self) -> Option<io::Result<SocketAddr>> {
        self.tls_listener.as_ref().map(TcpListener::local_addr)
    }

    pub fn metrics_local_addr(&self) -> Option<io::Result<SocketAddr>> {
        self.metrics_listener.as_ref().map(TcpListener::local_addr)
    }

    pub fn shared(&self) -> Arc<Shared> {
        Arc::clone(&self.shared)
    }

    /// Starts the I/O threads and serves until `shutdown` resolves. The caller's runtime only runs the
    /// acceptor and the background maintenance tasks.
    pub async fn run(self, shutdown: impl Future<Output = ()>) {
        let Self {
            listener,
            tls_listener,
            tls_acceptor,
            metrics_listener,
            bus_listener,
            shared,
        } = self;
        let (stop_tx, stop_rx) = watch::channel(false);
        let mut workers = Vec::new();
        let mut threads = Vec::new();
        for i in 0..shared.config.worker_threads() {
            let (tx, rx) = mpsc::unbounded_channel::<Handoff>();
            let conns = Arc::new(AtomicUsize::new(0));
            let (w_shared, stop, load, acceptor) = (
                Arc::clone(&shared),
                stop_rx.clone(),
                Arc::clone(&conns),
                tls_acceptor.clone(),
            );
            let thread = std::thread::Builder::new()
                .name(format!("crabcache-io-{i}"))
                .spawn(move || io_thread(rx, w_shared, load, acceptor, stop))
                .expect("spawn I/O thread");
            workers.push(Worker { tx, conns });
            threads.push(thread);
        }
        let per_thread = shared.config.io_conns_per_thread;

        let expire = tokio::spawn(expire_task(Arc::clone(&shared)));
        let evict = tokio::spawn(evict_task(Arc::clone(&shared)));
        let pack = tokio::spawn(pack_task(Arc::clone(&shared)));
        let rss = tokio::spawn(rss_task(Arc::clone(&shared)));
        let repl_sup = tokio::spawn(crate::replication::replica_supervisor(
            Arc::clone(&shared),
            stop_rx.clone(),
        ));
        let cluster_bus = bus_listener.map(|bl| {
            tokio::spawn(crate::cluster::bus::cluster_bus_task(
                bl,
                Arc::clone(&shared),
                stop_rx.clone(),
            ))
        });
        let metrics =
            metrics_listener.map(|l| tokio::spawn(metrics_http::serve(l, Arc::clone(&shared))));
        let autosave_shared = Arc::clone(&shared);
        let autosave = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                if autosave_shared.persist.maybe_autosave() {
                    autosave_shared
                        .persist
                        .start_worker(Arc::clone(&autosave_shared));
                }
            }
        });
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                _ = &mut shutdown => break,
                _ = shared.persist.wake.notified() => {
                    shared.persist.start_worker(Arc::clone(&shared));
                    if shared.persist.wants_shutdown()
                        && !shared.persist.worker_running()
                        && !shared.persist.bgsave_in_progress()
                    {
                        if shared.persist.shutdown_wants_save() {
                            let save_shared = Arc::clone(&shared);
                            let _ = tokio::task::spawn_blocking(move || {
                                save_shared.persist.save(&save_shared.db)
                            })
                            .await;
                        }
                        break;
                    }
                }
                res = accept_opt(listener.as_ref()) => {
                    dispatch_accept(&shared, &workers, per_thread, res, false).await;
                }
                res = accept_opt(tls_listener.as_ref()) => {
                    dispatch_accept(&shared, &workers, per_thread, res, true).await;
                }
            }
        }
        expire.abort();
        evict.abort();
        pack.abort();
        rss.abort();
        autosave.abort();
        repl_sup.abort();
        if let Some(cb) = cluster_bus {
            cb.abort();
        }
        if let Some(m) = metrics {
            m.abort();
        }
        let _ = stop_tx.send(true);
        drop(workers);
        let _ = tokio::task::spawn_blocking(move || {
            for t in threads {
                let _ = t.join();
            }
        })
        .await;
    }
}

async fn accept_opt(listener: Option<&TcpListener>) -> io::Result<(TcpStream, SocketAddr)> {
    match listener {
        Some(l) => l.accept().await,
        None => std::future::pending().await,
    }
}

async fn dispatch_accept(
    shared: &Shared,
    workers: &[Worker],
    per_thread: usize,
    res: io::Result<(TcpStream, SocketAddr)>,
    is_tls: bool,
) {
    match res {
        Ok((stream, addr)) => {
            if let Some(stream) = admit_conn(shared, stream, is_tls).await {
                let loads: Vec<usize> = workers.iter().map(|w| w.conns.load(Relaxed)).collect();
                let total = shared.stats.connected_clients.load(Relaxed) as usize;
                let w = &workers[pick_worker(&loads, total, per_thread)];
                w.conns.fetch_add(1, Relaxed);
                if w.tx.send((stream, addr, is_tls)).is_err() {
                    w.conns.fetch_sub(1, Relaxed);
                    shared.stats.connected_clients.fetch_sub(1, Relaxed);
                }
            }
        }
        Err(e) => {
            // Typically EMFILE: back off instead of dying.
            warn!(error = %e, "accept failed");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// Applies `maxclients` and detaches the socket from the acceptor's reactor for hand-off.
async fn admit_conn(
    shared: &Shared,
    mut stream: TcpStream,
    is_tls: bool,
) -> Option<std::net::TcpStream> {
    let stats = &shared.stats;
    stats.connections_received.fetch_add(1, Relaxed);
    if stats.connected_clients.load(Relaxed) as usize >= shared.config.maxclients {
        stats.rejected_connections.fetch_add(1, Relaxed);
        if !is_tls {
            let _ = stream
                .write_all(b"-ERR max number of clients reached\r\n")
                .await;
        }
        return None;
    }
    match stream.into_std() {
        Ok(s) => {
            stats.connected_clients.fetch_add(1, Relaxed);
            Some(s)
        }
        Err(e) => {
            warn!(error = %e, "could not detach accepted socket");
            None
        }
    }
}

/// Releases a connection's slot in the global and per-thread counts when it ends, including when its
/// task is cancelled at shutdown.
struct ClientSlot<'a>(&'a Stats, &'a AtomicUsize);

impl Drop for ClientSlot<'_> {
    fn drop(&mut self) {
        self.0.connected_clients.fetch_sub(1, Relaxed);
        self.1.fetch_sub(1, Relaxed);
    }
}

/// One I/O thread: a single-threaded runtime serving the connections handed to it.
fn io_thread(
    mut rx: mpsc::UnboundedReceiver<Handoff>,
    shared: Arc<Shared>,
    conns: Arc<AtomicUsize>,
    tls_acceptor: Option<TlsAcceptor>,
    mut stop: watch::Receiver<bool>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            warn!(error = %e, "failed to start I/O thread runtime");
            return;
        }
    };
    rt.block_on(async move {
        loop {
            tokio::select! {
                _ = stop.changed() => break,
                msg = rx.recv() => {
                    let Some((std_stream, addr, is_tls)) = msg else { break };
                    let (shared, conns, acceptor) = (
                        Arc::clone(&shared),
                        Arc::clone(&conns),
                        tls_acceptor.clone(),
                    );
                    tokio::spawn(async move {
                        let _slot = ClientSlot(&shared.stats, &conns);
                        let stream = match TcpStream::from_std(std_stream) {
                            Ok(s) => s,
                            Err(e) => {
                                warn!(error = %e, "could not register connection");
                                return;
                            }
                        };
                        if let Err(e) = stream.set_nodelay(true) {
                            debug!(%addr, error = %e, "set_nodelay failed");
                            return;
                        }
                        let res = if is_tls {
                            let Some(acceptor) = acceptor else {
                                return;
                            };
                            match tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                                Ok(Ok(tls_stream)) => {
                                    let mtls_cn = tls_stream
                                        .get_ref()
                                        .1
                                        .peer_certificates()
                                        .and_then(|certs| certs.first())
                                        .and_then(|cert| tls::extract_peer_cn(cert.as_ref()));
                                    serve(tls_stream, &shared, addr, mtls_cn).await
                                }
                                Ok(Err(e)) => {
                                    debug!(%addr, error = %e, "tls handshake failed");
                                    return;
                                }
                                Err(_) => {
                                    debug!(%addr, "tls handshake timed out");
                                    return;
                                }
                            }
                        } else {
                            serve(stream, &shared, addr, None).await
                        };
                        if let Err(e) = res {
                            debug!(%addr, error = %e, "connection closed with error");
                        }
                    });
                }
            }
        }
    });
    // Dropping the runtime cancels the remaining connection tasks.
}

struct PubSubGuard<'a> {
    shared: &'a Shared,
    client_id: u64,
}

impl Drop for PubSubGuard<'_> {
    fn drop(&mut self) {
        self.shared.pubsub.unsubscribe_all(self.client_id);
    }
}

fn compute_read_timeout(
    authenticated: bool,
    has_partial: bool,
    subscribed: bool,
    idle_timeout_secs: u64,
    pre_auth_timeout: Duration,
) -> Option<Duration> {
    if !authenticated || has_partial {
        if idle_timeout_secs > 0 {
            Some(Duration::from_secs(idle_timeout_secs).min(pre_auth_timeout))
        } else {
            Some(pre_auth_timeout)
        }
    } else if subscribed {
        None
    } else if idle_timeout_secs > 0 {
        Some(Duration::from_secs(idle_timeout_secs))
    } else {
        None
    }
}

async fn read_with_timeout<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut BytesMut,
    timeout: Option<Duration>,
) -> io::Result<Option<usize>> {
    match timeout {
        Some(dur) => match tokio::time::timeout(dur, stream.read_buf(buf)).await {
            Ok(res) => res.map(Some),
            Err(_) => Ok(None),
        },
        None => stream.read_buf(buf).await.map(Some),
    }
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    shared: &Arc<Shared>,
    addr: SocketAddr,
    mtls_cn: Option<String>,
) -> io::Result<()> {
    serve_with_preauth(stream, shared, addr, PRE_AUTH_READ_TIMEOUT, mtls_cn).await
}

async fn serve_with_preauth<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    shared: &Arc<Shared>,
    addr: SocketAddr,
    pre_auth_timeout: Duration,
    mtls_cn: Option<String>,
) -> io::Result<()> {
    let limits = shared.config.limits();
    let query_limit = shared.config.client_query_buffer_limit as usize;
    let output_limit =
        usize::try_from(shared.config.client_output_buffer_limit).unwrap_or(usize::MAX);
    let mut session = Session::new(shared, addr.to_string());
    if let Some(cn) = mtls_cn {
        if let Ok(username) = shared.acl.authenticate_mtls_user(&cn) {
            session.username = username;
            session.authenticated = true;
        } else if !shared.acl.is_fast_unrestricted() {
            session.authenticated = false;
        }
    }
    let _pubsub_guard = PubSubGuard {
        shared,
        client_id: session.id,
    };
    let mut parser = Parser::new();
    let mut buf = BytesMut::with_capacity(READ_CHUNK);
    let mut out: Vec<u8> = Vec::with_capacity(READ_CHUNK);
    let mut pubsub_rx: Option<mpsc::Receiver<PubSubMsg>> = None;
    let mut pubsub_evicted: Option<Arc<AtomicBool>> = None;
    let mut partial_deadline: Option<tokio::time::Instant> = None;

    loop {
        if pubsub_evicted.as_ref().is_some_and(|e| e.load(Acquire)) {
            return Ok(());
        }
        // Reserve incrementally for a pending bulk argument (bounded by MAX_READ_RESERVE).
        let max_reserve = query_limit.clamp(READ_CHUNK, MAX_READ_RESERVE);
        let want = parser
            .needed()
            .saturating_sub(buf.len())
            .clamp(READ_CHUNK, max_reserve);
        buf.reserve(want);
        let has_partial = !buf.is_empty() || parser.needed() > 0;
        let base_timeout = compute_read_timeout(
            session.authenticated,
            has_partial,
            pubsub_rx.is_some(),
            shared.client_timeout_secs.load(Relaxed),
            pre_auth_timeout,
        );
        let read_timeout = if has_partial {
            let dl = *partial_deadline
                .get_or_insert_with(|| tokio::time::Instant::now() + pre_auth_timeout);
            let rem = dl.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                debug!(%addr, "closing client over cumulative partial-command deadline");
                return Ok(());
            }
            Some(base_timeout.map_or(rem, |t| t.min(rem)))
        } else {
            partial_deadline = None;
            base_timeout
        };
        if let Some(rx) = pubsub_rx.as_mut() {
            tokio::select! {
                biased;
                msg = rx.recv() => {
                    if pubsub_evicted.as_ref().is_some_and(|e| e.load(Acquire)) {
                        return Ok(());
                    }
                    match msg {
                        Some(first) => {
                            pubsub::write_msg(&mut out, &first, session.resp3);
                            while out.len() < OUT_FLUSH {
                                if pubsub_evicted.as_ref().is_some_and(|e| e.load(Acquire)) {
                                    return Ok(());
                                }
                                match rx.try_recv() {
                                    Ok(next) => pubsub::write_msg(&mut out, &next, session.resp3),
                                    Err(_) => break,
                                }
                            }
                            if output_limit > 0 && out.len() > output_limit {
                                warn!(%addr, buffered = out.len(), "closing client over output buffer limit");
                                return Ok(());
                            }
                            stream.write_all(&out).await?;
                            out.clear();
                            if out.capacity() > SHRINK_ABOVE {
                                out = Vec::with_capacity(READ_CHUNK);
                            }
                            continue;
                        }
                        None => {
                            if session.is_subscribed() {
                                return Ok(());
                            }
                            pubsub_rx = None;
                            pubsub_evicted = None;
                            continue;
                        }
                    }
                }
                read_res = read_with_timeout(&mut stream, &mut buf, read_timeout) => {
                    match read_res? {
                        Some(0) => return Ok(()),
                        None => {
                            debug!(%addr, "closing timed-out pubsub client with partial input");
                            return Ok(());
                        }
                        Some(_) => {}
                    }
                }
            }
        } else {
            match read_with_timeout(&mut stream, &mut buf, read_timeout).await? {
                Some(0) => return Ok(()),
                None => {
                    debug!(%addr, "closing idle or timed-out client");
                    return Ok(());
                }
                Some(_) => {}
            }
        }

        let clock = shared.db.clock();
        let mut pos = 0;
        let mut executed = 0u64;
        loop {
            match parser.parse(&buf[pos..], &limits) {
                Ok(Parsed::Command { consumed, inline }) => {
                    let block = {
                        let base: &[u8] = if inline { &parser.scratch } else { &buf[pos..] };
                        let args = Args::new(base, &parser.args);
                        session.pressure_sample = session.pressure_sample.wrapping_add(1);
                        let sampled = session.pressure_sample & 63 == 0
                            && shared.db.codec.enabled()
                            && shared.db.codec.adaptive_maintenance();
                        let start = sampled.then(Instant::now);
                        let block = commands::execute(shared, &mut session, &args, clock, &mut out);
                        if let Some(start) = start {
                            shared.db.codec.observe_request(
                                start.elapsed().as_micros() as u64,
                                shared.db.maintenance_clock_ms(),
                            );
                        }
                        block
                    };
                    pos += consumed;
                    executed += 1;
                    if let Some(req) = block {
                        if !out.is_empty() {
                            stream.write_all(&out).await?;
                            out.clear();
                        }
                        match req {
                            commands::BlockReq::List(r) => {
                                commands::wait_block_list(shared, &session, r, &mut out).await;
                            }
                            commands::BlockReq::Stream(r) => {
                                commands::wait_block_stream(shared, &session, r, &mut out).await;
                            }
                            commands::BlockReq::Wait(r) => {
                                commands::wait_block_wait(shared, r, &mut out).await;
                            }
                            commands::BlockReq::Migrate(r) => {
                                commands::wait_block_migrate(shared, r, &mut out).await;
                            }
                        }
                        if output_limit > 0 && out.len() > output_limit {
                            warn!(%addr, buffered = out.len(), "closing client over output buffer limit");
                            return Ok(());
                        }
                        stream.write_all(&out).await?;
                        out.clear();
                        continue;
                    }
                    if output_limit > 0 && out.len() > output_limit {
                        warn!(%addr, buffered = out.len(), "closing client over output buffer limit");
                        return Ok(());
                    }
                    if session.close || session.has_pending_replsync() {
                        break;
                    }
                    if out.len() >= OUT_FLUSH {
                        stream.write_all(&out).await?;
                        out.clear();
                    }
                }
                Ok(Parsed::Empty { consumed }) => pos += consumed,
                Ok(Parsed::Incomplete) => break,
                Err(e) => {
                    reply::error(&mut out, &format!("ERR Protocol error: {}", e.0));
                    stream.write_all(&out).await?;
                    debug!(%addr, error = %e.0, "protocol error");
                    return Ok(());
                }
            }
        }
        buf.advance(pos);
        if buf.is_empty() && parser.needed() == 0 {
            partial_deadline = None;
        } else {
            partial_deadline.get_or_insert_with(|| tokio::time::Instant::now() + pre_auth_timeout);
        }
        shared.stats.commands_processed.fetch_add(executed, Relaxed);

        if let Some((req_id, req_offset)) = session.take_replsync() {
            if !out.is_empty() {
                stream.write_all(&out).await?;
                out.clear();
            }
            return crate::replication::serve_replica_link(
                stream,
                Arc::clone(shared),
                addr,
                buf,
                req_id,
                req_offset,
                session.repl_port,
            )
            .await;
        }

        if !out.is_empty() {
            stream.write_all(&out).await?;
            out.clear();
        }
        if session.is_subscribed() {
            if let Some(handle) = session.take_pubsub_handle() {
                pubsub_rx = Some(handle.rx);
                pubsub_evicted = Some(handle.evicted);
            }
        } else {
            session.clear_pubsub();
            pubsub_rx = None;
            pubsub_evicted = None;
        }
        if session.close || pubsub_evicted.as_ref().is_some_and(|e| e.load(Acquire)) {
            return Ok(());
        }
        if buf.len() > query_limit {
            warn!(%addr, buffered = buf.len(), "closing client over query buffer limit");
            return Ok(());
        }
        if out.capacity() > SHRINK_ABOVE {
            out = Vec::with_capacity(READ_CHUNK);
        }
        if buf.is_empty() && buf.capacity() > SHRINK_ABOVE {
            buf = BytesMut::with_capacity(READ_CHUNK);
        }
        if session.auth_failures > 0 {
            let delay_ms = 50 * u64::from(session.auth_failures.min(5));
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
    }
}

/// Active expiration: every 100 ms, delete keys whose deadline has passed (bounded work per shard).
async fn expire_task(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tick.tick().await;
        while shared.db.expire_cycle(256) {
            tokio::task::yield_now().await;
        }
    }
}

/// Background eviction when writers could not stay under `maxmemory` by evicting from their own shard.
async fn evict_task(shared: Arc<Shared>) {
    let mut cursor = 0;
    loop {
        tokio::select! {
            _ = shared.db.evict_notify.notified() => {}
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
        while shared.db.evict_cycle(&mut cursor, 1024) == 1024 {
            tokio::task::yield_now().await;
        }
    }
}

/// Refreshes cached process RSS every 200 ms when `--maxmemory-rss` is active, keeping the write
/// path free of OS syscalls.
async fn rss_task(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    loop {
        tick.tick().await;
        let limit = shared.db.maxmemory_rss();
        if limit == 0 {
            continue;
        }
        let rss = shared.db.refresh_rss();
        if rss > limit && shared.db.policy() != Policy::NoEviction {
            shared.db.evict_notify.notify_one();
        }
    }
}

/// One background CPU job at a time. Missed ticks are skipped instead of replayed in a burst.
async fn pack_task(shared: Arc<Shared>) {
    let mut cursor = PackCursor::default();
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut pressure_tick = false;
    loop {
        tick.tick().await;
        if !shared.db.codec.enabled() {
            continue;
        }
        let pressure = shared
            .db
            .codec
            .under_pressure(shared.db.maintenance_clock_ms());
        // Memory pressure overrides skipping/deferred training to avoid starvation near maxmemory.
        let memory_pressure = (shared.db.maxmemory() != 0
            && shared.db.used_memory() >= shared.db.maxmemory().saturating_mul(3) / 4)
            || (shared.db.maxmemory_rss() != 0
                && shared.db.cached_rss() >= shared.db.maxmemory_rss().saturating_mul(3) / 4);
        pressure_tick = !pressure_tick;
        if pressure && !memory_pressure && pressure_tick {
            shared
                .db
                .codec
                .stats
                .maintenance_backoffs
                .fetch_add(1, Relaxed);
            continue;
        }
        let mut job_cursor = std::mem::take(&mut cursor);
        let job_shared = Arc::clone(&shared);
        let job = tokio::task::spawn_blocking(move || {
            // Sampling and training are also off the acceptor runtime, and train serially.
            for (prefix, samples) in
                job_shared
                    .db
                    .pack_sample(if pressure && !memory_pressure { 0 } else { 64 })
            {
                let label = String::from_utf8_lossy(&prefix).into_owned();
                let secs = job_shared.db.clock().secs;
                match job_shared.db.codec.train(prefix, samples, secs) {
                    TrainOutcome::Accepted { id, ratio } => {
                        info!(prefix = %label, id, ratio = format!("{ratio:.2}"), "crabpack: dictionary trained")
                    }
                    TrainOutcome::Rejected { ratio } => {
                        info!(prefix = %label, ratio = format!("{ratio:.2}"), "crabpack: dictionary rejected (too little gain)")
                    }
                    TrainOutcome::Failed => {
                        warn!(prefix = %label, "crabpack: dictionary training failed")
                    }
                }
            }
            let start = Instant::now();
            let max_bytes = job_shared.db.codec.pack_max_bytes().min(usize::MAX as u64) as usize;
            let mut budget = PackBudget {
                bytes: max_bytes,
                max_value_bytes: max_bytes,
                until: start
                    + Duration::from_millis(if pressure {
                        (job_shared.db.codec.pack_budget_ms() / 2).max(1)
                    } else {
                        job_shared.db.codec.pack_budget_ms()
                    }),
            };
            for _ in 0..64 {
                if budget.bytes == 0 || Instant::now() >= budget.until {
                    break;
                }
                let before = job_cursor;
                let work = job_shared.db.pack_step(&mut job_cursor, 128, &budget);
                if before == job_cursor && work.scanned == 0 {
                    break;
                }
                budget.bytes = budget.bytes.saturating_sub(work.input_bytes);
            }
            job_shared
                .db
                .codec
                .stats
                .pack_micros
                .fetch_add(start.elapsed().as_micros() as u64, Relaxed);
            job_cursor
        });
        match job.await {
            Ok(next) => cursor = next,
            Err(e) => {
                warn!(error = %e, "crabpack: background job failed");
                cursor = PackCursor::default();
            }
        }
    }
}

/// Logs the listening address and warns about unauthenticated public binds.
pub fn log_startup(
    config: &Config,
    tcp_addr: Option<SocketAddr>,
    tls_addr: Option<SocketAddr>,
    metrics_addr: Option<SocketAddr>,
) {
    info!(
        version = crate::VERSION,
        tcp_addr = ?tcp_addr,
        tls_addr = ?tls_addr,
        metrics_addr = ?metrics_addr,
        threads = config.worker_threads(),
        shards = config.shard_count(),
        maxmemory = config.maxmemory,
        maxmemory_rss = config.maxmemory_rss,
        policy = config.maxmemory_policy.name(),
        compression = config.compression,
        compression_min_idle = config.compression_min_idle,
        compression_min_size = config.compression_min_size,
        compression_max_bytes_per_tick = config.compression_max_bytes_per_tick,
        compression_time_budget_ms = config.compression_time_budget_ms,
        spill_dir = ?config.spill_dir,
        "crabcache ready"
    );
    let public_tcp = tcp_addr.is_some_and(|a| !a.ip().is_loopback());
    let public_tls_no_auth =
        tls_addr.is_some_and(|a| !a.ip().is_loopback()) && config.tls_ca_cert_file.is_none();
    if (public_tcp || public_tls_no_auth) && config.requirepass.is_none() {
        warn!(
            "listening on a non-loopback address without --requirepass; anyone who can reach this port can read and write data"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{PRE_AUTH_READ_TIMEOUT, compute_read_timeout, pick_worker, serve_with_preauth};
    use crate::commands::Shared;
    use crate::config::Config;
    use clap::Parser as _;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn packs_connections_before_spreading() {
        // 10 threads, 32 per thread: the first 32 connections share thread 0.
        assert_eq!(pick_worker(&[0; 10], 1, 32), 0);
        assert_eq!(pick_worker(&[31, 0, 0, 0, 0, 0, 0, 0, 0, 0], 32, 32), 0);
        // The 33rd brings a second thread into use and goes to the emptier one.
        assert_eq!(pick_worker(&[32, 0, 0, 0, 0, 0, 0, 0, 0, 0], 33, 32), 1);
        // Never beyond the available threads, always the least loaded active one.
        assert_eq!(pick_worker(&[5, 3, 4], 10_000, 32), 1);
        // 0 = spread over every thread.
        assert_eq!(pick_worker(&[1, 1, 0, 1], 3, 0), 2);
    }

    #[test]
    fn read_timeout_policy_protects_preauth_partial_and_pubsub() {
        // Unauthenticated client gets bounded pre-auth timeout even when --timeout is 0.
        assert_eq!(
            compute_read_timeout(false, false, false, 0, PRE_AUTH_READ_TIMEOUT),
            Some(PRE_AUTH_READ_TIMEOUT)
        );
        // Shorter --timeout tightens pre-auth timeout too.
        assert_eq!(
            compute_read_timeout(false, false, false, 5, PRE_AUTH_READ_TIMEOUT),
            Some(Duration::from_secs(5))
        );
        // Partial buffered command gets bounded timeout even when authenticated and --timeout=0.
        assert_eq!(
            compute_read_timeout(true, true, false, 0, PRE_AUTH_READ_TIMEOUT),
            Some(PRE_AUTH_READ_TIMEOUT)
        );
        // Idle authenticated client respects --timeout (0 disables).
        assert_eq!(
            compute_read_timeout(true, false, false, 0, PRE_AUTH_READ_TIMEOUT),
            None
        );
        assert_eq!(
            compute_read_timeout(true, false, false, 10, PRE_AUTH_READ_TIMEOUT),
            Some(Duration::from_secs(10))
        );
        // Idle subscribed PUBSUB client is never disconnected by --timeout.
        assert_eq!(
            compute_read_timeout(true, false, true, 10, PRE_AUTH_READ_TIMEOUT),
            None
        );
        // Subscribed client with a stalled partial command still times out.
        assert_eq!(
            compute_read_timeout(true, true, true, 0, PRE_AUTH_READ_TIMEOUT),
            Some(PRE_AUTH_READ_TIMEOUT)
        );
    }

    #[tokio::test]
    async fn preauth_and_partial_command_clients_time_out_without_oom() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345);
        let short_preauth = Duration::from_millis(50);

        // 1. Pre-auth client with --requirepass closes after pre_auth_timeout.
        let cfg = Config::parse_from([
            "crabcache",
            "--port",
            "0",
            "--threads",
            "1",
            "--requirepass",
            "secret",
        ]);
        let shared = Arc::new(Shared::new(cfg));
        let s = Arc::clone(&shared);
        let (server_io, mut client_io) = tokio::io::duplex(4096);
        let h = tokio::spawn(async move {
            serve_with_preauth(server_io, &s, addr, short_preauth, None).await
        });
        tokio::time::timeout(Duration::from_secs(2), h)
            .await
            .expect("preauth timeout")
            .unwrap()
            .unwrap();
        let mut tmp = [0u8; 8];
        assert_eq!(client_io.read(&mut tmp).await.unwrap(), 0);

        // 2. Authenticated client sending partial bulk header + huge length times out without OOM.
        let cfg = Config::parse_from(["crabcache", "--port", "0", "--threads", "1"]);
        let shared = Arc::new(Shared::new(cfg));
        let s = Arc::clone(&shared);
        let (server_io, mut client_io) = tokio::io::duplex(4096);
        let h = tokio::spawn(async move {
            serve_with_preauth(server_io, &s, addr, short_preauth, None).await
        });
        client_io
            .write_all(b"*2\r\n$3\r\nGET\r\n$536870912\r\n")
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), h)
            .await
            .expect("partial bulk timeout")
            .unwrap()
            .unwrap();

        // 3. Trickling 1 byte faster than short_preauth cannot extend past cumulative deadline.
        let (server_io, mut client_io) = tokio::io::duplex(4096);
        let s = Arc::clone(&shared);
        let trickle_deadline = Duration::from_millis(80);
        let h = tokio::spawn(async move {
            serve_with_preauth(server_io, &s, addr, trickle_deadline, None).await
        });
        for _ in 0..5 {
            if client_io.write_all(b"P").await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        tokio::time::timeout(Duration::from_secs(2), h)
            .await
            .expect("cumulative partial deadline")
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn protected_mode_blocks_unauthenticated_non_loopback_bind() {
        let cfg = Config::parse_from([
            "crabcache",
            "--bind",
            "0.0.0.0",
            "--port",
            "0",
            "--threads",
            "1",
        ]);
        let err = match super::Server::bind(cfg).await {
            Ok(_) => panic!("non-loopback bind without auth must fail under protected-mode"),
            Err(e) => e,
        };
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);

        let cfg_pass = Config::parse_from([
            "crabcache",
            "--bind",
            "0.0.0.0",
            "--port",
            "0",
            "--threads",
            "1",
            "--requirepass",
            "pw",
        ]);
        assert!(super::Server::bind(cfg_pass).await.is_ok());

        let cfg_off = Config::parse_from([
            "crabcache",
            "--bind",
            "0.0.0.0",
            "--port",
            "0",
            "--threads",
            "1",
            "--protected-mode",
            "false",
        ]);
        assert!(super::Server::bind(cfg_off).await.is_ok());

        // Generate self-signed CA + server leaf PEMs for mTLS tests.
        let dir = std::env::temp_dir().join(format!("crabcache-prot-mtls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut ca_params =
            rcgen::CertificateParams::new(vec!["CrabCache Test CA".into()]).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let ca_cert = ca_params.self_signed(&ca_key).unwrap();
        let srv_params = rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap();
        let srv_key = rcgen::KeyPair::generate().unwrap();
        let srv_cert = srv_params.signed_by(&srv_key, &ca_cert, &ca_key).unwrap();
        let ca_path = dir.join("ca.pem");
        let cert_path = dir.join("server.pem");
        let key_path = dir.join("server-key.pem");
        std::fs::write(&ca_path, ca_cert.pem()).unwrap();
        std::fs::write(&cert_path, srv_cert.pem()).unwrap();
        std::fs::write(&key_path, srv_key.serialize_pem()).unwrap();

        // --tls-ca-cert-file with --tls-port 0 (no TLS listener) still fails closed.
        let cfg_no_tls = Config::parse_from([
            "crabcache",
            "--bind",
            "0.0.0.0",
            "--tls-port",
            "0",
            "--tls-ca-cert-file",
            ca_path.to_str().unwrap(),
            "--threads",
            "1",
        ]);
        let err_no_tls = match super::Server::bind(cfg_no_tls).await {
            Ok(_) => panic!("non-loopback bind without TLS listener must fail closed"),
            Err(e) => e,
        };
        assert_eq!(err_no_tls.kind(), std::io::ErrorKind::InvalidInput);

        // --tls-ca-cert-file + --tls-port with plaintext --port enabled also fails closed.
        let cfg_mixed = Config::parse_from([
            "crabcache",
            "--bind",
            "0.0.0.0",
            "--port",
            "6379",
            "--tls-port",
            "6380",
            "--tls-ca-cert-file",
            ca_path.to_str().unwrap(),
            "--threads",
            "1",
        ]);
        let err_mixed = match super::Server::bind(cfg_mixed).await {
            Ok(_) => {
                panic!("non-loopback bind with plaintext port alongside mTLS must fail closed")
            }
            Err(e) => e,
        };
        assert_eq!(err_mixed.kind(), std::io::ErrorKind::InvalidInput);

        // TLS-only mTLS (--tls-port > 0, no --port, no --requirepass) succeeds.
        let free_tls_port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let tls_port_str = free_tls_port.to_string();
        let cfg_mtls_only = Config::parse_from([
            "crabcache",
            "--bind",
            "0.0.0.0",
            "--tls-port",
            &tls_port_str,
            "--tls-cert-file",
            cert_path.to_str().unwrap(),
            "--tls-key-file",
            key_path.to_str().unwrap(),
            "--tls-ca-cert-file",
            ca_path.to_str().unwrap(),
            "--threads",
            "1",
        ]);
        assert!(super::Server::bind(cfg_mtls_only).await.is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
