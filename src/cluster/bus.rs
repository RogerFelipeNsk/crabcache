//! Cluster Bus TCP listener and gossip / failover protocol.

use super::{AuthRequest, GossipEntry, GossipVersion, NodeRole};
use crate::acl::{hmac_sha256, secure_eq};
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
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tracing::debug;

const MAGIC: &[u8; 4] = b"CCBS";
const PROTO_VERSION: u8 = 1;
const PROTO_VERSION_AUTH: u8 = 2;
const HMAC_TAG_LEN: usize = 32;
const MAX_FRAME_LEN: usize = 4 * 1024 * 1024;
const READ_CHUNK_CAP: usize = 64 * 1024;
const MAX_BUS_CONNS: usize = 1024;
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
        /// Sender's snapshot stamp, appended after `others` (absent in older frames).
        version: Option<GossipVersion>,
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

fn encode_frame(pkt: &BusPacket, secret: Option<&[u8]>) -> Vec<u8> {
    let mut body = Vec::with_capacity(256);
    let kind = match pkt {
        BusPacket::Gossip {
            kind,
            epoch,
            sender,
            others,
            version,
        } => {
            put_u64(&mut body, *epoch);
            put_gossip(&mut body, sender);
            put_u32(&mut body, others.len() as u32);
            for g in others {
                put_gossip(&mut body, g);
            }
            if let Some(v) = version {
                put_u64(&mut body, v.incarnation);
                put_u64(&mut body, v.seq);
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

    let version = if secret.is_some() {
        PROTO_VERSION_AUTH
    } else {
        PROTO_VERSION
    };
    let extra = if secret.is_some() { HMAC_TAG_LEN } else { 0 };
    let mut frame = Vec::with_capacity(10 + body.len() + extra);
    frame.extend_from_slice(MAGIC);
    frame.push(version);
    frame.push(kind as u8);
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    if let Some(key) = secret {
        let tag = hmac_sha256(key, &[&frame]);
        frame.extend_from_slice(&tag);
    }
    frame
}

fn decode_packet(kind: MsgKind, mut buf: &[u8]) -> Result<BusPacket, String> {
    let pkt = match kind {
        MsgKind::Meet | MsgKind::Ping | MsgKind::Pong | MsgKind::Update => {
            let epoch = take_u64(&mut buf)?;
            let sender = take_gossip(&mut buf)?;
            let count = take_u32(&mut buf)? as usize;
            if count > 4096 || count > buf.len() / 24 {
                return Err("too many gossip entries".into());
            }
            let mut others = Vec::with_capacity(count);
            for _ in 0..count {
                others.push(take_gossip(&mut buf)?);
            }
            let version = if buf.is_empty() {
                None
            } else {
                Some(GossipVersion {
                    incarnation: take_u64(&mut buf)?,
                    seq: take_u64(&mut buf)?,
                })
            };
            BusPacket::Gossip {
                kind,
                epoch,
                sender,
                others,
                version,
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
    if !ip
        .parse::<std::net::IpAddr>()
        .is_ok_and(|addr| super::is_valid_cluster_ip(addr, true))
    {
        return Err("invalid ip address in gossip".into());
    }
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
    if n_ranges > 16384 || n_ranges > buf.len() / 4 {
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

async fn read_frame(
    stream: &mut TcpStream,
    secret: Option<&[u8]>,
    first_byte_timeout: Duration,
) -> io::Result<BusPacket> {
    let mut hdr = [0u8; 10];
    match tokio::time::timeout(first_byte_timeout, stream.read_exact(&mut hdr[..1])).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "cluster bus idle read timed out",
            ));
        }
    }

    let deadline = tokio::time::Instant::now() + IO_TIMEOUT;
    read_exact_with_deadline(stream, &mut hdr[1..], deadline).await?;

    let expected_ver = if secret.is_some() {
        PROTO_VERSION_AUTH
    } else {
        PROTO_VERSION
    };
    if &hdr[..4] != MAGIC || hdr[4] != expected_ver {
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

    let mut body = Vec::with_capacity(len.min(READ_CHUNK_CAP));
    while body.len() < len {
        let cur = body.len();
        let step = (len - cur).min(READ_CHUNK_CAP);
        body.resize(cur + step, 0);
        read_exact_with_deadline(stream, &mut body[cur..cur + step], deadline).await?;
    }

    if let Some(key) = secret {
        let mut tag = [0u8; HMAC_TAG_LEN];
        read_exact_with_deadline(stream, &mut tag, deadline).await?;
        let expected_tag = hmac_sha256(key, &[&hdr, &body]);
        if !secure_eq(&expected_tag, &tag) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "invalid cluster bus mac",
            ));
        }
    }

    decode_packet(kind, &body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

async fn read_exact_with_deadline(
    stream: &mut TcpStream,
    buf: &mut [u8],
    deadline: tokio::time::Instant,
) -> io::Result<()> {
    let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
    if rem.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "cluster bus frame read timed out",
        ));
    }
    match tokio::time::timeout(rem, stream.read_exact(buf)).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "cluster bus frame read timed out",
        )),
    }
}

fn handle_incoming_packet(
    shared: &Shared,
    pkt: BusPacket,
    peer_node_id: Option<&str>,
) -> Option<Vec<u8>> {
    shared.cluster.stats_messages_received.fetch_add(1, Relaxed);
    let secret = shared.cluster.bus_secret();
    match pkt {
        BusPacket::Gossip {
            kind,
            epoch,
            sender,
            others,
            version,
        } => {
            if let Some(bound) = peer_node_id
                && bound != sender.id
            {
                return None;
            }
            shared.cluster.apply_gossip_versioned(
                shared,
                epoch,
                &sender,
                &others,
                matches!(
                    kind,
                    MsgKind::Meet | MsgKind::Ping | MsgKind::Pong | MsgKind::Update
                ),
                version,
            );
            if matches!(kind, MsgKind::Meet | MsgKind::Ping) {
                let (my_epoch, me, peers, my_version) = shared.cluster.gossip_snapshot(shared);
                Some(encode_frame(
                    &BusPacket::Gossip {
                        kind: MsgKind::Pong,
                        epoch: my_epoch,
                        sender: me,
                        others: peers,
                        version: Some(my_version),
                    },
                    secret,
                ))
            } else {
                None
            }
        }
        BusPacket::Fail {
            failed_id,
            reporter_id,
            epoch,
        } => {
            let bound = peer_node_id?;
            if bound != reporter_id {
                return None;
            }
            shared
                .cluster
                .apply_fail_notice(&failed_id, &reporter_id, epoch);
            None
        }
        BusPacket::MfStart { sender_id, .. } => {
            let bound = peer_node_id?;
            if bound != sender_id {
                return None;
            }
            let offset = shared.repl.master_offset();
            Some(encode_frame(
                &BusPacket::MfAck {
                    master_offset: offset,
                },
                secret,
            ))
        }
        BusPacket::MfAck { master_offset } => {
            peer_node_id?;
            shared.cluster.handle_mf_ack(shared, master_offset);
            None
        }
        BusPacket::FailoverAuthReq { sender_id, req } => {
            let bound = peer_node_id?;
            if bound != sender_id {
                return None;
            }
            shared.cluster.handle_auth_request(&sender_id, &req).map(
                |(voter_id, epoch, candidate_id)| {
                    encode_frame(
                        &BusPacket::FailoverAuthAck {
                            voter_id,
                            epoch,
                            candidate_id,
                        },
                        secret,
                    )
                },
            )
        }
        BusPacket::FailoverAuthAck {
            voter_id,
            epoch,
            candidate_id,
        } => {
            let bound = peer_node_id?;
            if bound != voter_id {
                return None;
            }
            shared
                .cluster
                .handle_auth_ack(shared, &voter_id, epoch, &candidate_id);
            None
        }
    }
}

async fn serve_bus_conn(mut stream: TcpStream, shared: Arc<Shared>, _permit: OwnedSemaphorePermit) {
    let _ = stream.set_nodelay(true);
    let secret = shared.cluster.bus_secret().map(<[u8]>::to_vec);
    let idle_timeout = Duration::from_millis((shared.cluster.node_timeout_ms() * 2).max(10_000));
    let mut peer_node_id: Option<String> = None;
    loop {
        let pkt = match read_frame(&mut stream, secret.as_deref(), idle_timeout).await {
            Ok(p) => p,
            Err(_) => return,
        };
        if let BusPacket::Gossip { ref sender, .. } = pkt {
            if let Some(bound) = peer_node_id.as_deref() {
                if bound != sender.id {
                    return;
                }
            } else {
                peer_node_id = Some(sender.id.clone());
            }
        } else if peer_node_id.is_none() {
            tracing::debug!("rejecting cluster bus control packet before gossip handshake");
            return;
        }
        if let Some(reply) = handle_incoming_packet(&shared, pkt, peer_node_id.as_deref()) {
            if tokio::time::timeout(IO_TIMEOUT, stream.write_all(&reply))
                .await
                .is_err()
            {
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
        let mut peer_node_id: Option<String> = None;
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
                        peer_node_id = None;
                        match tokio::time::timeout(IO_TIMEOUT, TcpStream::connect((ip.as_str(), bus_port))).await {
                            Ok(Ok(mut s)) => {
                                let _ = s.set_nodelay(true);
                                // Always open new outbound peer links with an authenticated Ping handshake
                                // so the remote listener binds `peer_node_id` before any control frame.
                                let (epoch, sender, others, version) =
                                    shared.cluster.gossip_snapshot(&shared);
                                let handshake = encode_frame(
                                    &BusPacket::Gossip {
                                        kind: MsgKind::Ping,
                                        epoch,
                                        sender,
                                        others,
                                        version: Some(version),
                                    },
                                    shared.cluster.bus_secret(),
                                );
                                if tokio::time::timeout(IO_TIMEOUT, s.write_all(&handshake))
                                    .await
                                    .is_err()
                                {
                                    shared.cluster.mark_peer_io_error(&ip, bus_port);
                                    continue;
                                }
                                shared.cluster.stats_messages_sent.fetch_add(1, Relaxed);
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
                            peer_node_id = None;
                            shared.cluster.mark_peer_io_error(&ip, bus_port);
                        }
                    }
                }
                read_res = async {
                    match stream.as_mut() {
                        Some(s) => {
                            let idle_timeout = Duration::from_millis(
                                (shared.cluster.node_timeout_ms() * 2).max(10_000),
                            );
                            read_frame(s, shared.cluster.bus_secret(), idle_timeout).await
                        }
                        None => std::future::pending().await,
                    }
                } => {
                    match read_res {
                        Ok(pkt) => {
                            if let BusPacket::Gossip { ref sender, .. } = pkt {
                                if let Some(bound) = peer_node_id.as_deref() {
                                    if bound != sender.id {
                                        stream = None;
                                        peer_node_id = None;
                                        shared.cluster.mark_peer_io_error(&ip, bus_port);
                                        continue;
                                    }
                                } else {
                                    peer_node_id = Some(sender.id.clone());
                                }
                            } else if peer_node_id.is_none() {
                                stream = None;
                                peer_node_id = None;
                                shared.cluster.mark_peer_io_error(&ip, bus_port);
                                continue;
                            }
                            if let Some(reply) = handle_incoming_packet(&shared, pkt, peer_node_id.as_deref())
                                && let Some(s) = stream.as_mut()
                                && !matches!(
                                    tokio::time::timeout(IO_TIMEOUT, s.write_all(&reply)).await,
                                    Ok(Ok(()))
                                )
                            {
                                stream = None;
                                peer_node_id = None;
                                shared.cluster.mark_peer_io_error(&ip, bus_port);
                            }
                        }
                        Err(_) => {
                            stream = None;
                            peer_node_id = None;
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
    let conn_sem = Arc::new(Semaphore::new(MAX_BUS_CONNS));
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
                        let Ok(permit) = Arc::clone(&conn_sem).try_acquire_owned() else {
                            drop(stream);
                            continue;
                        };
                        let s_shared = Arc::clone(&shared);
                        tokio::spawn(async move {
                            serve_bus_conn(stream, s_shared, permit).await;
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
    peers.retain(|addr, _| actions.active_peers.contains(addr));
    let secret = shared.cluster.bus_secret();
    let need_gossip =
        !actions.meets.is_empty() || !actions.pings.is_empty() || actions.broadcast_update;
    if need_gossip {
        let (epoch, me, others, version) = shared.cluster.gossip_snapshot(shared);
        if !actions.meets.is_empty() {
            let frame = encode_frame(
                &BusPacket::Gossip {
                    kind: MsgKind::Meet,
                    epoch,
                    sender: me.clone(),
                    others: others.clone(),
                    version: Some(version),
                },
                secret,
            );
            for addr in &actions.meets {
                send_to(peers, stop, addr, frame.clone());
            }
        }
        if !actions.pings.is_empty() {
            let frame = encode_frame(
                &BusPacket::Gossip {
                    kind: MsgKind::Ping,
                    epoch,
                    sender: me.clone(),
                    others: others.clone(),
                    version: Some(version),
                },
                secret,
            );
            for addr in &actions.pings {
                send_to(peers, stop, addr, frame.clone());
            }
        }
        if actions.broadcast_update {
            let frame = encode_frame(
                &BusPacket::Gossip {
                    kind: MsgKind::Update,
                    epoch,
                    sender: me,
                    others,
                    version: Some(version),
                },
                secret,
            );
            for addr in &actions.all_peers {
                send_to(peers, stop, addr, frame.clone());
            }
        }
    }
    if !actions.fail_broadcasts.is_empty() {
        let epoch = shared.cluster.current_epoch();
        let my_id = shared.cluster.my_id().to_string();
        for failed_id in actions.fail_broadcasts {
            let frame = encode_frame(
                &BusPacket::Fail {
                    failed_id,
                    reporter_id: my_id.clone(),
                    epoch,
                },
                secret,
            );
            for addr in &actions.all_peers {
                send_to(peers, stop, addr, frame.clone());
            }
        }
    }
    if let Some(addr) = actions.mf_start {
        let frame = encode_frame(
            &BusPacket::MfStart {
                sender_id: shared.cluster.my_id().to_string(),
                epoch: shared.cluster.current_epoch(),
            },
            secret,
        );
        send_to(peers, stop, &addr, frame);
    }
    if let Some(req) = actions.auth_req {
        let frame = encode_frame(
            &BusPacket::FailoverAuthReq {
                sender_id: shared.cluster.my_id().to_string(),
                req,
            },
            secret,
        );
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
    let cfg_port = config.effective_port();
    let bind_addr = config.cluster_bus_bind.as_deref().unwrap_or(&config.bind);
    if let Some(explicit) = config.cluster_bus_port {
        let l = bind_tcp(bind_addr, explicit, config.tcp_backlog).await?;
        let port = l.local_addr()?.port();
        return Ok((l, port));
    }
    if cfg_port > 0 {
        let desired = cfg_port.checked_add(10_000).ok_or_else(|| {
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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn sample_gossip(ip: &str) -> GossipEntry {
        GossipEntry {
            id: "node-1".into(),
            ip: ip.into(),
            port: 6379,
            bus_port: 16379,
            role: NodeRole::Primary,
            master_id: None,
            config_epoch: 1,
            pfail: false,
            fail: false,
            repl_offset: 0,
            slot_ranges: vec![(0, 100)],
        }
    }

    #[tokio::test]
    async fn gossip_version_roundtrips_and_unversioned_frames_still_decode() {
        let secret = b"super-cluster-secret";
        let version = GossipVersion {
            incarnation: 0xDEAD_BEEF,
            seq: 42,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (cli, srv) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut cli = cli.unwrap();
        let (mut srv, _) = srv.unwrap();
        for sent in [Some(version), None] {
            let frame = encode_frame(
                &BusPacket::Gossip {
                    kind: MsgKind::Ping,
                    epoch: 3,
                    sender: sample_gossip("127.0.0.2"),
                    others: vec![sample_gossip("127.0.0.3")],
                    version: sent,
                },
                Some(secret),
            );
            cli.write_all(&frame).await.unwrap();
            let BusPacket::Gossip {
                version: got,
                others,
                ..
            } = read_frame(&mut srv, Some(secret), IO_TIMEOUT)
                .await
                .unwrap()
            else {
                panic!("expected gossip packet");
            };
            assert_eq!(got, sent);
            assert_eq!(others.len(), 1);
        }
    }

    #[tokio::test]
    async fn bus_hmac_accepts_valid_secret_and_rejects_unauth_or_tampered() {
        let secret = b"super-cluster-secret";
        let pkt = BusPacket::Fail {
            failed_id: "n2".into(),
            reporter_id: "n1".into(),
            epoch: 7,
        };
        let valid_frame = encode_frame(&pkt, Some(secret));
        let unauth_frame = encode_frame(&pkt, None);
        let mut tampered_frame = valid_frame.clone();
        let last = tampered_frame.len() - 1;
        tampered_frame[last] ^= 0xff;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        // 1. Valid secret succeeds.
        let (cli, srv) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut cli = cli.unwrap();
        let (mut srv, _) = srv.unwrap();
        cli.write_all(&valid_frame).await.unwrap();
        let parsed = read_frame(&mut srv, Some(secret), IO_TIMEOUT)
            .await
            .unwrap();
        assert!(matches!(parsed, BusPacket::Fail { epoch: 7, .. }));

        // 2. Unauthenticated (v1) frame rejected when secret is configured.
        let (cli, srv) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut cli = cli.unwrap();
        let (mut srv, _) = srv.unwrap();
        cli.write_all(&unauth_frame).await.unwrap();
        let err = read_frame(&mut srv, Some(secret), IO_TIMEOUT)
            .await
            .err()
            .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // 3. Tampered MAC rejected with PermissionDenied.
        let (cli, srv) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut cli = cli.unwrap();
        let (mut srv, _) = srv.unwrap();
        cli.write_all(&tampered_frame).await.unwrap();
        let err = read_frame(&mut srv, Some(secret), IO_TIMEOUT)
            .await
            .err()
            .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[tokio::test]
    async fn read_frame_rejects_oversized_and_times_out_partial_frames() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        // 1. Oversized frame length (> MAX_FRAME_LEN) rejected immediately from 10-byte header.
        let (cli, srv) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut cli = cli.unwrap();
        let (mut srv, _) = srv.unwrap();
        let mut hdr = Vec::new();
        hdr.extend_from_slice(MAGIC);
        hdr.push(PROTO_VERSION);
        hdr.push(MsgKind::Ping as u8);
        hdr.extend_from_slice(&((MAX_FRAME_LEN as u32) + 1).to_le_bytes());
        cli.write_all(&hdr).await.unwrap();
        let err = read_frame(&mut srv, None, IO_TIMEOUT).await.err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // 2. Partial body with 4 MiB header stalls and times out cleanly (~2s IO_TIMEOUT) without OOM.
        let (cli, srv) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut cli = cli.unwrap();
        let (mut srv, _) = srv.unwrap();
        let mut hdr = Vec::new();
        hdr.extend_from_slice(MAGIC);
        hdr.push(PROTO_VERSION);
        hdr.push(MsgKind::Ping as u8);
        hdr.extend_from_slice(&(MAX_FRAME_LEN as u32).to_le_bytes());
        cli.write_all(&hdr).await.unwrap();
        cli.write_all(&[1u8; 32]).await.unwrap();
        let err = read_frame(&mut srv, None, IO_TIMEOUT).await.err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        drop(cli);
    }

    #[test]
    fn take_gossip_rejects_dns_hostnames() {
        let bad = sample_gossip("internal.metadata.local");
        let mut body = Vec::new();
        put_u64(&mut body, 1);
        put_gossip(&mut body, &bad);
        put_u32(&mut body, 0);
        assert!(decode_packet(MsgKind::Meet, &body).is_err());

        let good = sample_gossip("127.0.0.1");
        let mut body = Vec::new();
        put_u64(&mut body, 1);
        put_gossip(&mut body, &good);
        put_u32(&mut body, 0);
        assert!(decode_packet(MsgKind::Meet, &body).is_ok());
    }

    #[test]
    fn peer_identity_binding_rejects_spoofed_fail_and_vote_claims() {
        let cfg = Config::parse_from([
            "crabcache",
            "--cluster-enabled",
            "true",
            "--cluster-secret",
            "test-cluster-secret",
            "--port",
            "0",
        ]);
        let shared = Arc::new(Shared::try_new(cfg).unwrap());

        // Seed nodes p2 and p3 as slot-owning primaries and rep as replica of p2.
        let p2 = GossipEntry {
            id: "p2".into(),
            ip: "127.0.0.2".into(),
            port: 7002,
            bus_port: 17002,
            role: NodeRole::Primary,
            master_id: None,
            config_epoch: 1,
            pfail: false,
            fail: false,
            repl_offset: 0,
            slot_ranges: vec![(0, 8191)],
        };
        let p3 = GossipEntry {
            id: "p3".into(),
            ip: "127.0.0.3".into(),
            port: 7003,
            bus_port: 17003,
            role: NodeRole::Primary,
            master_id: None,
            config_epoch: 1,
            pfail: false,
            fail: false,
            repl_offset: 0,
            slot_ranges: vec![(8192, 16383)],
        };
        shared.cluster.apply_gossip(&shared, 1, &p2, &[p3], true);

        // Spoofed Fail claiming reporter_id="p3" on a connection bound to "p2" must be ignored.
        let pkt = BusPacket::Fail {
            failed_id: "p3".into(),
            reporter_id: "p3".into(),
            epoch: 2,
        };
        assert!(handle_incoming_packet(&shared, pkt, Some("p2")).is_none());

        // Spoofed Gossip claiming sender.id="p3" on a connection bound to "p2" must be rejected.
        let spoof_gossip = BusPacket::Gossip {
            kind: MsgKind::Ping,
            epoch: 2,
            sender: GossipEntry {
                id: "p3".into(),
                ..sample_gossip("127.0.0.3")
            },
            others: vec![],
            version: None,
        };
        assert!(handle_incoming_packet(&shared, spoof_gossip, Some("p2")).is_none());

        // Spoofed FailoverAuthReq claiming sender_id="rep" on connection bound to "p2" is rejected.
        let spoof_req = BusPacket::FailoverAuthReq {
            sender_id: "rep".into(),
            req: AuthRequest {
                epoch: 2,
                master_id: "p2".into(),
                master_config_epoch: 1,
                repl_offset: 0,
                manual: true,
            },
        };
        assert!(handle_incoming_packet(&shared, spoof_req, Some("p2")).is_none());

        // Control frames before any gossip handshake (peer_node_id == None) must be rejected.
        let unbound_fail = BusPacket::Fail {
            failed_id: "p2".into(),
            reporter_id: "p3".into(),
            epoch: 2,
        };
        assert!(handle_incoming_packet(&shared, unbound_fail, None).is_none());

        let unbound_req = BusPacket::FailoverAuthReq {
            sender_id: "rep".into(),
            req: AuthRequest {
                epoch: 2,
                master_id: "p2".into(),
                master_config_epoch: 1,
                repl_offset: 0,
                manual: false,
            },
        };
        assert!(handle_incoming_packet(&shared, unbound_req, None).is_none());

        let unbound_ack = BusPacket::FailoverAuthAck {
            voter_id: "p3".into(),
            epoch: 2,
            candidate_id: "rep".into(),
        };
        assert!(handle_incoming_packet(&shared, unbound_ack, None).is_none());
    }

    #[tokio::test]
    async fn serve_bus_conn_closes_on_first_frame_non_gossip() {
        let cfg = Config::parse_from([
            "crabcache",
            "--cluster-enabled",
            "true",
            "--cluster-secret",
            "test-cluster-secret",
            "--port",
            "0",
        ]);
        let shared = Arc::new(Shared::try_new(cfg).unwrap());
        let sem = Arc::new(Semaphore::new(4));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (cli, srv) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut cli = cli.unwrap();
        let (srv, _) = srv.unwrap();
        let permit = sem.try_acquire_owned().unwrap();
        let srv_task = tokio::spawn(serve_bus_conn(srv, Arc::clone(&shared), permit));

        let frame = encode_frame(
            &BusPacket::FailoverAuthReq {
                sender_id: "rep".into(),
                req: AuthRequest {
                    epoch: 2,
                    master_id: shared.cluster.my_id().to_string(),
                    master_config_epoch: 1,
                    repl_offset: 0,
                    manual: true,
                },
            },
            shared.cluster.bus_secret(),
        );
        cli.write_all(&frame).await.unwrap();
        // Server must close connection immediately without replying.
        let mut buf = [0u8; 16];
        let n = tokio::time::timeout(IO_TIMEOUT, cli.read(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(n, 0);
        srv_task.await.unwrap();
    }
}
