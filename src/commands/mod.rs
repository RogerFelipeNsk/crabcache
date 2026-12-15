//! Command dispatch. Each command writes its RESP reply into the connection's output buffer.
//!
//! Reply texts and error messages follow Redis 7/8 so existing clients and tools behave the same; the
//! differential test suite checks this against a real Redis.

mod acl;
mod cluster;
mod hashes;
mod keys;
mod lists;
mod lua;
mod prefix;
mod pubsub;
mod replication;
mod server;
mod sets;
mod streams;
mod strings;
mod swr;
mod zsets;

pub use cluster::{BlockMigrateReq, wait_block_migrate};
pub use lists::wait_block_list;
pub use replication::{BlockWaitReq, wait_block_wait};
pub use streams::{BlockStreamReq, wait_block_stream};

use crate::acl::{AccessError, AclRegistry};
use crate::cluster::{ClusterState, RouteDecision, slot::key_slot};
use crate::config::Config;
use crate::lua::LuaEngine;
use crate::persistence::Persist;
use crate::protocol::{Args, reply};
use crate::pubsub::{PubSub, SubHandle};
use crate::replication::Replication;
use crate::store::{Clock, Db, SpillStore};
use std::cell::Cell;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

/// State shared by all connections.
pub struct Shared {
    pub db: Db,
    pub config: Config,
    pub stats: Stats,
    pub persist: Persist,
    pub repl: Arc<Replication>,
    pub lua: LuaEngine,
    pub pubsub: PubSub,
    pub acl: AclRegistry,
    pub cluster: Arc<ClusterState>,
    pub client_timeout_secs: AtomicU64,
    /// Coordinates Lua script execution atomicity against concurrent top-level commands.
    pub script_exec_lock: ScriptExecLock,
}

/// Most slots a [`ScriptExecLock`] uses (bounds the cost of a writer acquiring all of them).
const MAX_SCRIPT_LOCK_SLOTS: usize = 64;

#[repr(align(128))]
struct ScriptLockSlot(parking_lot::RwLock<()>);

/// Per-thread "big reader" lock: readers lock only their own cache-line-padded slot, so ordinary
/// commands on different threads never write a shared cache line; a writer (a non read-only
/// script) locks every slot in order, keeping the exclusion of a single global `RwLock`.
pub struct ScriptExecLock {
    slots: Box<[ScriptLockSlot]>,
}

/// Exclusive guard over every slot of a [`ScriptExecLock`].
pub struct ScriptWriteGuard<'a> {
    _guards: [Option<parking_lot::RwLockWriteGuard<'a, ()>>; MAX_SCRIPT_LOCK_SLOTS],
}

impl ScriptExecLock {
    pub fn new(threads: usize) -> Self {
        let n = threads
            .saturating_add(2)
            .next_power_of_two()
            .clamp(4, MAX_SCRIPT_LOCK_SLOTS);
        Self {
            slots: (0..n)
                .map(|_| ScriptLockSlot(parking_lot::RwLock::new(())))
                .collect(),
        }
    }

    fn thread_slot(&self) -> usize {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        thread_local! {
            static SLOT: Cell<usize> = const { Cell::new(usize::MAX) };
        }
        let idx = SLOT.with(|s| {
            let mut v = s.get();
            if v == usize::MAX {
                v = NEXT.fetch_add(1, Relaxed);
                s.set(v);
            }
            v
        });
        idx & (self.slots.len() - 1)
    }

    pub fn read(&self) -> parking_lot::RwLockReadGuard<'_, ()> {
        self.slots[self.thread_slot()].0.read()
    }

    pub fn write(&self) -> ScriptWriteGuard<'_> {
        // Slots are always acquired in index order, so concurrent writers cannot deadlock.
        ScriptWriteGuard {
            _guards: std::array::from_fn(|i| self.slots.get(i).map(|s| s.0.write())),
        }
    }
}

impl Shared {
    pub fn new(config: Config) -> Self {
        Self::try_new(config).expect("failed to initialize shared state")
    }

    pub fn try_new(config: Config) -> io::Result<Self> {
        let script_exec_lock = ScriptExecLock::new(config.worker_threads());
        let spill = match config.spill_dir.as_deref() {
            Some(dir) if !dir.trim().is_empty() => Some(Arc::new(SpillStore::open(
                dir,
                config.spill_max_bytes,
                config.spill_min_size as usize,
            )?)),
            _ => None,
        };
        let db = Db::with_spill(
            config.shard_count(),
            config.maxmemory,
            config.maxmemory_policy,
            config.maxmemory_samples,
            spill,
        );
        db.set_maxmemory_rss(config.maxmemory_rss);
        db.codec.set_enabled(config.compression);
        db.codec.set_algorithm(config.compression_algorithm);
        db.codec.set_min_idle_secs(config.compression_min_idle);
        db.codec.set_min_size(config.compression_min_size);
        db.codec
            .set_pack_max_bytes(config.compression_max_bytes_per_tick);
        db.codec
            .set_pack_budget_ms(config.compression_time_budget_ms);
        db.codec
            .set_adaptive_dicts(config.compression_adaptive_dicts);
        db.codec
            .set_adaptive_maintenance(config.compression_adaptive_maintenance);
        db.codec.set_min_ttl_secs(config.compression_min_ttl);
        db.codec.set_hot_max_bytes(config.compression_hot_maxmemory);
        db.codec
            .set_latency_target_us(config.compression_latency_target_us);
        let repl = Arc::new(
            Replication::try_new(&config)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?,
        );
        let persist = Persist::try_from_config(&config)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        persist.set_replication(Arc::clone(&repl));
        let lua = LuaEngine::with_max_memory(config.lua_time_limit, config.lua_max_memory);
        let acl = AclRegistry::new(config.requirepass.as_deref());
        let cluster = Arc::new(ClusterState::from_config(&config));
        let client_timeout_secs = AtomicU64::new(config.timeout);
        Ok(Self {
            db,
            config,
            stats: Stats::default(),
            persist,
            repl,
            lua,
            pubsub: PubSub::new(),
            acl,
            cluster,
            client_timeout_secs,
            script_exec_lock,
        })
    }
}

#[derive(Default)]
pub struct Stats {
    pub connections_received: AtomicU64,
    pub connected_clients: AtomicU64,
    pub rejected_connections: AtomicU64,
    pub commands_processed: AtomicU64,
    pub next_client_id: AtomicU64,
}

/// Per-connection state.
pub struct Session {
    pub id: u64,
    pub addr: String,
    pub authenticated: bool,
    pub username: String,
    pub name: Option<Vec<u8>>,
    /// Protocol selected with HELLO 3; RESP2 otherwise.
    pub resp3: bool,
    /// Set by QUIT; the connection closes after flushing replies.
    pub close: bool,
    rng: u64,
    pub(crate) pressure_sample: u8,
    /// Commands queued by MULTI. `None` outside a transaction.
    txn: Option<Txn>,
    /// True while EXEC is running the queue, so those commands are not queued again.
    in_exec: bool,
    /// Watched keys mapped to `((shard_epoch, key_version), prefix_generation)` at WATCH time.
    watched: HashMap<Vec<u8>, ((u64, u64), u64)>,
    /// Shared `Db::watch_state` reference so `Drop` always decrements active watcher count.
    watch_ref: Option<Arc<AtomicU64>>,
    /// Total active exact + pattern subscriptions held by this connection.
    pub(crate) sub_count: usize,
    /// Newly created pub/sub channel handle to be picked up by the connection loop.
    pub(crate) pending_pubsub: Option<SubHandle>,
    /// Replication listening port announced via `REPLCONF listening-port <port>`.
    pub(crate) repl_port: Option<u16>,
    /// Set by `REPLSYNC <repl_id> <offset>` to hand the socket over to replication streaming.
    pub(crate) pending_replsync: Option<(String, i64)>,
    /// Set by `ASKING` for the immediately following command in Cluster Mode.
    pub(crate) asking: bool,
    /// Set by `READONLY` on a cluster replica connection to allow reading master slots.
    pub(crate) read_only: bool,
    /// Consecutive `WRONGPASS` failures on this connection (for throttling & disconnect).
    pub(crate) auth_failures: u32,
}

const MAX_TXN_QUEUE_LEN: usize = 100_000;

struct Txn {
    queue: Vec<Vec<Vec<u8>>>,
    queued_bytes: usize,
    /// A queue-time syntax or unknown-command error. EXEC then returns EXECABORT.
    dirty: bool,
}

impl Session {
    pub fn new(shared: &Shared, addr: String) -> Self {
        let id = shared.stats.next_client_id.fetch_add(1, Relaxed) + 1;
        Self {
            id,
            addr,
            authenticated: shared.acl.can_auto_auth_default(),
            username: "default".to_string(),
            name: None,
            resp3: false,
            close: false,
            rng: 0x2545_F491_4F6C_DD1D ^ id,
            pressure_sample: 0,
            txn: None,
            in_exec: false,
            watched: HashMap::new(),
            watch_ref: None,
            sub_count: 0,
            pending_pubsub: None,
            repl_port: None,
            pending_replsync: None,
            asking: false,
            read_only: false,
            auth_failures: 0,
        }
    }

    pub fn has_pending_replsync(&self) -> bool {
        self.pending_replsync.is_some()
    }

    pub fn take_replsync(&mut self) -> Option<(String, i64)> {
        self.pending_replsync.take()
    }

    pub fn is_subscribed(&self) -> bool {
        self.sub_count > 0
    }

    pub fn take_pubsub_handle(&mut self) -> Option<SubHandle> {
        self.pending_pubsub.take()
    }

    pub fn clear_pubsub(&mut self) {
        self.sub_count = 0;
        self.pending_pubsub = None;
    }

    pub fn clear_watched(&mut self) {
        self.watched.clear();
        if let Some(atom) = self.watch_ref.take() {
            Db::watch_dec(&atom);
        }
    }

    fn ensure_watching(&mut self, db: &Db) {
        if self.watch_ref.is_none() {
            db.watch_inc();
            self.watch_ref = Some(Arc::clone(&db.watch_state));
        }
    }

    fn watch_key(&mut self, db: &Db, key: &[u8], now_ms: u64) {
        if self.watched.contains_key(key) {
            return;
        }
        let (mut g, h) = db.lock_key(key);
        let ver = g.key_version(h, key, now_ms);
        drop(g);
        let prefix_gen = db
            .prefixes
            .get(crate::store::compress::prefix_of(key))
            .map_or(0, |s| s.generation());
        self.watched.insert(key.to_vec(), (ver, prefix_gen));
    }

    fn watched_dirty(&self, db: &Db, now_ms: u64) -> bool {
        for (key, &(expected_ver, expected_prefix_gen)) in &self.watched {
            let cur_prefix_gen = db
                .prefixes
                .get(crate::store::compress::prefix_of(key))
                .map_or(0, |s| s.generation());
            if cur_prefix_gen != expected_prefix_gen {
                return true;
            }
            let (mut g, h) = db.lock_key(key);
            if g.key_version(h, key, now_ms) != expected_ver {
                return true;
            }
        }
        false
    }

    /// Drops a transaction opened by MULTI. RESET and a dropped connection both end here.
    pub fn clear_txn(&mut self) {
        self.txn = None;
    }

    fn next_rand(&mut self) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.clear_watched();
    }
}

/// Deferred blocking pop request returned by `BLPOP`/`BRPOP` when all target lists are empty.
pub struct BlockListReq {
    pub keys: Vec<Vec<u8>>,
    pub left: bool,
    pub timeout: Option<std::time::Duration>,
}

/// Deferred blocking request returned by `BLPOP`/`BRPOP`, `XREAD`/`XREADGROUP`, `WAIT`, or `MIGRATE`.
pub enum BlockReq {
    List(BlockListReq),
    Stream(BlockStreamReq),
    Wait(BlockWaitReq),
    Migrate(BlockMigrateReq),
}

/// Everything a command handler needs.
pub struct Ctx<'a> {
    pub shared: &'a Shared,
    pub db: &'a Db,
    pub session: &'a mut Session,
    pub clock: Clock,
    pub out: &'a mut Vec<u8>,
    pub block: Option<BlockReq>,
}

/// Arity as in the Redis command table: `n` exact, `-n` at least n (both counting the command name).
fn arity_ok(argc: usize, arity: i32) -> bool {
    if arity >= 0 {
        argc == arity as usize
    } else {
        argc >= (-arity) as usize
    }
}

pub fn execute(
    shared: &Shared,
    session: &mut Session,
    args: &Args,
    clock: Clock,
    out: &mut Vec<u8>,
) -> Option<BlockReq> {
    execute_inner(shared, session, args, clock, out, true)
}

/// Dispatches a nested Redis command from inside a Lua script (`script_exec_lock` already held).
pub(crate) fn execute_in_script(
    shared: &Shared,
    session: &mut Session,
    args: &Args,
    clock: Clock,
    out: &mut Vec<u8>,
) -> Option<BlockReq> {
    execute_inner(shared, session, args, clock, out, false)
}

fn execute_inner(
    shared: &Shared,
    session: &mut Session,
    args: &Args,
    clock: Clock,
    out: &mut Vec<u8>,
    acquire_script_lock: bool,
) -> Option<BlockReq> {
    let name = args.get(0);
    let mut upper = [0u8; 24];
    let cmd: &[u8] = if name.len() <= upper.len() {
        for (d, s) in upper.iter_mut().zip(name) {
            *d = s.to_ascii_uppercase();
        }
        &upper[..name.len()]
    } else {
        b""
    };

    let mut ctx = Ctx {
        shared,
        db: &shared.db,
        session,
        clock,
        out,
        block: None,
    };
    let c = &mut ctx;

    if !c.session.in_exec {
        if c.session.is_subscribed() && !c.session.resp3 {
            let allowed = matches!(
                cmd,
                b"SUBSCRIBE"
                    | b"UNSUBSCRIBE"
                    | b"PSUBSCRIBE"
                    | b"PUNSUBSCRIBE"
                    | b"PING"
                    | b"QUIT"
                    | b"RESET"
            );
            if !allowed {
                if command_spec(cmd).is_none() && !matches!(cmd, b"MULTI" | b"EXEC" | b"DISCARD") {
                    unknown_command(c.out, args);
                } else {
                    reply::error(
                        c.out,
                        &format!(
                            "ERR Can't execute '{}': only (P|S)SUBSCRIBE / (P|S)UNSUBSCRIBE / PING / QUIT / RESET are allowed in this context",
                            String::from_utf8_lossy(name).to_ascii_lowercase()
                        ),
                    );
                }
                return None;
            }
        }
        if matches!(cmd, b"MULTI" | b"EXEC" | b"DISCARD") {
            if args.len() != 1 {
                let lname = match cmd {
                    b"MULTI" => "multi",
                    b"EXEC" => "exec",
                    _ => "discard",
                };
                reply::wrong_arity(c.out, lname);
                return None;
            }
            if !c.session.authenticated {
                reply::error(c.out, "NOAUTH Authentication required.");
                return None;
            }
            match cmd {
                b"MULTI" => multi(c),
                b"EXEC" => exec_txn(c, clock),
                _ => discard(c),
            }
            return None;
        }
        if cmd == b"RESET" && args.len() == 1 {
            c.session.txn = None;
        } else if c.session.txn.is_some() {
            queue_command(c, args, cmd);
            return None;
        }
    }

    let _script_guard = (acquire_script_lock
        && !matches!(cmd, b"EVAL" | b"EVALSHA" | b"EVAL_RO" | b"EVALSHA_RO"))
    .then(|| shared.script_exec_lock.read());

    let Some((handler, arity, lname)) = command_spec(cmd) else {
        unknown_command(c.out, args);
        return None;
    };
    if !arity_ok(args.len(), arity) {
        reply::wrong_arity(c.out, lname);
        return None;
    }
    // Same order as Redis: unknown command and arity errors come before NOAUTH.
    if !c.session.authenticated && !matches!(cmd, b"AUTH" | b"HELLO" | b"QUIT" | b"RESET") {
        reply::error(c.out, "NOAUTH Authentication required.");
        return None;
    }
    if !check_acl(c, cmd, lname, args) {
        if cmd != b"ASKING" {
            c.session.asking = false;
        }
        return None;
    }
    if c.shared.cluster.is_enabled() && !check_cluster_route(c, cmd, args) {
        c.session.asking = false;
        return None;
    }
    if c.shared.repl.is_read_only_replica() && is_write_command(cmd, args) {
        c.session.asking = false;
        reply::error(
            c.out,
            "READONLY You can't write against a read only replica.",
        );
        return None;
    }
    if c.shared.persist.aof_enabled()
        && c.shared.persist.has_write_error()
        && is_write_command(cmd, args)
    {
        c.session.asking = false;
        reply::error(c.out, "ERR WAL write failed");
        return None;
    }
    let _repl_write_guard = c.shared.repl.enter_write();
    crate::persistence::Persist::clear_cmd_error();
    let out_mark = c.out.len();
    handler(c, args);
    if crate::persistence::Persist::take_cmd_error() {
        c.out.truncate(out_mark);
        reply::error(c.out, "ERR WAL write failed");
        c.block = None;
    }
    if cmd != b"ASKING" {
        c.session.asking = false;
    }
    ctx.block
}

fn check_cluster_route(c: &mut Ctx, cmd: &[u8], args: &Args) -> bool {
    if cmd == b"MIGRATE" {
        return true;
    }
    let mut first_key: Option<&[u8]> = None;
    let mut first_slot: u16 = 0;
    let mut extra_keys: Vec<&[u8]> = Vec::new();
    let mut cross_slot = false;

    crate::acl::visit_command_keys(cmd, args, |k| {
        let s = key_slot(k);
        match first_key {
            None => {
                first_key = Some(k);
                first_slot = s;
            }
            Some(_) => {
                if s != first_slot {
                    cross_slot = true;
                    return false;
                }
                extra_keys.push(k);
            }
        }
        true
    });

    let Some(fk) = first_key else {
        return true;
    };
    if cross_slot {
        reply::error(
            c.out,
            "CROSSSLOT Keys in request don't hash to the same slot",
        );
        return false;
    }

    match c.shared.cluster.route_slot(
        first_slot,
        is_write_command(cmd, args),
        c.session.read_only,
        c.session.asking,
    ) {
        RouteDecision::Local => true,
        RouteDecision::ClusterDown => {
            reply::error(c.out, "CLUSTERDOWN Hash slot not served");
            false
        }
        RouteDecision::Moved { slot, ip, port } => {
            reply::error(c.out, &format!("MOVED {slot} {ip}:{port}"));
            false
        }
        RouteDecision::CheckMigrating { slot, ip, port } => {
            if all_keys_exist(c.db, fk, &extra_keys, c.clock.ms) {
                true
            } else {
                reply::error(c.out, &format!("ASK {slot} {ip}:{port}"));
                false
            }
        }
        RouteDecision::CheckImporting {
            slot,
            owner_ip,
            owner_port,
        } => {
            if all_keys_exist(c.db, fk, &extra_keys, c.clock.ms) {
                true
            } else {
                reply::error(c.out, &format!("MOVED {slot} {owner_ip}:{owner_port}"));
                false
            }
        }
    }
}

fn all_keys_exist(db: &Db, first: &[u8], rest: &[&[u8]], now_ms: u64) -> bool {
    let exists = |k: &[u8]| {
        let (mut g, h) = db.lock_key(k);
        g.value_kind(h, k, now_ms).is_some()
    };
    exists(first) && rest.iter().all(|k| exists(k))
}

fn is_write_command(cmd: &[u8], args: &Args) -> bool {
    match cmd {
        b"SET" | b"SETNX" | b"SETEX" | b"PSETEX" | b"GETSET" | b"GETDEL" | b"GETEX" | b"MSET"
        | b"MSETNX" | b"INCR" | b"DECR" | b"INCRBY" | b"DECRBY" | b"APPEND" | b"DEL"
        | b"UNLINK" | b"EXPIRE" | b"PEXPIRE" | b"EXPIREAT" | b"PEXPIREAT" | b"PERSIST"
        | b"RENAME" | b"RENAMENX" | b"FLUSHDB" | b"FLUSHALL" | b"HSET" | b"HMSET" | b"HDEL"
        | b"HINCRBY" | b"HEXPIRE" | b"ZADD" | b"ZREM" | b"ZREMRANGEBYSCORE" | b"ZINCRBY"
        | b"LPUSH" | b"RPUSH" | b"LPOP" | b"RPOP" | b"LSET" | b"LREM" | b"LTRIM" | b"BLPOP"
        | b"BRPOP" | b"SADD" | b"SREM" | b"SPOP" | b"XADD" | b"XDEL" | b"XTRIM" | b"XGROUP"
        | b"XREADGROUP" | b"XACK" | b"XCLAIM" | b"PREFIX.DEL" | b"PREFIX.BUMP" | b"SW.SET"
        | b"EVAL" | b"EVALSHA" | b"RESTORE" | b"MIGRATE" => true,
        b"PREFIX.CONFIG" => args
            .len()
            .ge(&2)
            .then(|| args.get(1).to_ascii_uppercase())
            .is_some_and(|sub| sub != b"GET"),
        _ => false,
    }
}

pub(crate) type Handler = fn(&mut Ctx, &Args);
pub(crate) type CommandSpec = (Handler, i32, &'static str);

pub(crate) fn command_spec(cmd: &[u8]) -> Option<CommandSpec> {
    Some(match cmd {
        b"GET" => (strings::get, 2, "get"),
        b"SET" => (strings::set, -3, "set"),
        b"SETNX" => (strings::setnx, 3, "setnx"),
        b"SETEX" => (strings::setex, 4, "setex"),
        b"PSETEX" => (strings::psetex, 4, "psetex"),
        b"GETSET" => (strings::getset, 3, "getset"),
        b"GETDEL" => (strings::getdel, 2, "getdel"),
        b"GETEX" => (strings::getex, -2, "getex"),
        b"MGET" => (strings::mget, -2, "mget"),
        b"MSET" => (strings::mset, -3, "mset"),
        b"MSETNX" => (strings::msetnx, -3, "msetnx"),
        b"INCR" => (strings::incr, 2, "incr"),
        b"DECR" => (strings::decr, 2, "decr"),
        b"INCRBY" => (strings::incrby, 3, "incrby"),
        b"DECRBY" => (strings::decrby, 3, "decrby"),
        b"APPEND" => (strings::append, 3, "append"),
        b"STRLEN" => (strings::strlen, 2, "strlen"),
        b"GETRANGE" => (strings::getrange, 4, "getrange"),
        b"SUBSTR" => (strings::getrange, 4, "substr"),
        b"DEL" => (keys::del, -2, "del"),
        b"UNLINK" => (keys::unlink, -2, "unlink"),
        b"EXISTS" => (keys::exists, -2, "exists"),
        b"TOUCH" => (keys::touch, -2, "touch"),
        b"EXPIRE" => (keys::expire, -3, "expire"),
        b"PEXPIRE" => (keys::pexpire, -3, "pexpire"),
        b"EXPIREAT" => (keys::expireat, -3, "expireat"),
        b"PEXPIREAT" => (keys::pexpireat, -3, "pexpireat"),
        b"TTL" => (keys::ttl, 2, "ttl"),
        b"PTTL" => (keys::pttl, 2, "pttl"),
        b"EXPIRETIME" => (keys::expiretime, 2, "expiretime"),
        b"PEXPIRETIME" => (keys::pexpiretime, 2, "pexpiretime"),
        b"PERSIST" => (keys::persist, 2, "persist"),
        b"TYPE" => (keys::type_, 2, "type"),
        b"KEYS" => (keys::keys, 2, "keys"),
        b"SCAN" => (keys::scan, -2, "scan"),
        b"RANDOMKEY" => (keys::randomkey, 1, "randomkey"),
        b"RENAME" => (keys::rename, 3, "rename"),
        b"RENAMENX" => (keys::renamenx, 3, "renamenx"),
        b"DBSIZE" => (keys::dbsize, 1, "dbsize"),
        b"FLUSHDB" => (keys::flush, -1, "flushdb"),
        b"FLUSHALL" => (keys::flush, -1, "flushall"),
        b"PING" => (server::ping, -1, "ping"),
        b"ECHO" => (server::echo, 2, "echo"),
        b"SELECT" => (server::select, 2, "select"),
        b"QUIT" => (server::quit, -1, "quit"),
        b"RESET" => (server::reset, 1, "reset"),
        b"AUTH" => (server::auth, -2, "auth"),
        b"HELLO" => (server::hello, -1, "hello"),
        b"CLIENT" => (server::client, -2, "client"),
        b"COMMAND" => (server::command, -1, "command"),
        b"CONFIG" => (server::config, -2, "config"),
        b"ACL" => (acl::acl, -2, "acl"),
        b"INFO" => (server::info, -1, "info"),
        b"TIME" => (server::time, 1, "time"),
        b"MEMORY" => (server::memory, -2, "memory"),
        b"SAVE" => (server::save, 1, "save"),
        b"BGSAVE" => (server::bgsave, 1, "bgsave"),
        b"LASTSAVE" => (server::lastsave, 1, "lastsave"),
        b"BGREWRITEAOF" => (server::bgrewriteaof, 1, "bgrewriteaof"),
        b"SHUTDOWN" => (server::shutdown, -1, "shutdown"),
        b"HSET" => (hashes::hset, -4, "hset"),
        b"HMSET" => (hashes::hmset, -4, "hmset"),
        b"HGET" => (hashes::hget, 3, "hget"),
        b"HMGET" => (hashes::hmget, -3, "hmget"),
        b"HDEL" => (hashes::hdel, -3, "hdel"),
        b"HEXISTS" => (hashes::hexists, 3, "hexists"),
        b"HLEN" => (hashes::hlen, 2, "hlen"),
        b"HGETALL" => (hashes::hgetall, 2, "hgetall"),
        b"HKEYS" => (hashes::hkeys, 2, "hkeys"),
        b"HVALS" => (hashes::hvals, 2, "hvals"),
        b"HINCRBY" => (hashes::hincrby, 4, "hincrby"),
        b"HSCAN" => (hashes::hscan, -3, "hscan"),
        b"HEXPIRE" => (hashes::hexpire, -6, "hexpire"),
        b"HPTTL" => (hashes::hpttl, -5, "hpttl"),
        b"ZADD" => (zsets::zadd, -4, "zadd"),
        b"ZREM" => (zsets::zrem, -3, "zrem"),
        b"ZSCORE" => (zsets::zscore, 3, "zscore"),
        b"ZRANK" => (zsets::zrank, 3, "zrank"),
        b"ZREVRANK" => (zsets::zrevrank, 3, "zrevrank"),
        b"ZCARD" => (zsets::zcard, 2, "zcard"),
        b"ZRANGE" => (zsets::zrange, -4, "zrange"),
        b"ZREVRANGE" => (zsets::zrevrange, -4, "zrevrange"),
        b"ZRANGEBYSCORE" => (zsets::zrangebyscore, -4, "zrangebyscore"),
        b"ZREMRANGEBYSCORE" => (zsets::zremrangebyscore, 4, "zremrangebyscore"),
        b"ZINCRBY" => (zsets::zincrby, 4, "zincrby"),
        b"LPUSH" => (lists::lpush, -3, "lpush"),
        b"RPUSH" => (lists::rpush, -3, "rpush"),
        b"LPOP" => (lists::lpop, -2, "lpop"),
        b"RPOP" => (lists::rpop, -2, "rpop"),
        b"LLEN" => (lists::llen, 2, "llen"),
        b"LRANGE" => (lists::lrange, 4, "lrange"),
        b"LINDEX" => (lists::lindex, 3, "lindex"),
        b"LSET" => (lists::lset, 4, "lset"),
        b"LREM" => (lists::lrem, 4, "lrem"),
        b"LTRIM" => (lists::ltrim, 4, "ltrim"),
        b"BLPOP" => (lists::blpop, -3, "blpop"),
        b"BRPOP" => (lists::brpop, -3, "brpop"),
        b"SADD" => (sets::sadd, -3, "sadd"),
        b"SREM" => (sets::srem, -3, "srem"),
        b"SMEMBERS" => (sets::smembers, 2, "smembers"),
        b"SISMEMBER" => (sets::sismember, 3, "sismember"),
        b"SMISMEMBER" => (sets::smismember, -3, "smismember"),
        b"SCARD" => (sets::scard, 2, "scard"),
        b"SPOP" => (sets::spop, -2, "spop"),
        b"SRANDMEMBER" => (sets::srandmember, -2, "srandmember"),
        b"SUNION" => (sets::sunion, -2, "sunion"),
        b"SINTER" => (sets::sinter, -2, "sinter"),
        b"SDIFF" => (sets::sdiff, -2, "sdiff"),
        b"SSCAN" => (sets::sscan, -3, "sscan"),
        b"PREFIX.DEL" => (prefix::del, 2, "prefix.del"),
        b"PREFIX.BUMP" => (prefix::del, 2, "prefix.bump"),
        b"PREFIX.CONFIG" => (prefix::config, -3, "prefix.config"),
        b"PREFIX.INFO" => (prefix::info, -1, "prefix.info"),
        b"SW.SET" => (swr::sw_set, -7, "sw.set"),
        b"SW.GET" => (swr::sw_get, 2, "sw.get"),
        b"EVAL" => (lua::eval, -3, "eval"),
        b"EVALSHA" => (lua::evalsha, -3, "evalsha"),
        b"EVAL_RO" => (lua::eval_ro, -3, "eval_ro"),
        b"EVALSHA_RO" => (lua::evalsha_ro, -3, "evalsha_ro"),
        b"SCRIPT" => (lua::script, -2, "script"),
        b"WATCH" => (watch, -2, "watch"),
        b"UNWATCH" => (unwatch, 1, "unwatch"),
        b"PUBLISH" => (pubsub::publish, 3, "publish"),
        b"SUBSCRIBE" => (pubsub::subscribe, -2, "subscribe"),
        b"UNSUBSCRIBE" => (pubsub::unsubscribe, -1, "unsubscribe"),
        b"PSUBSCRIBE" => (pubsub::psubscribe, -2, "psubscribe"),
        b"PUNSUBSCRIBE" => (pubsub::punsubscribe, -1, "punsubscribe"),
        b"PUBSUB" => (pubsub::pubsub, -2, "pubsub"),
        b"XADD" => (streams::xadd, -5, "xadd"),
        b"XLEN" => (streams::xlen, 2, "xlen"),
        b"XRANGE" => (streams::xrange, -4, "xrange"),
        b"XREVRANGE" => (streams::xrevrange, -4, "xrevrange"),
        b"XDEL" => (streams::xdel, -3, "xdel"),
        b"XTRIM" => (streams::xtrim, -4, "xtrim"),
        b"XREAD" => (streams::xread, -4, "xread"),
        b"XGROUP" => (streams::xgroup, -2, "xgroup"),
        b"XREADGROUP" => (streams::xreadgroup, -7, "xreadgroup"),
        b"XACK" => (streams::xack, -4, "xack"),
        b"XPENDING" => (streams::xpending, -3, "xpending"),
        b"XCLAIM" => (streams::xclaim, -6, "xclaim"),
        b"XINFO" => (streams::xinfo, -3, "xinfo"),
        b"REPLICAOF" => (replication::replicaof, 3, "replicaof"),
        b"SLAVEOF" => (replication::replicaof, 3, "slaveof"),
        b"WAIT" => (replication::wait, 3, "wait"),
        b"REPLCONF" => (replication::replconf, -3, "replconf"),
        b"REPLSYNC" => (replication::replsync, 3, "replsync"),
        b"CLUSTER" => (cluster::cluster, -2, "cluster"),
        b"ASKING" => (cluster::asking, 1, "asking"),
        b"READONLY" => (cluster::readonly, 1, "readonly"),
        b"READWRITE" => (cluster::readwrite, 1, "readwrite"),
        b"DUMP" => (cluster::dump, 2, "dump"),
        b"RESTORE" => (cluster::restore, -4, "restore"),
        b"MIGRATE" => (cluster::migrate, -6, "migrate"),
        _ => return None,
    })
}

fn check_acl(c: &mut Ctx, cmd: &[u8], lname: &str, args: &Args) -> bool {
    if c.session.username == "default" && c.shared.acl.is_fast_unrestricted() {
        return true;
    }
    match c.shared.acl.check_access(&c.session.username, cmd, args) {
        Ok(()) => true,
        Err(AccessError::CommandDenied) => {
            reply::error(
                c.out,
                &format!("NOPERM this user has no permissions to run the '{lname}' command"),
            );
            false
        }
        Err(AccessError::KeyDenied) => {
            reply::error(
                c.out,
                "NOPERM this user has no permissions to access one of the keys used as arguments",
            );
            false
        }
    }
}

/// `ERR unknown command 'x', with args beginning with: 'a' 'b' `, built like Redis does.
fn unknown_command(out: &mut Vec<u8>, args: &Args) {
    fn clip(b: &[u8], max: usize) -> String {
        String::from_utf8_lossy(&b[..b.len().min(max)])
            .chars()
            .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
            .collect()
    }
    let mut rest = String::new();
    for a in args.iter().skip(1) {
        if rest.len() >= 128 {
            break;
        }
        rest.push_str(&format!("'{}' ", clip(a, 128 - rest.len())));
    }
    reply::error(
        out,
        &format!(
            "ERR unknown command '{}', with args beginning with: {}",
            clip(args.get(0), 128),
            rest
        ),
    );
}

fn watch(c: &mut Ctx, args: &Args) {
    if c.session.txn.is_some() {
        return reply::error(c.out, "ERR WATCH inside MULTI is not allowed");
    }
    c.session.ensure_watching(c.db);
    for key in args.iter().skip(1) {
        c.session.watch_key(c.db, key, c.clock.ms);
    }
    reply::ok(c.out);
}

fn unwatch(c: &mut Ctx, _args: &Args) {
    c.session.clear_watched();
    reply::ok(c.out);
}

fn multi(c: &mut Ctx) {
    if c.session.txn.is_some() {
        return reply::error(c.out, "ERR MULTI calls can not be nested");
    }
    c.session.txn = Some(Txn {
        queue: Vec::new(),
        queued_bytes: 0,
        dirty: false,
    });
    reply::ok(c.out);
}

fn discard(c: &mut Ctx) {
    if c.session.txn.is_none() {
        return reply::error(c.out, "ERR DISCARD without MULTI");
    }
    c.session.txn = None;
    c.session.clear_watched();
    reply::ok(c.out);
}

fn queue_command(c: &mut Ctx, args: &Args, cmd: &[u8]) {
    if !c.session.authenticated && !matches!(cmd, b"AUTH" | b"HELLO" | b"QUIT" | b"RESET") {
        return reply::error(c.out, "NOAUTH Authentication required.");
    }
    if cmd == b"WATCH" {
        return reply::error(c.out, "ERR WATCH inside MULTI is not allowed");
    }
    if matches!(
        cmd,
        b"SUBSCRIBE"
            | b"UNSUBSCRIBE"
            | b"PSUBSCRIBE"
            | b"PUNSUBSCRIBE"
            | b"REPLSYNC"
            | b"MIGRATE"
            | b"SHUTDOWN"
    ) {
        if let Some(txn) = c.session.txn.as_mut() {
            txn.dirty = true;
        }
        return reply::error(c.out, "ERR Command not allowed inside a transaction");
    }
    let Some((_, arity, lname)) = command_spec(cmd) else {
        if let Some(txn) = c.session.txn.as_mut() {
            txn.dirty = true;
        }
        return unknown_command(c.out, args);
    };
    if !arity_ok(args.len(), arity) {
        if let Some(txn) = c.session.txn.as_mut() {
            txn.dirty = true;
        }
        return reply::wrong_arity(c.out, lname);
    }
    if !check_acl(c, cmd, lname, args) {
        if let Some(txn) = c.session.txn.as_mut() {
            txn.dirty = true;
        }
        return;
    }
    let cmd_bytes = args
        .iter()
        .map(|a| a.len())
        .sum::<usize>()
        .saturating_add(args.len().saturating_mul(std::mem::size_of::<Vec<u8>>()));
    let max_bytes =
        usize::try_from(c.shared.config.client_query_buffer_limit).unwrap_or(usize::MAX);
    if let Some(txn) = c.session.txn.as_mut() {
        if txn.queue.len() >= MAX_TXN_QUEUE_LEN
            || (max_bytes > 0 && txn.queued_bytes.saturating_add(cmd_bytes) > max_bytes)
        {
            txn.dirty = true;
            return reply::error(c.out, "ERR MULTI queue limit exceeded");
        }
        txn.queued_bytes = txn.queued_bytes.saturating_add(cmd_bytes);
        txn.queue.push(args.iter().map(|a| a.to_vec()).collect());
    }
    reply::simple(c.out, b"QUEUED");
}

fn exec_txn(c: &mut Ctx, clock: Clock) {
    let Some(txn) = c.session.txn.take() else {
        return reply::error(c.out, "ERR EXEC without MULTI");
    };
    if txn.dirty {
        c.session.clear_watched();
        return reply::error(
            c.out,
            "EXECABORT Transaction discarded because of previous errors.",
        );
    }
    let aborted = c.session.watched_dirty(c.db, clock.ms);
    c.session.clear_watched();
    if aborted {
        return reply::null_array(c.out, c.session.resp3);
    }
    let shared = c.shared;
    let output_limit =
        usize::try_from(shared.config.client_output_buffer_limit).unwrap_or(usize::MAX);
    reply::array(c.out, txn.queue.len());
    let mut arg_buf = Vec::new();
    let mut arg_ranges = Vec::new();
    for argv in txn.queue {
        run_queued(
            shared,
            c.session,
            &argv,
            clock,
            c.out,
            &mut arg_buf,
            &mut arg_ranges,
        );
        if output_limit > 0 && c.out.len() > output_limit {
            c.session.close = true;
            break;
        }
    }
}

fn run_queued(
    shared: &Shared,
    session: &mut Session,
    argv: &[Vec<u8>],
    clock: Clock,
    out: &mut Vec<u8>,
    buf: &mut Vec<u8>,
    ranges: &mut Vec<(usize, usize)>,
) {
    buf.clear();
    ranges.clear();
    for arg in argv {
        let start = buf.len();
        buf.extend_from_slice(arg);
        ranges.push((start, buf.len()));
    }
    let args = Args::new(buf, ranges);
    session.in_exec = true;
    execute(shared, session, &args, clock, out);
    session.in_exec = false;
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn script_exec_lock_writer_excludes_readers_on_every_thread() {
        use std::sync::atomic::AtomicBool;
        use std::sync::mpsc;
        use std::time::Duration;

        let lock = Arc::new(ScriptExecLock::new(8));
        let n = lock.slots.len();
        assert!(n.is_power_of_two() && (4..=MAX_SCRIPT_LOCK_SLOTS).contains(&n));

        // Readers on distinct threads (distinct slots) do not block each other.
        let guards: Vec<_> = (0..4)
            .map(|_| {
                let l = Arc::clone(&lock);
                std::thread::spawn(move || {
                    let _g = l.read();
                    std::thread::sleep(Duration::from_millis(20));
                })
            })
            .collect();
        for g in guards {
            g.join().unwrap();
        }

        // While a writer holds the lock, no reader on any thread can enter.
        let writer = lock.write();
        let entered = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let readers: Vec<_> = (0..n * 2)
            .map(|_| {
                let (l, e, tx) = (Arc::clone(&lock), Arc::clone(&entered), tx.clone());
                std::thread::spawn(move || {
                    let _g = l.read();
                    e.store(true, Relaxed);
                    let _ = tx.send(());
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !entered.load(Relaxed),
            "reader entered while writer held the lock"
        );
        drop(writer);
        for _ in 0..n * 2 {
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        for r in readers {
            r.join().unwrap();
        }

        // Concurrent writers acquire slots in order and never deadlock.
        let writers: Vec<_> = (0..4)
            .map(|_| {
                let l = Arc::clone(&lock);
                std::thread::spawn(move || {
                    for _ in 0..200 {
                        let _w = l.write();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
    }

    #[test]
    fn wal_write_error_fails_closed_for_write_commands_but_allows_reads() {
        let dir = std::env::temp_dir().join(format!(
            "crabcache-wal-failclosed-{}-{}",
            std::process::id(),
            crate::cluster::now_unix_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config::parse_from([
            "crabcache",
            "--port",
            "0",
            "--threads",
            "2",
            "--dir",
            dir.to_str().unwrap(),
            "--appendonly",
            "true",
        ]);
        let shared = Arc::new(Shared::try_new(cfg).unwrap());
        let mut session = Session::new(&shared, "127.0.0.1:1234".into());

        let run = |shared: &Arc<Shared>, session: &mut Session, raw: &[u8]| -> Vec<u8> {
            let mut parser = crate::protocol::Parser::new();
            let crate::protocol::Parsed::Command { .. } =
                parser.parse(raw, &shared.config.limits()).unwrap()
            else {
                panic!("expected command");
            };
            let args = Args::new(raw, &parser.args);
            let mut out = Vec::new();
            execute(shared, session, &args, shared.db.clock(), &mut out);
            out
        };

        assert_eq!(
            run(
                &shared,
                &mut session,
                b"*3\r\n$3\r\nSET\r\n$2\r\nk1\r\n$2\r\nv1\r\n"
            ),
            b"+OK\r\n"
        );

        shared.persist.set_write_error_for_test(true);

        // Write commands fail closed.
        let set_err = run(
            &shared,
            &mut session,
            b"*3\r\n$3\r\nSET\r\n$2\r\nk2\r\n$2\r\nv2\r\n",
        );
        assert_eq!(set_err, b"-ERR WAL write failed\r\n");

        // Read commands continue serving existing keys.
        let get_ok = run(&shared, &mut session, b"*2\r\n$3\r\nGET\r\n$2\r\nk1\r\n");
        assert_eq!(get_ok, b"$2\r\nv1\r\n");
        let get_missing = run(&shared, &mut session, b"*2\r\n$3\r\nGET\r\n$2\r\nk2\r\n");
        assert_eq!(get_missing, b"$-1\r\n");

        // Even the very first SET whose WAL log_frame fails returns -ERR WAL write failed.
        let dir2 = std::env::temp_dir().join(format!(
            "crabcache-wal-firsterr-{}-{}",
            std::process::id(),
            crate::cluster::now_unix_ms()
        ));
        std::fs::create_dir_all(&dir2).unwrap();
        let cfg2 = Config::parse_from([
            "crabcache",
            "--port",
            "0",
            "--threads",
            "2",
            "--dir",
            dir2.to_str().unwrap(),
            "--appendonly",
            "true",
        ]);
        let shared2 = Arc::new(Shared::try_new(cfg2).unwrap());
        let mut session2 = Session::new(&shared2, "127.0.0.1:1234".into());
        shared2.persist.close_wal_for_test();
        let first_err = run(
            &shared2,
            &mut session2,
            b"*3\r\n$3\r\nSET\r\n$2\r\nk1\r\n$2\r\nv1\r\n",
        );
        assert_eq!(first_err, b"-ERR WAL write failed\r\n");
        assert!(shared2.persist.has_write_error());

        drop(session2);
        drop(shared2);
        let _ = std::fs::remove_dir_all(&dir2);

        drop(session);
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
