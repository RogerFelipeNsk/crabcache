//! Minimal HTTP/1.1 observability listener for `/metrics` (Prometheus) and `/healthz`.
//!
//! Runs directly on `tokio::net::TcpListener` with strict request size and read timeouts, avoiding
//! external HTTP framework dependencies.

use crate::commands::Shared;
use crate::memory_os;
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tracing::debug;

const MAX_REQ_BYTES: usize = 8 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(5);

pub async fn serve(listener: TcpListener, shared: Arc<Shared>) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let shared = Arc::clone(&shared);
                tokio::spawn(async move {
                    if let Err(e) = handle_connection(stream, &shared).await {
                        debug!(error = %e, "metrics http connection closed");
                    }
                });
            }
            Err(e) => {
                debug!(error = %e, "metrics accept failed");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }
}

async fn handle_connection(mut stream: TcpStream, shared: &Shared) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let read_res = tokio::time::timeout(READ_TIMEOUT, async {
        loop {
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                return Ok(true);
            }
            if buf.len() >= MAX_REQ_BYTES {
                return Ok(false);
            }
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                return Ok(buf.windows(4).any(|w| w == b"\r\n\r\n"));
            }
            let take = n.min(MAX_REQ_BYTES - buf.len());
            buf.extend_from_slice(&chunk[..take]);
            if n > take && !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                return Ok(false);
            }
        }
    })
    .await;

    let complete = match read_res {
        Ok(Ok(ok)) => ok,
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            write_response(
                &mut stream,
                "408 Request Timeout",
                "text/plain; charset=utf-8",
                "",
                b"request timeout\n",
            )
            .await?;
            return Ok(());
        }
    };

    if !complete {
        let status = if buf.len() >= MAX_REQ_BYTES {
            "431 Request Header Fields Too Large"
        } else {
            "400 Bad Request"
        };
        write_response(
            &mut stream,
            status,
            "text/plain; charset=utf-8",
            "",
            b"invalid request\n",
        )
        .await?;
        return Ok(());
    }

    let Some(line_end) = buf.windows(2).position(|w| w == b"\r\n") else {
        write_response(
            &mut stream,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            "",
            b"bad request\n",
        )
        .await?;
        return Ok(());
    };
    let Ok(line) = std::str::from_utf8(&buf[..line_end]) else {
        write_response(
            &mut stream,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            "",
            b"bad request\n",
        )
        .await?;
        return Ok(());
    };
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        write_response(
            &mut stream,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            "",
            b"bad request\n",
        )
        .await?;
        return Ok(());
    };
    if parts.next().is_some() || !version.starts_with("HTTP/1.") {
        write_response(
            &mut stream,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            "",
            b"bad request\n",
        )
        .await?;
        return Ok(());
    }

    let path = target.split('?').next().unwrap_or(target);
    match path {
        "/healthz" => {
            if method != "GET" {
                write_response(
                    &mut stream,
                    "405 Method Not Allowed",
                    "text/plain; charset=utf-8",
                    "Allow: GET\r\n",
                    b"method not allowed\n",
                )
                .await
            } else if shared.persist.loading() {
                write_response(
                    &mut stream,
                    "503 Service Unavailable",
                    "text/plain; charset=utf-8",
                    "",
                    b"loading\n",
                )
                .await
            } else {
                write_response(
                    &mut stream,
                    "200 OK",
                    "text/plain; charset=utf-8",
                    "",
                    b"ok\n",
                )
                .await
            }
        }
        "/metrics" => {
            if method != "GET" {
                write_response(
                    &mut stream,
                    "405 Method Not Allowed",
                    "text/plain; charset=utf-8",
                    "Allow: GET\r\n",
                    b"method not allowed\n",
                )
                .await
            } else {
                let body = render_prometheus(shared);
                write_response(
                    &mut stream,
                    "200 OK",
                    "text/plain; version=0.0.4; charset=utf-8",
                    "",
                    body.as_bytes(),
                )
                .await
            }
        }
        _ => {
            write_response(
                &mut stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                "",
                b"not found\n",
            )
            .await
        }
    }
}

async fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

pub fn render_prometheus(shared: &Shared) -> String {
    let st = &shared.stats;
    let (keys, _, stats) = shared.db.summary();
    let pack = shared.db.pack_summary();
    let (p95_us, p99_us) = shared.db.codec.latency_percentiles_us();
    let net_saved = shared.db.net_compression_savings_bytes();
    let used_mem = shared.db.used_memory();
    let rss = memory_os::resident_size();
    let max_mem = shared.db.maxmemory();
    let max_rss = shared.db.maxmemory_rss();
    let p = &shared.persist;

    let mut out = String::with_capacity(2048);
    let gauge = |out: &mut String, name: &str, help: &str, val: i64| {
        let _ = writeln!(out, "# HELP {name} {help}");
        let _ = writeln!(out, "# TYPE {name} gauge");
        let _ = writeln!(out, "{name} {val}");
    };
    let gauge_u64 = |out: &mut String, name: &str, help: &str, val: u64| {
        let _ = writeln!(out, "# HELP {name} {help}");
        let _ = writeln!(out, "# TYPE {name} gauge");
        let _ = writeln!(out, "{name} {val}");
    };
    let counter = |out: &mut String, name: &str, help: &str, val: u64| {
        let _ = writeln!(out, "# HELP {name} {help}");
        let _ = writeln!(out, "# TYPE {name} counter");
        let _ = writeln!(out, "{name} {val}");
    };

    gauge_u64(
        &mut out,
        "crabcache_up",
        "Whether the CrabCache server is up.",
        1,
    );
    gauge_u64(
        &mut out,
        "crabcache_connected_clients",
        "Number of active client connections.",
        st.connected_clients.load(Relaxed),
    );
    counter(
        &mut out,
        "crabcache_connections_received_total",
        "Total client connections accepted.",
        st.connections_received.load(Relaxed),
    );
    counter(
        &mut out,
        "crabcache_rejected_connections_total",
        "Total connections rejected due to maxclients.",
        st.rejected_connections.load(Relaxed),
    );
    counter(
        &mut out,
        "crabcache_commands_processed_total",
        "Total Redis commands processed.",
        st.commands_processed.load(Relaxed),
    );
    gauge_u64(
        &mut out,
        "crabcache_keys_total",
        "Total keys stored in the keyspace.",
        keys as u64,
    );
    counter(
        &mut out,
        "crabcache_hits_total",
        "Total keyspace lookup hits.",
        stats.hits,
    );
    counter(
        &mut out,
        "crabcache_misses_total",
        "Total keyspace lookup misses.",
        stats.misses,
    );
    counter(
        &mut out,
        "crabcache_expired_total",
        "Total keys removed due to expiration.",
        stats.expired,
    );
    counter(
        &mut out,
        "crabcache_evicted_total",
        "Total keys evicted due to memory limits.",
        stats.evicted,
    );
    gauge_u64(
        &mut out,
        "crabcache_used_memory_bytes",
        "Logical memory accounted for stored keys in bytes.",
        used_mem,
    );
    gauge_u64(
        &mut out,
        "crabcache_used_memory_rss_bytes",
        "Physical process resident set size in bytes.",
        rss,
    );
    gauge_u64(
        &mut out,
        "crabcache_maxmemory_bytes",
        "Configured maxmemory limit in bytes (0 = unlimited).",
        max_mem,
    );
    gauge_u64(
        &mut out,
        "crabcache_maxmemory_rss_bytes",
        "Configured maxmemory-rss limit in bytes (0 = unlimited).",
        max_rss,
    );
    gauge_u64(
        &mut out,
        "crabcache_compression_keys",
        "Number of compressed entries stored by CrabPack.",
        pack.keys,
    );
    gauge_u64(
        &mut out,
        "crabcache_compression_zstd_keys",
        "Number of Zstd-compressed entries.",
        pack.zstd_keys,
    );
    gauge_u64(
        &mut out,
        "crabcache_compression_lz4_keys",
        "Number of LZ4-compressed entries.",
        pack.lz4_keys,
    );
    gauge(
        &mut out,
        "crabcache_compression_net_memory_saved_bytes",
        "Net memory saved by CrabPack compression after overhead.",
        net_saved,
    );
    gauge_u64(
        &mut out,
        "crabcache_compression_observed_p95_us",
        "Observed sampled command P95 latency in microseconds.",
        p95_us,
    );
    gauge_u64(
        &mut out,
        "crabcache_compression_observed_p99_us",
        "Observed sampled command P99 latency in microseconds.",
        p99_us,
    );
    gauge_u64(
        &mut out,
        "crabcache_persistence_bgsave_in_progress",
        "1 if a forkless BGSAVE or rewrite is currently running.",
        u64::from(p.bgsave_in_progress()),
    );
    gauge_u64(
        &mut out,
        "crabcache_persistence_changes_since_last_save",
        "Number of mutations recorded since the last snapshot.",
        p.changes(),
    );
    gauge_u64(
        &mut out,
        "crabcache_persistence_aof_size_bytes",
        "Current WAL file size in bytes.",
        p.aof_size(),
    );

    let tiered = shared.db.spill_snapshot();
    gauge_u64(
        &mut out,
        "crabcache_tiered_spilled_keys",
        "Number of keys currently spilled to disk.",
        tiered.spilled_keys,
    );
    gauge_u64(
        &mut out,
        "crabcache_tiered_spilled_bytes",
        "Total logical stored payload bytes currently on disk.",
        tiered.spilled_bytes,
    );
    gauge_u64(
        &mut out,
        "crabcache_tiered_disk_bytes",
        "Current size of on-disk spill segment files in bytes.",
        tiered.disk_bytes,
    );
    counter(
        &mut out,
        "crabcache_tiered_spill_writes_total",
        "Total spill writes to disk segments.",
        tiered.spill_writes,
    );
    counter(
        &mut out,
        "crabcache_tiered_spill_reads_total",
        "Total spill reads from disk segments.",
        tiered.spill_reads,
    );
    counter(
        &mut out,
        "crabcache_tiered_promotions_total",
        "Total spilled keys promoted back to RAM.",
        tiered.promotions,
    );

    let prefixes = shared.db.prefixes.snapshots();
    let top = &prefixes[..prefixes.len().min(32)];
    if !top.is_empty() {
        let labels: Vec<String> = top.iter().map(|p| escape_prom_label(&p.name)).collect();

        let _ = writeln!(
            out,
            "# HELP crabcache_prefix_keys Number of live keys currently tracked under a prefix."
        );
        let _ = writeln!(out, "# TYPE crabcache_prefix_keys gauge");
        for (p, label) in top.iter().zip(&labels) {
            let _ = writeln!(
                out,
                "crabcache_prefix_keys{{prefix=\"{label}\"}} {}",
                p.keys
            );
        }

        let _ = writeln!(
            out,
            "# HELP crabcache_prefix_used_memory_bytes Estimated memory in bytes used by a prefix."
        );
        let _ = writeln!(out, "# TYPE crabcache_prefix_used_memory_bytes gauge");
        for (p, label) in top.iter().zip(&labels) {
            let _ = writeln!(
                out,
                "crabcache_prefix_used_memory_bytes{{prefix=\"{label}\"}} {}",
                p.used_memory_bytes
            );
        }

        let _ = writeln!(
            out,
            "# HELP crabcache_prefix_hits_total Total read hits per prefix."
        );
        let _ = writeln!(out, "# TYPE crabcache_prefix_hits_total counter");
        for (p, label) in top.iter().zip(&labels) {
            let _ = writeln!(
                out,
                "crabcache_prefix_hits_total{{prefix=\"{label}\"}} {}",
                p.hits
            );
        }

        let _ = writeln!(
            out,
            "# HELP crabcache_prefix_misses_total Total read misses per prefix."
        );
        let _ = writeln!(out, "# TYPE crabcache_prefix_misses_total counter");
        for (p, label) in top.iter().zip(&labels) {
            let _ = writeln!(
                out,
                "crabcache_prefix_misses_total{{prefix=\"{label}\"}} {}",
                p.misses
            );
        }

        let _ = writeln!(
            out,
            "# HELP crabcache_prefix_evicted_total Total keys evicted under a prefix due to prefix quota."
        );
        let _ = writeln!(out, "# TYPE crabcache_prefix_evicted_total counter");
        for (p, label) in top.iter().zip(&labels) {
            let _ = writeln!(
                out,
                "crabcache_prefix_evicted_total{{prefix=\"{label}\"}} {}",
                p.evicted
            );
        }
    }
    out
}

fn escape_prom_label(bytes: &[u8]) -> String {
    let raw = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out
}
