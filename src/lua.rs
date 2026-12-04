//! Sandboxed Lua 5.1 scripting engine (`EVAL`, `EVALSHA`, `EVAL_RO`, `EVALSHA_RO`, `SCRIPT`).

use crate::commands::{self, Ctx, Session, Shared};
use crate::protocol::{Args, reply};
use crate::store::Clock;
use crate::util::parse_i64;
use ahash::RandomState;
use hashbrown::HashMap;
use mlua::{
    Function, HookTriggers, Lua, LuaOptions, MultiValue, RegistryKey, StdLib, Table, Value, VmState,
};
use parking_lot::{Mutex, MutexGuard, RwLock};
use std::cell::RefCell;
use std::io::Write as _;
use std::sync::Arc;
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::time::Instant;

const MAX_NESTING_DEPTH: usize = 128;
const HOOK_INSTRUCTION_INTERVAL: u32 = 10_000;
const KEY_LOCK_STRIPES: usize = 256;

static NEXT_ENGINE_ID: AtomicU64 = AtomicU64::new(1);

/// Computes the raw 20-byte SHA-1 digest of `script`.
pub fn sha1_bytes(script: &[u8]) -> [u8; 20] {
    sha1_smol::Sha1::from(script).digest().bytes()
}

/// Formats a 20-byte SHA-1 digest as 40 lowercase hex characters.
pub fn format_sha1(bytes: &[u8; 20]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(40);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Computes the 40-char lowercase hex SHA-1 digest of `script`.
pub fn sha1_hex(script: &[u8]) -> String {
    format_sha1(&sha1_bytes(script))
}

/// Parses a 40-char hex SHA-1 digest (case-insensitive).
pub fn parse_sha1_hex(s: &[u8]) -> Option<[u8; 20]> {
    if s.len() != 40 {
        return None;
    }
    let hex_val = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let mut out = [0u8; 20];
    for (i, &[hi, lo]) in s.as_chunks::<2>().0.iter().enumerate() {
        out[i] = (hex_val(hi)? << 4) | hex_val(lo)?;
    }
    Some(out)
}

/// Thread-safe cache of Lua script sources keyed by SHA-1 digest.
#[derive(Default)]
pub struct ScriptCache {
    scripts: RwLock<HashMap<[u8; 20], Vec<u8>, RandomState>>,
    epoch: AtomicU64,
}

impl ScriptCache {
    pub fn insert(&self, sha1: [u8; 20], script: Vec<u8>) {
        self.scripts.write().insert(sha1, script);
    }

    pub fn get(&self, sha1: &[u8; 20]) -> Option<Vec<u8>> {
        self.scripts.read().get(sha1).cloned()
    }

    pub fn exists(&self, sha1: &[u8; 20]) -> bool {
        self.scripts.read().contains_key(sha1)
    }

    pub fn flush(&self) {
        self.scripts.write().clear();
        self.epoch.fetch_add(1, Release);
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.load(Acquire)
    }
}

#[repr(align(128))]
struct PaddedMutex(Mutex<()>);

struct KeyLockStripes {
    stripes: Box<[PaddedMutex]>,
    fallback: PaddedMutex,
}

#[allow(dead_code)]
enum KeyLockGuard<'a> {
    None,
    Single(MutexGuard<'a, ()>),
    Pair(MutexGuard<'a, ()>, MutexGuard<'a, ()>),
    Many(Vec<MutexGuard<'a, ()>>),
}

#[inline]
fn stripe_index(key: &[u8]) -> usize {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in key {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    (h as usize) & (KEY_LOCK_STRIPES - 1)
}

impl KeyLockStripes {
    fn new() -> Self {
        let stripes = (0..KEY_LOCK_STRIPES)
            .map(|_| PaddedMutex(Mutex::new(())))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            stripes,
            fallback: PaddedMutex(Mutex::new(())),
        }
    }

    fn lock(&self, eval_args: &EvalArgs<'_>) -> KeyLockGuard<'_> {
        match eval_args.keys {
            [] => {
                if eval_args.read_only {
                    KeyLockGuard::None
                } else {
                    KeyLockGuard::Single(self.fallback.0.lock())
                }
            }
            [k] => KeyLockGuard::Single(self.stripes[stripe_index(k)].0.lock()),
            [k1, k2] => {
                let a = stripe_index(k1);
                let b = stripe_index(k2);
                if a == b {
                    KeyLockGuard::Single(self.stripes[a].0.lock())
                } else if a < b {
                    KeyLockGuard::Pair(self.stripes[a].0.lock(), self.stripes[b].0.lock())
                } else {
                    KeyLockGuard::Pair(self.stripes[b].0.lock(), self.stripes[a].0.lock())
                }
            }
            keys => {
                // Deduplicate and lock in strictly ascending stripe order to prevent deadlocks.
                let mut bits = [0u64; KEY_LOCK_STRIPES / 64];
                for k in keys {
                    let idx = stripe_index(k);
                    bits[idx >> 6] |= 1u64 << (idx & 63);
                }
                let mut guards = Vec::with_capacity(keys.len().min(KEY_LOCK_STRIPES));
                for (word_idx, &word) in bits.iter().enumerate() {
                    let mut w = word;
                    while w != 0 {
                        let tz = w.trailing_zeros() as usize;
                        let idx = (word_idx << 6) | tz;
                        guards.push(self.stripes[idx].0.lock());
                        w &= w - 1;
                    }
                }
                KeyLockGuard::Many(guards)
            }
        }
    }
}

/// Sandboxed Lua 5.1 execution engine using per-thread VMs and striped key locks.
pub struct LuaEngine {
    engine_id: u64,
    alive: Arc<AtomicBool>,
    key_locks: KeyLockStripes,
    pub cache: ScriptCache,
    pub time_limit_ms: AtomicU64,
}

impl Drop for LuaEngine {
    fn drop(&mut self) {
        self.alive.store(false, Relaxed);
    }
}

struct TimeoutState {
    start: Instant,
    deadline_ns: AtomicU64,
    limit_ms: AtomicU64,
    timed_out: AtomicBool,
}

struct LuaScratch {
    arg_buf: Vec<u8>,
    arg_ranges: Vec<(usize, usize)>,
    sub_out: Vec<u8>,
}

impl LuaScratch {
    fn new() -> Self {
        Self {
            arg_buf: Vec::with_capacity(128),
            arg_ranges: Vec::with_capacity(8),
            sub_out: Vec::with_capacity(128),
        }
    }
}

struct LuaInner {
    lua: Lua,
    epoch: u64,
    compiled: HashMap<[u8; 20], RegistryKey, RandomState>,
    timeout: Arc<TimeoutState>,
    hook_installed: bool,
    keys_tbl: Table,
    argv_tbl: Table,
    prev_keys_len: usize,
    prev_argv_len: usize,
    env_mt: Table,
    redis_tbl: Table,
    scratch: LuaScratch,
}

struct ThreadVmSlot {
    engine_id: u64,
    alive: Arc<AtomicBool>,
    inner: LuaInner,
}

thread_local! {
    static THREAD_VMS: RefCell<Vec<ThreadVmSlot>> = const { RefCell::new(Vec::new()) };
}

/// Inputs for a single Lua script invocation.
pub struct EvalArgs<'a> {
    pub keys: &'a [&'a [u8]],
    pub argv: &'a [&'a [u8]],
    pub read_only: bool,
}

impl LuaEngine {
    pub fn new(time_limit_ms: u64) -> Self {
        Self {
            engine_id: NEXT_ENGINE_ID.fetch_add(1, Relaxed),
            alive: Arc::new(AtomicBool::new(true)),
            key_locks: KeyLockStripes::new(),
            cache: ScriptCache::default(),
            time_limit_ms: AtomicU64::new(time_limit_ms),
        }
    }

    fn with_thread_vm<R>(
        &self,
        f: impl FnOnce(&mut LuaInner) -> Result<R, String>,
    ) -> Result<R, String> {
        let cache_epoch = self.cache.epoch();
        THREAD_VMS.with(|cell| {
            let mut vms = cell.borrow_mut();
            let pos = if let Some(idx) = vms.iter().position(|s| s.engine_id == self.engine_id) {
                idx
            } else {
                vms.retain(|s| s.alive.load(Relaxed));
                let inner =
                    LuaInner::new(cache_epoch).map_err(|e| format!("ERR Lua init failed: {e}"))?;
                vms.push(ThreadVmSlot {
                    engine_id: self.engine_id,
                    alive: Arc::clone(&self.alive),
                    inner,
                });
                vms.len() - 1
            };
            let inner = &mut vms[pos].inner;
            if inner.epoch != cache_epoch {
                inner.compiled.clear();
                inner.epoch = cache_epoch;
            }
            f(inner)
        })
    }

    /// Compiles and caches a script via `SCRIPT LOAD`, returning its 40-char hex SHA-1.
    pub fn load_script(&self, script: &[u8]) -> Result<String, String> {
        let sha1 = sha1_bytes(script);
        let sha_hex = format_sha1(&sha1);
        self.with_thread_vm(|inner| {
            let chunk_name = format!("@user_script_{sha_hex}");
            let func = inner
                .lua
                .load(script)
                .set_name(chunk_name)
                .into_function()
                .map_err(|e| format!("ERR Error compiling script (new function): {e}"))?;
            let key = inner
                .lua
                .create_registry_value(func)
                .map_err(|e| format!("ERR Error caching script: {e}"))?;
            inner.compiled.insert(sha1, key);
            Ok(())
        })?;
        self.cache.insert(sha1, script.to_vec());
        Ok(sha_hex)
    }

    /// Executes a script (caching it by SHA-1) atomically across overlapping keys.
    pub fn eval(&self, c: &mut Ctx<'_>, script: &[u8], eval_args: EvalArgs<'_>) {
        let sha1 = sha1_bytes(script);
        self.eval_with_sha1(c, sha1, Some(script), eval_args);
    }

    /// Executes a previously cached script by SHA-1 atomically across overlapping keys.
    pub fn eval_sha1(&self, c: &mut Ctx<'_>, sha1: [u8; 20], eval_args: EvalArgs<'_>) {
        self.eval_with_sha1(c, sha1, None, eval_args);
    }

    fn eval_with_sha1(
        &self,
        c: &mut Ctx<'_>,
        sha1: [u8; 20],
        source: Option<&[u8]>,
        eval_args: EvalArgs<'_>,
    ) {
        let limit_ms = self.time_limit_ms.load(Relaxed);
        let res = self.with_thread_vm(|inner| {
            let mut sha_hex: Option<String> = None;
            let func: Function = if let Some(key) = inner.compiled.get(&sha1) {
                match inner.lua.registry_value::<Function>(key) {
                    Ok(f) => f,
                    Err(e) => {
                        reply::error(c.out, &format!("ERR Error loading script: {e}"));
                        return Ok(());
                    }
                }
            } else {
                let owned_source;
                let script = match source {
                    Some(s) => s,
                    None => match self.cache.get(&sha1) {
                        Some(cached) => {
                            owned_source = cached;
                            &owned_source
                        }
                        None => {
                            reply::error(c.out, "NOSCRIPT No matching script. Please use EVAL.");
                            return Ok(());
                        }
                    },
                };
                let hex = format_sha1(&sha1);
                let chunk_name = format!("@user_script_{hex}");
                sha_hex = Some(hex);
                let f = match inner.lua.load(script).set_name(chunk_name).into_function() {
                    Ok(f) => f,
                    Err(e) => {
                        reply::error(
                            c.out,
                            &format!("ERR Error compiling script (new function): {e}"),
                        );
                        return Ok(());
                    }
                };
                if let Ok(key) = inner.lua.create_registry_value(f.clone()) {
                    inner.compiled.insert(sha1, key);
                }
                if source.is_some() && !self.cache.exists(&sha1) {
                    self.cache.insert(sha1, script.to_vec());
                }
                f
            };

            let _key_guard = self.key_locks.lock(&eval_args);
            let result = run_sandboxed(inner, func, c, eval_args, limit_ms);
            drop(_key_guard);

            if let Err(err) = result {
                let hex = sha_hex.unwrap_or_else(|| format_sha1(&sha1));
                reply::error(c.out, &format_script_error(&err, &hex));
            }
            Ok(())
        });

        if let Err(msg) = res {
            reply::error(c.out, &msg);
        }
    }
}

impl LuaInner {
    fn new(epoch: u64) -> mlua::Result<Self> {
        let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH;
        let lua = Lua::new_with(libs, LuaOptions::default())?;
        let timeout = Arc::new(TimeoutState {
            start: Instant::now(),
            deadline_ns: AtomicU64::new(u64::MAX),
            limit_ms: AtomicU64::new(0),
            timed_out: AtomicBool::new(false),
        });
        let redis_tbl = configure_sandbox(&lua, &timeout)?;
        let globals = lua.globals();
        let keys_tbl = lua.create_table()?;
        let argv_tbl = lua.create_table()?;
        globals.raw_set("KEYS", keys_tbl.clone())?;
        globals.raw_set("ARGV", argv_tbl.clone())?;
        let env_mt = lua.create_table_with_capacity(0, 1)?;
        env_mt.raw_set("__index", globals)?;
        Ok(Self {
            lua,
            epoch,
            compiled: HashMap::with_hasher(RandomState::new()),
            timeout,
            hook_installed: false,
            keys_tbl,
            argv_tbl,
            prev_keys_len: 0,
            prev_argv_len: 0,
            env_mt,
            redis_tbl,
            scratch: LuaScratch::new(),
        })
    }
}

fn configure_sandbox(lua: &Lua, timeout: &Arc<TimeoutState>) -> mlua::Result<Table> {
    let globals = lua.globals();
    for forbidden in [
        "dofile", "loadfile", "io", "os", "package", "debug", "require", "module",
    ] {
        globals.set(forbidden, Value::Nil)?;
    }

    // Wrap pcall/xpcall so an execution timeout cannot be caught and swallowed inside Lua.
    let orig_pcall: Function = globals.get("pcall")?;
    let state = Arc::clone(timeout);
    let safe_pcall =
        lua.create_function(move |_, args: MultiValue| -> mlua::Result<MultiValue> {
            let res: MultiValue = orig_pcall.call(args)?;
            if state.timed_out.load(Relaxed) {
                return Err(mlua::Error::RuntimeError(
                    "Script exceeded lua-time-limit".to_string(),
                ));
            }
            Ok(res)
        })?;
    globals.set("pcall", safe_pcall)?;

    let orig_xpcall: Function = globals.get("xpcall")?;
    let state = Arc::clone(timeout);
    let safe_xpcall =
        lua.create_function(move |_, args: MultiValue| -> mlua::Result<MultiValue> {
            let res: MultiValue = orig_xpcall.call(args)?;
            if state.timed_out.load(Relaxed) {
                return Err(mlua::Error::RuntimeError(
                    "Script exceeded lua-time-limit".to_string(),
                ));
            }
            Ok(res)
        })?;
    globals.set("xpcall", safe_xpcall)?;

    globals.set("bit", build_bit_lib(lua)?)?;
    globals.set("cjson", build_cjson_lib(lua)?)?;
    let redis_tbl = build_redis_lib(lua)?;
    globals.set("redis", redis_tbl.clone())?;
    Ok(redis_tbl)
}

struct ScriptExecCtx<'a> {
    shared: &'a Shared,
    session: &'a mut Session,
    clock: Clock,
    read_only: bool,
    scratch: &'a mut LuaScratch,
}

fn run_sandboxed(
    inner: &mut LuaInner,
    func: Function,
    c: &mut Ctx<'_>,
    eval_args: EvalArgs<'_>,
    limit_ms: u64,
) -> Result<(), mlua::Error> {
    let lua = &inner.lua;
    inner.timeout.timed_out.store(false, Relaxed);

    for (i, k) in eval_args.keys.iter().enumerate() {
        inner.keys_tbl.raw_set(i + 1, lua.create_string(k)?)?;
    }
    for i in (eval_args.keys.len() + 1)..=inner.prev_keys_len {
        inner.keys_tbl.raw_set(i, Value::Nil)?;
    }
    inner.prev_keys_len = eval_args.keys.len();

    for (i, a) in eval_args.argv.iter().enumerate() {
        inner.argv_tbl.raw_set(i + 1, lua.create_string(a)?)?;
    }
    for i in (eval_args.argv.len() + 1)..=inner.prev_argv_len {
        inner.argv_tbl.raw_set(i, Value::Nil)?;
    }
    inner.prev_argv_len = eval_args.argv.len();

    // Per-invocation environment table prevents globals written by one script from leaking to the next.
    let env = lua.create_table()?;
    env.set_metatable(Some(inner.env_mt.clone()))?;
    func.set_environment(env)?;

    if limit_ms > 0 {
        let now_ns = inner.timeout.start.elapsed().as_nanos() as u64;
        let deadline_ns = now_ns.saturating_add(limit_ms.saturating_mul(1_000_000));
        inner.timeout.limit_ms.store(limit_ms, Relaxed);
        inner.timeout.deadline_ns.store(deadline_ns, Relaxed);
        if !inner.hook_installed {
            let state = Arc::clone(&inner.timeout);
            lua.set_hook(
                HookTriggers::new().every_nth_instruction(HOOK_INSTRUCTION_INTERVAL),
                move |_lua, _debug| {
                    let limit = state.limit_ms.load(Relaxed);
                    if limit == 0 {
                        return Ok(VmState::Continue);
                    }
                    let elapsed_ns = state.start.elapsed().as_nanos() as u64;
                    if elapsed_ns >= state.deadline_ns.load(Relaxed) {
                        state.timed_out.store(true, Relaxed);
                        Err(mlua::Error::RuntimeError(format!(
                            "Script exceeded lua-time-limit ({limit} ms)"
                        )))
                    } else {
                        Ok(VmState::Continue)
                    }
                },
            )?;
            inner.hook_installed = true;
        }
    } else if inner.hook_installed {
        lua.remove_hook();
        inner.hook_installed = false;
    }

    let resp3 = c.session.resp3;
    let out = &mut *c.out;
    let exec_ctx = RefCell::new(ScriptExecCtx {
        shared: c.shared,
        session: c.session,
        clock: c.clock,
        read_only: eval_args.read_only,
        scratch: &mut inner.scratch,
    });
    let redis_tbl = &inner.redis_tbl;

    lua.scope(|scope| {
        let call_fn = scope.create_function_mut(|lua, args: MultiValue| {
            dispatch_redis_call(lua, &exec_ctx, args, false)
        })?;
        let pcall_fn = scope.create_function_mut(|lua, args: MultiValue| {
            dispatch_redis_call(lua, &exec_ctx, args, true)
        })?;
        redis_tbl.raw_set("call", call_fn)?;
        redis_tbl.raw_set("pcall", pcall_fn)?;

        let result = func.call::<Value>(());
        let _ = redis_tbl.raw_set("call", Value::Nil);
        let _ = redis_tbl.raw_set("pcall", Value::Nil);
        let value = result?;

        let saved_len = out.len();
        if let Err(err) = write_lua_as_resp(&value, out, resp3, 0) {
            out.truncate(saved_len);
            return Err(err);
        }
        Ok(())
    })
}

fn dispatch_redis_call(
    lua: &Lua,
    ctx_cell: &RefCell<ScriptExecCtx<'_>>,
    args: MultiValue,
    is_pcall: bool,
) -> mlua::Result<Value> {
    if args.is_empty() {
        return Err(mlua::Error::RuntimeError(
            "Please specify at least one argument for redis.call()".to_string(),
        ));
    }

    let mut ctx = ctx_cell.borrow_mut();
    ctx.scratch.arg_buf.clear();
    ctx.scratch.arg_ranges.clear();

    for val in args {
        let start = ctx.scratch.arg_buf.len();
        match val {
            Value::String(s) => ctx.scratch.arg_buf.extend_from_slice(&s.as_bytes()),
            Value::Integer(i) => ctx
                .scratch
                .arg_buf
                .extend_from_slice(itoa::Buffer::new().format(i).as_bytes()),
            Value::Number(n) => {
                if !n.is_finite() {
                    return Err(mlua::Error::RuntimeError(
                        "Lua redis lib command arguments must be strings or integers".to_string(),
                    ));
                }
                if n.fract() == 0.0 && n >= (i64::MIN as f64) && n <= (i64::MAX as f64) {
                    ctx.scratch
                        .arg_buf
                        .extend_from_slice(itoa::Buffer::new().format(n as i64).as_bytes());
                } else {
                    let _ = write!(&mut ctx.scratch.arg_buf, "{n}");
                }
            }
            _ => {
                return Err(mlua::Error::RuntimeError(
                    "Lua redis lib command arguments must be strings or integers".to_string(),
                ));
            }
        }
        let end = ctx.scratch.arg_buf.len();
        ctx.scratch.arg_ranges.push((start, end));
    }

    let (first_s, first_e) = ctx.scratch.arg_ranges[0];
    let cmd_raw = &ctx.scratch.arg_buf[first_s..first_e];
    let mut upper_stack = [0u8; 32];
    let mut upper_heap = Vec::new();
    let cmd_upper: &[u8] = if cmd_raw.len() <= upper_stack.len() {
        for (d, s) in upper_stack.iter_mut().zip(cmd_raw) {
            *d = s.to_ascii_uppercase();
        }
        &upper_stack[..cmd_raw.len()]
    } else {
        upper_heap.extend(cmd_raw.iter().map(u8::to_ascii_uppercase));
        &upper_heap
    };

    if is_forbidden_in_script(cmd_upper) {
        drop(ctx);
        let msg = "ERR This Redis command is not allowed from script";
        return if is_pcall {
            make_status_or_error_table(lua, "err", msg.as_bytes())
        } else {
            Err(mlua::Error::RuntimeError(msg.to_string()))
        };
    }

    let cmd_args = Args::new(&ctx.scratch.arg_buf, &ctx.scratch.arg_ranges);
    if ctx.read_only && is_write_command(cmd_upper, &cmd_args) {
        drop(ctx);
        let msg = "ERR Write commands are not allowed from read-only scripts.";
        return if is_pcall {
            make_status_or_error_table(lua, "err", msg.as_bytes())
        } else {
            Err(mlua::Error::RuntimeError(msg.to_string()))
        };
    }

    let shared = ctx.shared;
    let clock = ctx.clock;
    let saved_resp3 = ctx.session.resp3;
    ctx.session.resp3 = false;
    ctx.scratch.sub_out.clear();
    let ctx_ref = &mut *ctx;
    {
        let cmd_args = Args::new(&ctx_ref.scratch.arg_buf, &ctx_ref.scratch.arg_ranges);
        commands::execute(
            shared,
            ctx_ref.session,
            &cmd_args,
            clock,
            &mut ctx_ref.scratch.sub_out,
        );
    }
    ctx_ref.session.resp3 = saved_resp3;

    if ctx_ref.scratch.sub_out.is_empty() {
        return Ok(Value::Boolean(false));
    }
    let mut pos = 0;
    resp_to_lua(lua, &ctx_ref.scratch.sub_out, &mut pos, is_pcall, false)
}

fn is_forbidden_in_script(cmd: &[u8]) -> bool {
    matches!(
        cmd,
        b"EVAL"
            | b"EVALSHA"
            | b"EVAL_RO"
            | b"EVALSHA_RO"
            | b"SCRIPT"
            | b"MULTI"
            | b"EXEC"
            | b"DISCARD"
            | b"WATCH"
            | b"UNWATCH"
            | b"SUBSCRIBE"
            | b"UNSUBSCRIBE"
            | b"PSUBSCRIBE"
            | b"PUNSUBSCRIBE"
            | b"QUIT"
            | b"SHUTDOWN"
            | b"AUTH"
            | b"HELLO"
            | b"RESET"
            | b"SAVE"
            | b"BGSAVE"
            | b"BGREWRITEAOF"
    )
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
        | b"XACK" | b"XCLAIM" | b"XREADGROUP" | b"PREFIX.DEL" | b"PREFIX.BUMP"
        | b"PREFIX.CONFIG" | b"SW.SET" | b"PUBLISH" => true,
        b"CONFIG" => args
            .len()
            .ge(&2)
            .then(|| args.get(1).to_ascii_uppercase())
            .is_some_and(|sub| sub != b"GET"),
        b"CLIENT" => args
            .len()
            .ge(&2)
            .then(|| args.get(1).to_ascii_uppercase())
            .is_some_and(|sub| {
                matches!(
                    sub.as_slice(),
                    b"SETNAME" | b"SETINFO" | b"NO-EVICT" | b"NO-TOUCH"
                )
            }),
        _ => false,
    }
}

fn make_status_or_error_table(lua: &Lua, field: &str, msg: &[u8]) -> mlua::Result<Value> {
    let tbl = lua.create_table_with_capacity(0, 1)?;
    tbl.raw_set(field, lua.create_string(msg)?)?;
    Ok(Value::Table(tbl))
}

#[inline]
fn read_line<'a>(buf: &'a [u8], pos: &mut usize) -> mlua::Result<&'a [u8]> {
    let rest = &buf[*pos..];
    let mut off = 0;
    while let Some(idx) = memchr::memchr(b'\r', &rest[off..]) {
        let cr = off + idx;
        if cr + 1 < rest.len() && rest[cr + 1] == b'\n' {
            let line = &rest[..cr];
            *pos += cr + 2;
            return Ok(line);
        }
        off = cr + 1;
    }
    Err(mlua::Error::RuntimeError(
        "malformed RESP reply in script".to_string(),
    ))
}

fn resp_to_lua(
    lua: &Lua,
    buf: &[u8],
    pos: &mut usize,
    is_pcall: bool,
    inside_array: bool,
) -> mlua::Result<Value> {
    if *pos >= buf.len() {
        return Ok(Value::Boolean(false));
    }
    let tag = buf[*pos];
    *pos += 1;
    match tag {
        b'+' => {
            let line = read_line(buf, pos)?;
            make_status_or_error_table(lua, "ok", line)
        }
        b'-' => {
            let line = read_line(buf, pos)?;
            if is_pcall || inside_array {
                make_status_or_error_table(lua, "err", line)
            } else {
                Err(mlua::Error::RuntimeError(
                    String::from_utf8_lossy(line).into_owned(),
                ))
            }
        }
        b':' => {
            let line = read_line(buf, pos)?;
            let n = parse_i64(line)
                .ok_or_else(|| mlua::Error::RuntimeError("invalid integer reply".to_string()))?;
            Ok(Value::Integer(n as mlua::Integer))
        }
        b'_' => {
            let _ = read_line(buf, pos)?;
            Ok(Value::Boolean(false))
        }
        b'$' => {
            let line = read_line(buf, pos)?;
            let len = parse_i64(line)
                .ok_or_else(|| mlua::Error::RuntimeError("invalid bulk length".to_string()))?;
            if len < 0 {
                return Ok(Value::Boolean(false));
            }
            let len = len as usize;
            if *pos + len + 2 > buf.len() {
                return Err(mlua::Error::RuntimeError(
                    "truncated bulk reply".to_string(),
                ));
            }
            let data = &buf[*pos..*pos + len];
            *pos += len + 2;
            Ok(Value::String(lua.create_string(data)?))
        }
        b'*' => {
            let line = read_line(buf, pos)?;
            let len = parse_i64(line)
                .ok_or_else(|| mlua::Error::RuntimeError("invalid array length".to_string()))?;
            if len < 0 {
                return Ok(Value::Boolean(false));
            }
            let len = len as usize;
            let tbl = lua.create_table_with_capacity(len, 0)?;
            for i in 1..=len {
                let elem = resp_to_lua(lua, buf, pos, is_pcall, true)?;
                tbl.raw_set(i, elem)?;
            }
            Ok(Value::Table(tbl))
        }
        _ => Err(mlua::Error::RuntimeError(format!(
            "unsupported RESP tag byte: {tag}"
        ))),
    }
}

fn push_sanitized_line(out: &mut Vec<u8>, prefix: u8, bytes: &[u8]) {
    out.push(prefix);
    if memchr::memchr2(b'\r', b'\n', bytes).is_none() {
        out.extend_from_slice(bytes);
    } else {
        out.extend(
            bytes
                .iter()
                .map(|&b| if b == b'\r' || b == b'\n' { b' ' } else { b }),
        );
    }
    out.extend_from_slice(b"\r\n");
}

fn write_lua_as_resp(
    val: &Value,
    out: &mut Vec<u8>,
    resp3: bool,
    depth: usize,
) -> mlua::Result<()> {
    if depth >= MAX_NESTING_DEPTH {
        return Err(mlua::Error::RuntimeError(
            "Lua return table exceeds maximum nesting depth".to_string(),
        ));
    }
    match val {
        Value::Nil | Value::Boolean(false) => reply::null(out, resp3),
        Value::Boolean(true) => reply::int(out, 1),
        Value::Integer(i) => reply::int(out, *i),
        Value::Number(n) => reply::int(out, *n as i64),
        Value::String(s) => reply::bulk(out, &s.as_bytes()),
        Value::Table(t) => {
            if let Value::String(err) = t.raw_get::<Value>("err")? {
                push_sanitized_line(out, b'-', &err.as_bytes());
                return Ok(());
            }
            if let Value::String(ok) = t.raw_get::<Value>("ok")? {
                push_sanitized_line(out, b'+', &ok.as_bytes());
                return Ok(());
            }
            let mut len: i64 = 0;
            loop {
                let elem: Value = t.raw_get(len + 1)?;
                if matches!(elem, Value::Nil) {
                    break;
                }
                len += 1;
            }
            reply::array(out, len as usize);
            for idx in 1..=len {
                let elem: Value = t.raw_get(idx)?;
                write_lua_as_resp(&elem, out, resp3, depth + 1)?;
            }
        }
        _ => reply::null(out, resp3),
    }
    Ok(())
}

fn root_error_message(err: &mlua::Error) -> String {
    match err {
        mlua::Error::CallbackError { cause, .. } => root_error_message(cause),
        mlua::Error::RuntimeError(msg) => msg.clone(),
        other => other.to_string(),
    }
}

fn has_redis_error_prefix(msg: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "ERR ",
        "WRONGTYPE ",
        "NOSCRIPT ",
        "OOM ",
        "NOAUTH ",
        "WRONGPASS ",
        "EXECABORT ",
        "BUSY ",
    ];
    PREFIXES.iter().any(|p| msg.starts_with(p))
}

fn format_script_error(err: &mlua::Error, sha_hex: &str) -> String {
    let raw = root_error_message(err);
    let clean: String = raw
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect();
    if has_redis_error_prefix(&clean) {
        format!("{clean} script: {sha_hex}")
    } else {
        format!("ERR Error running script (call to f_{sha_hex}): {clean}")
    }
}

fn build_redis_lib(lua: &Lua) -> mlua::Result<Table> {
    let redis = lua.create_table()?;
    redis.set(
        "sha1hex",
        lua.create_function(|_, val: Value| -> mlua::Result<String> {
            let bytes = match val {
                Value::String(s) => s.as_bytes().to_vec(),
                Value::Integer(i) => itoa::Buffer::new().format(i).as_bytes().to_vec(),
                Value::Number(n) => {
                    if n.is_finite()
                        && n.fract() == 0.0
                        && n >= (i64::MIN as f64)
                        && n <= (i64::MAX as f64)
                    {
                        itoa::Buffer::new().format(n as i64).as_bytes().to_vec()
                    } else {
                        n.to_string().into_bytes()
                    }
                }
                _ => {
                    return Err(mlua::Error::RuntimeError(
                        "wrong number or type of arguments for sha1hex".to_string(),
                    ));
                }
            };
            Ok(sha1_hex(&bytes))
        })?,
    )?;
    redis.set(
        "status_reply",
        lua.create_function(|lua, msg: mlua::LuaString| -> mlua::Result<Table> {
            let t = lua.create_table_with_capacity(0, 1)?;
            t.raw_set("ok", msg)?;
            Ok(t)
        })?,
    )?;
    redis.set(
        "error_reply",
        lua.create_function(|lua, msg: mlua::LuaString| -> mlua::Result<Table> {
            let t = lua.create_table_with_capacity(0, 1)?;
            t.raw_set("err", msg)?;
            Ok(t)
        })?,
    )?;
    redis.set("log", lua.create_function(|_, _: MultiValue| Ok(()))?)?;
    redis.set("LOG_DEBUG", 0)?;
    redis.set("LOG_VERBOSE", 1)?;
    redis.set("LOG_NOTICE", 2)?;
    redis.set("LOG_WARNING", 3)?;
    Ok(redis)
}

fn cjson_null_value() -> Value {
    Value::LightUserData(mlua::LightUserData(std::ptr::null_mut()))
}

fn build_cjson_lib(lua: &Lua) -> mlua::Result<Table> {
    let cjson = lua.create_table()?;
    cjson.set("null", cjson_null_value())?;

    cjson.set(
        "encode",
        lua.create_function(|_, val: Value| -> mlua::Result<String> {
            let json = lua_to_json(&val, 0)?;
            serde_json::to_string(&json)
                .map_err(|e| mlua::Error::RuntimeError(format!("cjson.encode failed: {e}")))
        })?,
    )?;

    cjson.set(
        "decode",
        lua.create_function(|lua, s: mlua::LuaString| -> mlua::Result<Value> {
            let text = s
                .to_str()
                .map_err(|e| mlua::Error::RuntimeError(format!("invalid UTF-8 JSON: {e}")))?;
            let json: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| mlua::Error::RuntimeError(format!("Expected JSON value: {e}")))?;
            json_to_lua(lua, &json)
        })?,
    )?;

    Ok(cjson)
}

fn lua_to_json(val: &Value, depth: usize) -> mlua::Result<serde_json::Value> {
    if depth >= MAX_NESTING_DEPTH {
        return Err(mlua::Error::RuntimeError(
            "Cannot serialise, excessive nesting".to_string(),
        ));
    }
    match val {
        Value::Nil => Ok(serde_json::Value::Null),
        Value::LightUserData(p) if p.0.is_null() => Ok(serde_json::Value::Null),
        Value::Boolean(b) => Ok(serde_json::Value::Bool(*b)),
        Value::Integer(i) => Ok(serde_json::Value::Number((*i).into())),
        Value::Number(n) => serde_json::Number::from_f64(*n)
            .map(serde_json::Value::Number)
            .ok_or_else(|| {
                mlua::Error::RuntimeError(
                    "Cannot serialise number: value must not be NaN or Infinity".to_string(),
                )
            }),
        Value::String(s) => {
            let text = String::from_utf8_lossy(&s.as_bytes()).into_owned();
            Ok(serde_json::Value::String(text))
        }
        Value::Table(t) => table_to_json(t, depth),
        _ => Err(mlua::Error::RuntimeError(format!(
            "Cannot serialise {}",
            val.type_name()
        ))),
    }
}

fn table_to_json(t: &Table, depth: usize) -> mlua::Result<serde_json::Value> {
    let mut max_idx: usize = 0;
    let mut int_count: usize = 0;
    let mut has_non_array_key = false;

    for pair in t.pairs::<Value, Value>() {
        let (k, _) = pair?;
        match k {
            Value::Integer(i) if i >= 1 => {
                let idx = i as usize;
                int_count += 1;
                max_idx = max_idx.max(idx);
            }
            Value::Number(n) if n >= 1.0 && n.fract() == 0.0 && n <= (usize::MAX as f64) => {
                let idx = n as usize;
                int_count += 1;
                max_idx = max_idx.max(idx);
            }
            _ => {
                has_non_array_key = true;
                break;
            }
        }
    }

    if !has_non_array_key && int_count > 0 && int_count == max_idx {
        let mut arr = Vec::with_capacity(max_idx);
        for i in 1..=max_idx {
            let v: Value = t.raw_get(i)?;
            arr.push(lua_to_json(&v, depth + 1)?);
        }
        return Ok(serde_json::Value::Array(arr));
    }

    let mut map = serde_json::Map::new();
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair?;
        let key = match k {
            Value::String(s) => String::from_utf8_lossy(&s.as_bytes()).into_owned(),
            Value::Integer(i) => i.to_string(),
            Value::Number(n) => {
                if n.fract() == 0.0 && n >= (i64::MIN as f64) && n <= (i64::MAX as f64) {
                    (n as i64).to_string()
                } else {
                    n.to_string()
                }
            }
            _ => {
                return Err(mlua::Error::RuntimeError(format!(
                    "Cannot serialise table key of type {}",
                    k.type_name()
                )));
            }
        };
        map.insert(key, lua_to_json(&v, depth + 1)?);
    }
    Ok(serde_json::Value::Object(map))
}

fn json_to_lua(lua: &Lua, json: &serde_json::Value) -> mlua::Result<Value> {
    match json {
        serde_json::Value::Null => Ok(cjson_null_value()),
        serde_json::Value::Bool(b) => Ok(Value::Boolean(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Value::Integer(i as mlua::Integer))
            } else {
                Ok(Value::Number(n.as_f64().unwrap_or(0.0)))
            }
        }
        serde_json::Value::String(s) => Ok(Value::String(lua.create_string(s.as_bytes())?)),
        serde_json::Value::Array(arr) => {
            let tbl = lua.create_table_with_capacity(arr.len(), 0)?;
            for (i, v) in arr.iter().enumerate() {
                tbl.raw_set(i + 1, json_to_lua(lua, v)?)?;
            }
            Ok(Value::Table(tbl))
        }
        serde_json::Value::Object(map) => {
            let tbl = lua.create_table_with_capacity(0, map.len())?;
            for (k, v) in map {
                tbl.raw_set(lua.create_string(k.as_bytes())?, json_to_lua(lua, v)?)?;
            }
            Ok(Value::Table(tbl))
        }
    }
}

fn lua_to_u32(val: Value) -> mlua::Result<u32> {
    match val {
        Value::Integer(i) => Ok(i as u32),
        Value::Number(n) => Ok(n as i64 as u32),
        _ => Err(mlua::Error::RuntimeError(
            "bad argument to bit function (number expected)".to_string(),
        )),
    }
}

fn build_bit_lib(lua: &Lua) -> mlua::Result<Table> {
    let bit = lua.create_table()?;
    bit.set(
        "tobit",
        lua.create_function(|_, v: Value| Ok(lua_to_u32(v)? as i32 as mlua::Integer))?,
    )?;
    bit.set(
        "bnot",
        lua.create_function(|_, v: Value| Ok((!lua_to_u32(v)?) as i32 as mlua::Integer))?,
    )?;
    bit.set(
        "band",
        lua.create_function(|_, args: MultiValue| {
            let mut acc = u32::MAX;
            for v in args {
                acc &= lua_to_u32(v)?;
            }
            Ok(acc as i32 as mlua::Integer)
        })?,
    )?;
    bit.set(
        "bor",
        lua.create_function(|_, args: MultiValue| {
            let mut acc = 0u32;
            for v in args {
                acc |= lua_to_u32(v)?;
            }
            Ok(acc as i32 as mlua::Integer)
        })?,
    )?;
    bit.set(
        "bxor",
        lua.create_function(|_, args: MultiValue| {
            let mut acc = 0u32;
            for v in args {
                acc ^= lua_to_u32(v)?;
            }
            Ok(acc as i32 as mlua::Integer)
        })?,
    )?;
    bit.set(
        "lshift",
        lua.create_function(|_, (v, n): (Value, Value)| {
            let shift = lua_to_u32(n)? & 31;
            Ok((lua_to_u32(v)?.wrapping_shl(shift)) as i32 as mlua::Integer)
        })?,
    )?;
    bit.set(
        "rshift",
        lua.create_function(|_, (v, n): (Value, Value)| {
            let shift = lua_to_u32(n)? & 31;
            Ok((lua_to_u32(v)?.wrapping_shr(shift)) as i32 as mlua::Integer)
        })?,
    )?;
    bit.set(
        "arshift",
        lua.create_function(|_, (v, n): (Value, Value)| {
            let shift = lua_to_u32(n)? & 31;
            Ok(((lua_to_u32(v)? as i32).wrapping_shr(shift)) as mlua::Integer)
        })?,
    )?;
    bit.set(
        "tohex",
        lua.create_function(|_, (v, n): (Value, Option<i32>)| {
            let x = lua_to_u32(v)?;
            let digits = n.unwrap_or(8);
            let upper = digits < 0;
            let width = digits.unsigned_abs().clamp(1, 8) as usize;
            let mask = if width == 8 {
                u32::MAX
            } else {
                (1u32 << (width * 4)) - 1
            };
            let masked = x & mask;
            Ok(if upper {
                format!("{masked:0width$X}")
            } else {
                format!("{masked:0width$x}")
            })
        })?,
    )?;
    Ok(bit)
}
