//! Cluster Bus TCP listener and gossip / failover protocol.

use super::{AuthRequest, GossipEntry, NodeRole};
use crate::commands::Shared;
use crate::config::Config;
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tracing::debug;

const MAGIC: &[u8; 4] = b"CCBS";
const PROTO_VERSION: u8 = 1;
const MAX_FRAME_LEN: usize = 4 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum MsgKind {
    Meet = 1,
    Ping = 2,
    Pong = 3,
    Update = 4,
    Fail = 5,
    MfStart = 6,
    MfAck = 7,
    FailoverAuthReq = 8,
    FailoverAuthAck = 9,
}

impl MsgKind {
    fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => Self::Meet,
            2 => Self::Ping,
            3 => Self::Pong,
            4 => Self::Update,
            5 => Self::Fail,
            6 => Self::MfStart,
            7 => Self::MfAck,
            8 => Self::FailoverAuthReq,
            9 => Self::FailoverAuthAck,
            _ => return None,
        })
    }
}

enum BusPacket {
    Gossip {
        kind: MsgKind,
        epoch: u64,
        sender: GossipEntry,
        others: Vec<GossipEntry>,
    },
    Fail {
        failed_id: String,
        reporter_id: String,
        epoch: u64,
    },
    MfStart {
        sender_id: String,
        epoch: u64,
    },
    MfAck {
        master_offset: u64,
    },
    FailoverAuthReq {
        sender_id: String,
        req: AuthRequest,
    },
    FailoverAuthAck {
        voter_id: String,
        epoch: u64,
        candidate_id: String,
    },
}

fn encode_frame(pkt: &BusPacket) -> Vec<u8> {
    let mut body = Vec::with_capacity(256);
    let kind = match pkt {
        BusPacket::Gossip {
            kind,
            epoch,
            sender,
            others,
        } => {
            put_u64(&mut body, *epoch);
            put_gossip(&mut body, sender);
            put_u32(&mut body, others.len() as u32);
            for g in others {
                put_gossip(&mut body, g);
            }
            *kind
        }
        BusPacket::Fail {
            failed_id,
            reporter_id,
            epoch,
        } => {
            put_str(&mut body, failed_id);
            put_str(&mut body, reporter_id);
            put_u64(&mut body, *epoch);
            MsgKind::Fail
        }
        BusPacket::MfStart { sender_id, epoch } => {
            put_str(&mut body, sender_id);
            put_u64(&mut body, *epoch);
            MsgKind::MfStart
        }
        BusPacket::MfAck { master_offset } => {
            put_u64(&mut body, *master_offset);
            MsgKind::MfAck
        }
        BusPacket::FailoverAuthReq { sender_id, req } => {
            put_str(&mut body, sender_id);
            put_u64(&mut body, req.epoch);
            put_str(&mut body, &req.master_id);
            put_u64(&mut body, req.master_config_epoch);
            put_u64(&mut body, req.repl_offset);
            body.push(u8::from(req.manual));
            MsgKind::FailoverAuthReq
        }
        BusPacket::FailoverAuthAck {
            voter_id,
            epoch,
            candidate_id,
        } => {
            put_str(&mut body, voter_id);
            put_u64(&mut body, *epoch);
            put_str(&mut body, candidate_id);
            MsgKind::FailoverAuthAck
        }
    };

    let mut frame = Vec::with_capacity(10 + body.len());
    frame.extend_from_slice(MAGIC);
    frame.push(PROTO_VERSION);
    frame.push(kind as u8);
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    frame
}

fn decode_packet(kind: MsgKind, mut buf: &[u8]) -> Result<BusPacket, String> {
    let pkt = match kind {
        MsgKind::Meet | MsgKind::Ping | MsgKind::Pong | MsgKind::Update => {
            let epoch = take_u64(&mut buf)?;
            let sender = take_gossip(&mut buf)?;
            let count = take_u32(&mut buf)? as usize;
            if count > 4096 {
                return Err("too many gossip entries".into());
            }
            let mut others = Vec::with_capacity(count);
            for _ in 0..count {
                others.push(take_gossip(&mut buf)?);
            }
            BusPacket::Gossip {
                kind,
                epoch,
                sender,
                others,
            }
        }
        MsgKind::Fail => BusPacket::Fail {
            failed_id: take_str(&mut buf)?,
            reporter_id: take_str(&mut buf)?,
            epoch: take_u64(&mut buf)?,
        },
        MsgKind::MfStart => BusPacket::MfStart {
            sender_id: take_str(&mut buf)?,
            epoch: take_u64(&mut buf)?,
        },
        MsgKind::MfAck => BusPacket::MfAck {
            master_offset: take_u64(&mut buf)?,
        },
        MsgKind::FailoverAuthReq => {
            let sender_id = take_str(&mut buf)?;
            let epoch = take_u64(&mut buf)?;
            let master_id = take_str(&mut buf)?;
            let master_config_epoch = take_u64(&mut buf)?;
            let repl_offset = take_u64(&mut buf)?;
            let manual = take_u8(&mut buf)? != 0;
            BusPacket::FailoverAuthReq {
                sender_id,
                req: AuthRequest {
                    epoch,
                    master_id,
                    master_config_epoch,
                    repl_offset,
                    manual,
                },
            }
        }
        MsgKind::FailoverAuthAck => BusPacket::FailoverAuthAck {
            voter_id: take_str(&mut buf)?,
            epoch: take_u64(&mut buf)?,
            candidate_id: take_str(&mut buf)?,
        },
    };
    if !buf.is_empty() {
        return Err("trailing bytes in cluster bus frame".into());
    }
    Ok(pkt)
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u16(out, s.len().min(u16::MAX as usize) as u16);
    out.extend_from_slice(&s.as_bytes()[..s.len().min(u16::MAX as usize)]);
}
fn put_gossip(out: &mut Vec<u8>, g: &GossipEntry) {
    put_str(out, &g.id);
    put_str(out, &g.ip);
    put_u16(out, g.port);
    put_u16(out, g.bus_port);
    out.push(match g.role {
        NodeRole::Primary => 0,
        NodeRole::Replica => 1,
    });
    match &g.master_id {
        Some(m) => {
            out.push(1);
            put_str(out, m);
        }
        None => out.push(0),
    }
    put_u64(out, g.config_epoch);
    let flags = u8::from(g.fail) | (u8::from(g.pfail) << 1);
    out.push(flags);
    put_u64(out, g.repl_offset);
    put_u16(out, g.slot_ranges.len().min(u16::MAX as usize) as u16);
    for &(s, e) in g.slot_ranges.iter().take(u16::MAX as usize) {
        put_u16(out, s);
        put_u16(out, e);
    }
}

fn take_u8(buf: &mut &[u8]) -> Result<u8, String> {
    let b = *buf.first().ok_or("truncated cluster frame")?;
    *buf = &buf[1..];
    Ok(b)
}
fn take_u16(buf: &mut &[u8]) -> Result<u16, String> {
    if buf.len() < 2 {
        return Err("truncated cluster frame".into());
    }
    let v = u16::from_le_bytes(buf[..2].try_into().unwrap());
    *buf = &buf[2..];
    Ok(v)
}
fn take_u32(buf: &mut &[u8]) -> Result<u32, String> {
    if buf.len() < 4 {
        return Err("truncated cluster frame".into());
    }
    let v = u32::from_le_bytes(buf[..4].try_into().unwrap());
    *buf = &buf[4..];
    Ok(v)
}
fn take_u64(buf: &mut &[u8]) -> Result<u64, String> {
    if buf.len() < 8 {
        return Err("truncated cluster frame".into());
    }
    let v = u64::from_le_bytes(buf[..8].try_into().unwrap());
    *buf = &buf[8..];
    Ok(v)
}
fn take_str(buf: &mut &[u8]) -> Result<String, String> {
    let len = take_u16(buf)? as usize;
    if buf.len() < len {
        return Err("truncated cluster string".into());
    }
    let s = std::str::from_utf8(&buf[..len])
        .map_err(|_| "invalid utf8 in cluster frame")?
        .to_string();
    *buf = &buf[len..];
    Ok(s)
}
fn take_gossip(buf: &mut &[u8]) -> Result<GossipEntry, String> {
    let id = take_str(buf)?;
    let ip = take_str(buf)?;
    let port = take_u16(buf)?;
    let bus_port = take_u16(buf)?;
    let role = match take_u8(buf)? {
        0 => NodeRole::Primary,
        1 => NodeRole::Replica,
        _ => return Err("invalid node role".into()),
    };
    let has_master = take_u8(buf)? != 0;
    let master_id = if has_master {
        Some(take_str(buf)?)
    } else {
        None
    };
    let config_epoch = take_u64(buf)?;
    let flags = take_u8(buf)?;
    let fail = (flags & 1) != 0;
    let pfail = (flags & 2) != 0;
    let repl_offset = take_u64(buf)?;
    let n_ranges = take_u16(buf)? as usize;
    if n_ranges > 16384 {
        return Err("too many slot ranges".into());
    }
    let mut slot_ranges = Vec::with_capacity(n_ranges);
    for _ in 0..n_ranges {
        slot_ranges.push((take_u16(buf)?, take_u16(buf)?));
    }
    Ok(GossipEntry {
        id,
        ip,
        port,
        bus_port,
        role,
        master_id,
        config_epoch,
        pfail,
        fail,
        repl_offset,
        slot_ranges,
    })
}

async fn read_frame(stream: &mut TcpStream) -> io::Result<BusPacket> {
    let mut hdr = [0u8; 10];
    stream.read_exact(&mut hdr).await?;
    if &hdr[..4] != MAGIC || hdr[4] != PROTO_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid cluster bus header",
        ));
    }
    let kind = MsgKind::from_u8(hdr[5]).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "unknown cluster bus msg kind")
    })?;
    let len = u32::from_le_bytes(hdr[6..10].try_into().unwrap()) as usize;
    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "cluster bus frame too large",
        ));
    }
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await?;
    decode_packet(kind, &body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn handle_incoming_packet(shared: &Shared, pkt: BusPacket) -> Option<Vec<u8>> {
    shared.cluster.stats_messages_received.fetch_add(1, Relaxed);
    match pkt {
        BusPacket::Gossip {
            kind,
            epoch,
            sender,
            others,
        } => {
            shared.cluster.apply_gossip(
                shared,
                epoch,
                &sender,
                &others,
                matches!(
                    kind,
                    MsgKind::Meet | MsgKind::Ping | MsgKind::Pong | MsgKind::Update
                ),
            );
            if matches!(kind, MsgKind::Meet | MsgKind::Ping) {
                let (my_epoch, me, peers) = shared.cluster.gossip_snapshot(shared);
                Some(encode_frame(&BusPacket::Gossip {
                    kind: MsgKind::Pong,
                    epoch: my_epoch,
                    sender: me,
                    others: peers,
                }))
            } else {
                None
            }
        }
        BusPacket::Fail {
            failed_id,
            reporter_id,
            epoch,
        } => {
            shared
                .cluster
                .apply_fail_notice(&failed_id, &reporter_id, epoch);
            None
        }
        BusPacket::MfStart { sender_id, .. } => {
            let _ = sender_id;
            let offset = shared.repl.master_offset();
            Some(encode_frame(&BusPacket::MfAck {
                master_offset: offset,
            }))
        }
        BusPacket::MfAck { master_offset } => {
            shared.cluster.handle_mf_ack(shared, master_offset);
            None
        }
        BusPacket::FailoverAuthReq { sender_id, req } => shared
            .cluster
            .handle_auth_request(&sender_id, &req)
            .map(|(voter_id, epoch, candidate_id)| {
                encode_frame(&BusPacket::FailoverAuthAck {
                    voter_id,
                    epoch,
                    candidate_id,
                })
            }),
        BusPacket::FailoverAuthAck {
            voter_id,
            epoch,
            candidate_id,
        } => {
            shared
                .cluster
                .handle_auth_ack(shared, &voter_id, epoch, &candidate_id);
            None
        }
    }
}

async fn serve_bus_conn(mut stream: TcpStream, shared: Arc<Shared>) {
    let _ = stream.set_nodelay(true);
    loop {
        let pkt = match read_frame(&mut stream).await {
            Ok(p) => p,
            Err(_) => return,
        };
        if let Some(reply) = handle_incoming_packet(&shared, pkt) {
            if stream.write_all(&reply).await.is_err() {
                return;
            }
            shared.cluster.stats_messages_sent.fetch_add(1, Relaxed);
        }
    }
}

struct PeerClient {
    tx: mpsc::UnboundedSender<Vec<u8>>,
}

fn spawn_peer_client(
    ip: String,
    bus_port: u16,
    shared: Arc<Shared>,
    mut stop: watch::Receiver<bool>,
) -> PeerClient {
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    tokio::spawn(async move {
        let mut stream: Option<TcpStream> = None;
        loop {
            if *stop.borrow() {
                return;
            }
            tokio::select! {
                _ = stop.changed() => return,
                msg = rx.recv() => {
                    let Some(first) = msg else { return };
                    let mut pending = vec![first];
                    while let Ok(more) = rx.try_recv() {
                        pending.push(more);
                    }
                    if stream.is_none() {
                        match tokio::time::timeout(IO_TIMEOUT, TcpStream::connect((ip.as_str(), bus_port))).await {
                            Ok(Ok(s)) => {
                                let _ = s.set_nodelay(true);
                                stream = Some(s);
                            }
                            _ => {
                                shared.cluster.mark_peer_io_error(&ip, bus_port);
                                continue;
                            }
                        }
                    }
                    if let Some(s) = stream.as_mut() {
                        let mut failed = false;
                        for bytes in &pending {
                            if tokio::time::timeout(IO_TIMEOUT, s.write_all(bytes)).await.is_err() {
                                failed = true;
                                break;
                            }
                            shared.cluster.stats_messages_sent.fetch_add(1, Relaxed);
                        }
                        if failed {
                            stream = None;
                            shared.cluster.mark_peer_io_error(&ip, bus_port);
                        }
                    }
                }
                read_res = async {
                    match stream.as_mut() {
                        Some(s) => read_frame(s).await,
                        None => std::future::pending().await,
                    }
                } => {
                    match read_res {
                        Ok(pkt) => {
                            if let Some(reply) = handle_incoming_packet(&shared, pkt)
                                && let Some(s) = stream.as_mut()
                                && s.write_all(&reply).await.is_err()
                            {
                                stream = None;
                                shared.cluster.mark_peer_io_error(&ip, bus_port);
                            }
                        }
                        Err(_) => {
                            stream = None;
                            shared.cluster.mark_peer_io_error(&ip, bus_port);
                        }
                    }
                }
            }
        }
    });
    PeerClient { tx }
}

/// Runs the cluster bus listener and periodic gossip/failover cron loop.
pub async fn cluster_bus_task(
    listener: TcpListener,
    shared: Arc<Shared>,
    mut stop: watch::Receiver<bool>,
) {
    let mut peers: HashMap<(String, u16), PeerClient> = HashMap::new();
    let tick_ms = (shared.cluster.node_timeout_ms() / 10).clamp(15, 50);
    let mut tick = tokio::time::interval(Duration::from_millis(tick_ms));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let send_to = |peers: &mut HashMap<(String, u16), PeerClient>,
                   stop_rx: &watch::Receiver<bool>,
                   addr: &(String, u16),
                   frame: Vec<u8>| {
        if addr.1 == 0 {
            return;
        }
        let client = peers.entry(addr.clone()).or_insert_with(|| {
            spawn_peer_client(addr.0.clone(), addr.1, Arc::clone(&shared), stop_rx.clone())
        });
        if let Err(tokio::sync::mpsc::error::SendError(returned)) = client.tx.send(frame) {
            let fresh =
                spawn_peer_client(addr.0.clone(), addr.1, Arc::clone(&shared), stop_rx.clone());
            let _ = fresh.tx.send(returned);
            peers.insert(addr.clone(), fresh);
        }
    };

    loop {
        tokio::select! {
            _ = stop.changed() => return,
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _)) => {
                        let s_shared = Arc::clone(&shared);
                        tokio::spawn(async move {
                            serve_bus_conn(stream, s_shared).await;
                        });
                    }
                    Err(e) => {
                        debug!(error = %e, "cluster bus accept failed");
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }
            }
            _ = tick.tick() => {
                run_cron_step(&shared, &mut peers, &stop, &send_to);
            }
            _ = shared.cluster.bus_notify.notified() => {
                run_cron_step(&shared, &mut peers, &stop, &send_to);
            }
        }
    }
}

fn run_cron_step(
    shared: &Shared,
    peers: &mut HashMap<(String, u16), PeerClient>,
    stop: &watch::Receiver<bool>,
    send_to: &impl Fn(
        &mut HashMap<(String, u16), PeerClient>,
        &watch::Receiver<bool>,
        &(String, u16),
        Vec<u8>,
    ),
) {
    let actions = shared.cluster.cron_tick(shared);
    let need_gossip =
        !actions.meets.is_empty() || !actions.pings.is_empty() || actions.broadcast_update;
    if need_gossip {
        let (epoch, me, others) = shared.cluster.gossip_snapshot(shared);
        if !actions.meets.is_empty() {
            let frame = encode_frame(&BusPacket::Gossip {
                kind: MsgKind::Meet,
                epoch,
                sender: me.clone(),
                others: others.clone(),
            });
            for addr in &actions.meets {
                send_to(peers, stop, addr, frame.clone());
            }
        }
        if !actions.pings.is_empty() {
            let frame = encode_frame(&BusPacket::Gossip {
                kind: MsgKind::Ping,
                epoch,
                sender: me.clone(),
                others: others.clone(),
            });
            for addr in &actions.pings {
                send_to(peers, stop, addr, frame.clone());
            }
        }
        if actions.broadcast_update {
            let frame = encode_frame(&BusPacket::Gossip {
                kind: MsgKind::Update,
                epoch,
                sender: me,
                others,
            });
            for addr in &actions.all_peers {
                send_to(peers, stop, addr, frame.clone());
            }
        }
    }
    if !actions.fail_broadcasts.is_empty() {
        let epoch = shared.cluster.current_epoch();
        let my_id = shared.cluster.my_id().to_string();
        for failed_id in actions.fail_broadcasts {
            let frame = encode_frame(&BusPacket::Fail {
                failed_id,
                reporter_id: my_id.clone(),
                epoch,
            });
            for addr in &actions.all_peers {
                send_to(peers, stop, addr, frame.clone());
            }
        }
    }
    if let Some(addr) = actions.mf_start {
        let frame = encode_frame(&BusPacket::MfStart {
            sender_id: shared.cluster.my_id().to_string(),
            epoch: shared.cluster.current_epoch(),
        });
        send_to(peers, stop, &addr, frame);
    }
    if let Some(req) = actions.auth_req {
        let frame = encode_frame(&BusPacket::FailoverAuthReq {
            sender_id: shared.cluster.my_id().to_string(),
            req,
        });
        for addr in &actions.all_peers {
            send_to(peers, stop, addr, frame.clone());
        }
    }
}

/// Binds the cluster bus listener for `Server::bind`.
pub async fn bind_bus_listener(
    config: &Config,
    client_port: u16,
) -> io::Result<(TcpListener, u16)> {
    let bind_addr = config.bind.as_str();
    if let Some(explicit) = config.cluster_bus_port {
        let l = bind_tcp(bind_addr, explicit, config.tcp_backlog).await?;
        let port = l.local_addr()?.port();
        return Ok((l, port));
    }
    if config.port > 0 {
        let desired = config.port.checked_add(10_000).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "cluster bus port (port + 10000) overflows u16; set --cluster-bus-port",
            )
        })?;
        let l = bind_tcp(bind_addr, desired, config.tcp_backlog).await?;
        let port = l.local_addr()?.port();
        return Ok((l, port));
    }
    // Ephemeral `--port 0` (tests): try `client_port + 10000` if valid, otherwise fall back to port 0.
    if let Some(desired) = client_port.checked_add(10_000)
        && let Ok(l) = bind_tcp(bind_addr, desired, config.tcp_backlog).await
    {
        let port = l.local_addr()?.port();
        return Ok((l, port));
    }
    let l = bind_tcp(bind_addr, 0, config.tcp_backlog).await?;
    let port = l.local_addr()?.port();
    Ok((l, port))
}

async fn bind_tcp(host: &str, port: u16, backlog: u32) -> io::Result<TcpListener> {
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await?.collect();
    let mut last_err = None;
    for sock_addr in addrs {
        let socket = match sock_addr {
            SocketAddr::V4(_) => tokio::net::TcpSocket::new_v4()?,
            SocketAddr::V6(_) => tokio::net::TcpSocket::new_v6()?,
        };
        socket.set_reuseaddr(true)?;
        match socket.bind(sock_addr).and_then(|()| socket.listen(backlog)) {
            Ok(l) => return Ok(l),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("could not bind cluster bus at '{host}:{port}'"),
        )
    }))
}
