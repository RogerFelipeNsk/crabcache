//! Command-line and environment configuration.

use crate::protocol::Limits;
use crate::store::Policy;
use crate::store::compress::CompressionAlgo;
use crate::util::parse_memory;
use clap::{Parser, ValueEnum};

/// Controls whether protected runtime configs (`dir`, `dbfilename`) can be mutated via `CONFIG SET`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "lower")]
pub enum ProtectedConfigs {
    No,
    Yes,
    Local,
}

impl ProtectedConfigs {
    pub fn name(self) -> &'static str {
        match self {
            Self::No => "no",
            Self::Yes => "yes",
            Self::Local => "local",
        }
    }
}

/// How often the WAL is `fsync`ed. `everysec` is the default and does not wait for the client reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "lower")]
#[repr(u8)]
pub enum AppendFsync {
    Always = 0,
    EverySec = 1,
    No = 2,
}

impl AppendFsync {
    pub fn name(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::EverySec => "everysec",
            Self::No => "no",
        }
    }

    pub fn parse(s: &[u8]) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_slice() {
            b"always" => Self::Always,
            b"everysec" => Self::EverySec,
            b"no" => Self::No,
            _ => return None,
        })
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Always,
            2 => Self::No,
            _ => Self::EverySec,
        }
    }
}

#[derive(Parser, Debug, Clone)]
#[command(
    name = "crabcache",
    version,
    about = "Redis-compatible in-memory cache with optional CrabPack compression"
)]
pub struct Config {
    /// Address to listen on. Use 0.0.0.0 only together with --requirepass or a firewall.
    #[arg(long, env = "CRABCACHE_BIND", default_value = "127.0.0.1")]
    pub bind: String,

    /// Refuse unauthenticated connections on non-loopback binds unless disabled.
    #[arg(long, env = "CRABCACHE_PROTECTED_MODE", default_value_t = true, action = clap::ArgAction::Set)]
    pub protected_mode: bool,

    #[arg(long, env = "CRABCACHE_PORT")]
    pub port: Option<u16>,

    /// TLS port (`0` disables TLS).
    #[arg(long, env = "CRABCACHE_TLS_PORT", default_value_t = 0)]
    pub tls_port: u16,

    /// PEM certificate chain for TLS (required when `--tls-port > 0`).
    #[arg(long, env = "CRABCACHE_TLS_CERT_FILE")]
    pub tls_cert_file: Option<String>,

    /// PEM private key for TLS (required when `--tls-port > 0`).
    #[arg(long, env = "CRABCACHE_TLS_KEY_FILE")]
    pub tls_key_file: Option<String>,

    /// Optional PEM CA bundle for mutual TLS (requires a valid client certificate).
    #[arg(long, env = "CRABCACHE_TLS_CA_CERT_FILE")]
    pub tls_ca_cert_file: Option<String>,

    /// HTTP observability port for `/metrics` and `/healthz` (`0` disables).
    #[arg(long, env = "CRABCACHE_METRICS_PORT", default_value_t = 0)]
    pub metrics_port: u16,

    /// Address for the HTTP `/metrics` and `/healthz` listener.
    #[arg(long, env = "CRABCACHE_METRICS_BIND", default_value = "127.0.0.1")]
    pub metrics_bind: String,

    /// Worker threads (0 = number of CPUs).
    #[arg(long, env = "CRABCACHE_THREADS", default_value_t = 0)]
    pub threads: usize,

    /// Keyspace shards, rounded up to a power of two (0 = 64 per worker thread).
    #[arg(long, env = "CRABCACHE_SHARDS", default_value_t = 0)]
    pub shards: usize,

    /// Memory limit for stored data, e.g. 512mb or 4gb (0 = unlimited).
    #[arg(long, env = "CRABCACHE_MAXMEMORY", default_value = "0", value_parser = parse_mem_arg)]
    pub maxmemory: u64,

    /// Physical process RSS limit, e.g. 512mb or 4gb (0 = unlimited).
    #[arg(long, env = "CRABCACHE_MAXMEMORY_RSS", default_value = "0", value_parser = parse_mem_arg)]
    pub maxmemory_rss: u64,

    /// noeviction | allkeys-lru | allkeys-lfu | allkeys-random
    #[arg(long, env = "CRABCACHE_MAXMEMORY_POLICY", default_value = "noeviction", value_parser = parse_policy_arg)]
    pub maxmemory_policy: Policy,

    /// Candidates sampled per eviction.
    #[arg(long, env = "CRABCACHE_MAXMEMORY_SAMPLES", default_value_t = 5)]
    pub maxmemory_samples: usize,

    /// Require clients to AUTH with this password.
    #[arg(long, env = "CRABCACHE_REQUIREPASS", hide_env_values = true)]
    pub requirepass: Option<String>,

    #[arg(long, env = "CRABCACHE_MAXCLIENTS", default_value_t = 10_000)]
    pub maxclients: usize,

    /// Close an idle client connection after N seconds (`0` disables idle timeout).
    #[arg(long, env = "CRABCACHE_TIMEOUT", default_value_t = 300)]
    pub timeout: u64,

    /// TCP listen backlog for incoming connection bursts (minimum 128).
    #[arg(
        long,
        env = "CRABCACHE_TCP_BACKLOG",
        default_value_t = 4096,
        value_parser = clap::value_parser!(u32).range(128..)
    )]
    pub tcp_backlog: u32,

    /// Connections per active I/O thread before another thread is brought into use (0 = spread every
    /// connection across all threads). Lightly loaded threads waste CPU on wakeups, so connections are
    /// packed onto as few threads as their count warrants.
    #[arg(long, env = "CRABCACHE_IO_CONNS_PER_THREAD", default_value_t = 32)]
    pub io_conns_per_thread: usize,

    /// CrabPack: compress idle values with zstd dictionaries trained per key prefix.
    #[arg(long, env = "CRABCACHE_COMPRESSION")]
    pub compression: bool,

    /// auto | zstd | lz4
    #[arg(long, env = "CRABCACHE_COMPRESSION_ALGORITHM", default_value = "auto", value_parser = parse_algo_arg)]
    pub compression_algorithm: CompressionAlgo,

    /// Seconds without access before a value may be compressed.
    #[arg(long, env = "CRABCACHE_COMPRESSION_MIN_IDLE", default_value_t = 60)]
    pub compression_min_idle: u64,

    /// Values smaller than this many bytes are never compressed.
    #[arg(long, env = "CRABCACHE_COMPRESSION_MIN_SIZE", default_value_t = 64)]
    pub compression_min_size: usize,

    /// Maximum input bytes copied/compressed per 200 ms tick. Larger entries stay plain.
    #[arg(long, env = "CRABCACHE_COMPRESSION_MAX_BYTES_PER_TICK", default_value = "512kb", value_parser = parse_pack_bytes)]
    pub compression_max_bytes_per_tick: u64,

    /// Cooperative packing deadline per tick (checked between values; training is separate).
    #[arg(long, env = "CRABCACHE_COMPRESSION_TIME_BUDGET_MS", default_value_t = 2, value_parser = clap::value_parser!(u64).range(1..=1000))]
    pub compression_time_budget_ms: u64,

    /// Select dictionary size/level by payload plus prepared-table memory.
    #[arg(long, env = "CRABCACHE_COMPRESSION_ADAPTIVE_DICTS", default_value_t = true, action = clap::ArgAction::Set)]
    pub compression_adaptive_dicts: bool,

    /// Back off maintenance after sampled slow commands; does not preempt training.
    #[arg(long, env = "CRABCACHE_COMPRESSION_ADAPTIVE_MAINTENANCE", default_value_t = true, action = clap::ArgAction::Set)]
    pub compression_adaptive_maintenance: bool,

    /// Skip values with less than this many seconds of TTL left (0 disables).
    #[arg(long, env = "CRABCACHE_COMPRESSION_MIN_TTL", default_value_t = 2)]
    pub compression_min_ttl: u64,

    /// Optional resident budget for promoting hot LFU packed values to plain (0 disables).
    #[arg(long, env = "CRABCACHE_COMPRESSION_HOT_MAXMEMORY", default_value = "0", value_parser = parse_mem_arg)]
    pub compression_hot_maxmemory: u64,

    /// Target command latency in microseconds before adaptive compression backs off and prefers LZ4/plain.
    #[arg(long, env = "CRABCACHE_COMPRESSION_LATENCY_TARGET_US", default_value_t = 500, value_parser = clap::value_parser!(u64).range(1..=1_000_000))]
    pub compression_latency_target_us: u64,

    /// Largest accepted bulk string (value or key), clamped to `entry::KEY_LEN_MASK`.
    #[arg(long, env = "CRABCACHE_PROTO_MAX_BULK_LEN", default_value = "512mb", value_parser = parse_bulk_limit_arg)]
    pub proto_max_bulk_len: u64,

    /// Per-client limit on buffered, not yet executed request bytes.
    #[arg(long, env = "CRABCACHE_CLIENT_QUERY_BUFFER_LIMIT", default_value = "1gb", value_parser = parse_mem_arg)]
    pub client_query_buffer_limit: u64,

    /// Per-client limit on buffered output reply bytes (`0` disables).
    #[arg(long, env = "CRABCACHE_CLIENT_OUTPUT_BUFFER_LIMIT", default_value = "64mb", value_parser = parse_mem_arg)]
    pub client_output_buffer_limit: u64,

    /// Directory for `dump.crab` and `appendonly.wal`. Persistence stays off until `--save` or `--appendonly`.
    #[arg(long, env = "CRABCACHE_DIR", default_value = ".")]
    pub dir: String,

    /// Snapshot file name inside `--dir`.
    #[arg(long, env = "CRABCACHE_DBFILENAME", default_value = "dump.crab")]
    pub dbfilename: String,

    /// Controls `CONFIG SET` on protected paths (`dir`, `dbfilename`): `no`, `yes`, or `local`.
    #[arg(
        long,
        env = "CRABCACHE_ENABLE_PROTECTED_CONFIGS",
        default_value = "no",
        value_enum
    )]
    pub enable_protected_configs: ProtectedConfigs,

    /// Auto-save rules, Redis-style pairs of seconds and changes. Empty disables auto-save.
    #[arg(long, env = "CRABCACHE_SAVE", default_value = "")]
    pub save: String,

    /// Log every mutation to the WAL. Off by default, so a restart stays empty unless this or `--save` is set.
    #[arg(long, env = "CRABCACHE_APPENDONLY", default_value_t = false, action = clap::ArgAction::Set)]
    pub appendonly: bool,

    /// always | everysec | no
    #[arg(
        long,
        env = "CRABCACHE_APPENDFSYNC",
        default_value = "everysec",
        value_enum
    )]
    pub appendfsync: AppendFsync,

    /// Automatically compact the WAL after a successful SAVE or BGSAVE when appendonly is enabled.
    #[arg(
        long,
        env = "CRABCACHE_AOF_COMPACT_ON_SAVE",
        default_value_t = true,
        action = clap::ArgAction::Set
    )]
    pub aof_compact_on_save: bool,

    /// Optional directory for Tiered Storage (RAM -> Disk/NVMe) spill segments. Empty/unset disables spilling.
    #[arg(long, env = "CRABCACHE_SPILL_DIR")]
    pub spill_dir: Option<String>,

    /// Maximum disk space used by spill segments (0 = unlimited).
    #[arg(long, env = "CRABCACHE_SPILL_MAX_BYTES", default_value = "0", value_parser = parse_mem_arg)]
    pub spill_max_bytes: u64,

    /// Minimum payload size in bytes required to spill to disk (uncompressed size for CrabPack entries).
    #[arg(long, env = "CRABCACHE_SPILL_MIN_SIZE", default_value = "256", value_parser = parse_mem_arg)]
    pub spill_min_size: u64,

    /// Maximum execution time of a Lua script in milliseconds (0 disables the limit).
    #[arg(long, env = "CRABCACHE_LUA_TIME_LIMIT", default_value_t = 5000)]
    pub lua_time_limit: u64,

    /// Maximum memory per Lua VM in bytes (`0` disables the limit).
    #[arg(long, env = "CRABCACHE_LUA_MAX_MEMORY", default_value = "64mb", value_parser = parse_mem_arg)]
    pub lua_max_memory: u64,

    /// Optional primary to replicate from (`host:port`, e.g. `127.0.0.1:6379`).
    #[arg(long, env = "CRABCACHE_REPLICAOF")]
    pub replicaof: Option<String>,

    /// Reject client write commands when running as a replica.
    #[arg(
        long,
        env = "CRABCACHE_REPLICA_READ_ONLY",
        default_value_t = true,
        action = clap::ArgAction::Set
    )]
    pub replica_read_only: bool,

    /// Circular in-memory replication WAL backlog size (for partial resync).
    #[arg(long, env = "CRABCACHE_REPL_BACKLOG_SIZE", default_value = "16mb", value_parser = parse_mem_arg)]
    pub repl_backlog_size: u64,

    /// Maximum snapshot size accepted by a replica during FULLRESYNC (`0` disables cap).
    #[arg(long, env = "CRABCACHE_REPL_MAX_SNAPSHOT_BYTES", default_value = "1gb", value_parser = parse_mem_arg)]
    pub repl_max_snapshot_bytes: u64,

    /// Password used by a replica to authenticate to its primary (`AUTH`).
    #[arg(long, env = "CRABCACHE_MASTERAUTH", hide_env_values = true)]
    pub masterauth: Option<String>,

    /// Optional ACL username used by a replica with `--masterauth` (`AUTH <user> <pass>`).
    #[arg(long, env = "CRABCACHE_MASTERUSER")]
    pub masteruser: Option<String>,

    /// Enable TLS for upstream primary replication connections (requires `--tls-ca-cert-file`).
    #[arg(
        long,
        env = "CRABCACHE_TLS_REPLICATION",
        default_value_t = false,
        action = clap::ArgAction::Set
    )]
    pub tls_replication: bool,

    /// Enable Redis Cluster compatible distributed sharding (16,384 hash slots).
    #[arg(
        long,
        env = "CRABCACHE_CLUSTER_ENABLED",
        default_value_t = false,
        action = clap::ArgAction::Set
    )]
    pub cluster_enabled: bool,

    /// Cluster node failure detection timeout in milliseconds.
    #[arg(
        long,
        env = "CRABCACHE_CLUSTER_NODE_TIMEOUT",
        default_value_t = 15_000,
        value_parser = clap::value_parser!(u64).range(100..)
    )]
    pub cluster_node_timeout: u64,

    /// Public IP announced by this node in cluster gossip and MOVED/ASK redirects.
    #[arg(long, env = "CRABCACHE_CLUSTER_ANNOUNCE_IP")]
    pub cluster_announce_ip: Option<String>,

    /// Cluster bus TCP port (defaults to `port + 10000`).
    #[arg(long, env = "CRABCACHE_CLUSTER_BUS_PORT")]
    pub cluster_bus_port: Option<u16>,

    /// Bind address for the cluster bus listener (defaults to `--bind`).
    #[arg(long, env = "CRABCACHE_CLUSTER_BUS_BIND")]
    pub cluster_bus_bind: Option<String>,

    /// Shared secret used to HMAC-SHA256 authenticate cluster bus frames.
    #[arg(long, env = "CRABCACHE_CLUSTER_SECRET", hide_env_values = true)]
    pub cluster_secret: Option<String>,
}

impl Config {
    /// Effective plaintext TCP port: explicit `--port`, or `0` (disabled) when `--tls-port > 0`,
    /// otherwise `6379`.
    pub fn effective_port(&self) -> u16 {
        self.port
            .unwrap_or(if self.tls_port > 0 { 0 } else { 6379 })
    }

    pub fn worker_threads(&self) -> usize {
        if self.threads > 0 {
            self.threads
        } else {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
        }
    }

    pub fn shard_count(&self) -> usize {
        if self.shards > 0 {
            self.shards
        } else {
            64 * self.worker_threads()
        }
    }

    pub fn limits(&self) -> Limits {
        let max_bulk = (self.proto_max_bulk_len as usize).min(crate::store::entry::MAX_KEY_LEN);
        Limits {
            max_bulk_len: max_bulk,
            ..Limits::default()
        }
    }

    /// Defaults suitable for tests: ephemeral port on localhost, few threads.
    pub fn for_tests() -> Self {
        Config::parse_from(["crabcache", "--port", "0", "--threads", "2"])
    }
}

fn parse_mem_arg(s: &str) -> Result<u64, String> {
    parse_memory(s.as_bytes()).ok_or_else(|| format!("invalid memory size '{s}'"))
}

fn parse_bulk_limit_arg(s: &str) -> Result<u64, String> {
    let bytes = parse_mem_arg(s)?;
    Ok(bytes.min(crate::store::entry::MAX_KEY_LEN as u64))
}

fn parse_policy_arg(s: &str) -> Result<Policy, String> {
    Policy::parse(s.as_bytes()).ok_or_else(|| format!("unknown eviction policy '{s}'"))
}

fn parse_algo_arg(s: &str) -> Result<CompressionAlgo, String> {
    CompressionAlgo::parse(s.as_bytes())
        .ok_or_else(|| format!("unknown compression algorithm '{s}'"))
}

fn parse_pack_bytes(s: &str) -> Result<u64, String> {
    let bytes = parse_mem_arg(s)?;
    if bytes == 0 {
        Err("compression byte budget must be positive".into())
    } else {
        Ok(bytes)
    }
}

/// Parses `--replicaof` (`"host:port"`, `"[::1]:port"`, `"host port"`, or `"no one"`).
pub fn parse_replicaof(spec: &str) -> Result<Option<(String, u16)>, String> {
    let s = spec.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("no one") {
        return Ok(None);
    }
    if let Some((host, port_str)) = s.rsplit_once(':')
        && !host.is_empty()
        && !port_str.contains(']')
    {
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        let port: u16 = port_str
            .parse()
            .map_err(|_| format!("invalid replicaof port in '{spec}'"))?;
        if port == 0 {
            return Err(format!("invalid replicaof port 0 in '{spec}'"));
        }
        return Ok(Some((host.to_string(), port)));
    }
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.len() == 2 {
        let port: u16 = parts[1]
            .parse()
            .map_err(|_| format!("invalid replicaof port in '{spec}'"))?;
        if port == 0 {
            return Err(format!("invalid replicaof port 0 in '{spec}'"));
        }
        return Ok(Some((parts[0].to_string(), port)));
    }
    Err(format!("invalid --replicaof '{spec}', expected host:port"))
}
