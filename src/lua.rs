//! Sandboxed Lua 5.1 scripting engine (`EVAL`, `EVALSHA`, `EVAL_RO`, `EVALSHA_RO`, `SCRIPT`).

use crate::commands::{self, Ctx, Session, Shared};
use crate::protocol::{Args, reply};
use crate::store::Clock;
use crate::util::parse_i64;
use ahash::RandomState;
use hashbrown::HashMap;
use mlua::{
    Function, HookTriggers, Lua, LuaOptions, MultiValue, RegistryKey, StdLib, Table, Value,
    VmState, chunk::ChunkMode,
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
pub const MAX_SCRIPT_BYTES: usize = 1024 * 1024;
pub const MAX_CACHED_SCRIPTS: usize = 4096;
pub const MAX_SCRIPT_CACHE_BYTES: usize = 32 * 1024 * 1024;
const MAX_LUA_STRING_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_LUA_PATTERN_BYTES: usize = 1024;

pub(crate) fn effective_aux_cap(max_memory_bytes: u64) -> usize {
    if max_memory_bytes == 0 {
        MAX_LUA_STRING_BYTES
    } else {
        MAX_LUA_STRING_BYTES.min((max_memory_bytes as usize / 2).max(64 * 1024))
    }
}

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

#[derive(Default)]
struct ScriptCacheInner {
    scripts: HashMap<[u8; 20], Vec<u8>, RandomState>,
    total_bytes: usize,
}

/// Thread-safe cache of Lua script sources keyed by SHA-1 digest.
#[derive(Default)]
pub struct ScriptCache {
    inner: RwLock<ScriptCacheInner>,
    epoch: AtomicU64,
}

impl ScriptCache {
    pub fn insert(&self, sha1: [u8; 20], script: Vec<u8>) -> Result<(), &'static str> {
        let mut inner = self.inner.write();
        if inner.scripts.contains_key(&sha1) {
            return Ok(());
        }
        if inner.scripts.len() >= MAX_CACHED_SCRIPTS
            || inner.total_bytes.saturating_add(script.len()) > MAX_SCRIPT_CACHE_BYTES
        {
            return Err("ERR Lua script cache is full; run SCRIPT FLUSH");
        }
        inner.total_bytes += script.len();
        inner.scripts.insert(sha1, script);
        Ok(())
    }

    pub fn get(&self, sha1: &[u8; 20]) -> Option<Vec<u8>> {
        self.inner.read().scripts.get(sha1).cloned()
    }

    pub fn exists(&self, sha1: &[u8; 20]) -> bool {
        self.inner.read().scripts.contains_key(sha1)
    }

    pub fn flush(&self) {
        let mut inner = self.inner.write();
        inner.scripts.clear();
        inner.total_bytes = 0;
        drop(inner);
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
    max_memory_bytes: u64,
}

impl Drop for LuaEngine {
    fn drop(&mut self) {
        self.alive.store(false, Relaxed);
    }
}

pub(crate) struct TimeoutState {
    pub(crate) start: Instant,
    pub(crate) deadline_ns: AtomicU64,
    pub(crate) limit_ms: AtomicU64,
    pub(crate) timed_out: AtomicBool,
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

struct SandboxTables {
    globals: Table,
    /// Shared read-only stdlib proxies `(name, proxy, mt)`, installed in `globals` once and
    /// re-created only when a script managed to write into one with raw access.
    lib_proxies: Vec<(&'static str, Table, Table)>,
    redis_inner: Table,
    redis_proxy: Table,
    env_mt: Table,
    dummy_env: Table,
    readonly_err: Function,
    redis_mt: Table,
}

struct LuaInner {
    lua: Lua,
    epoch: u64,
    compiled: HashMap<[u8; 20], RegistryKey, RandomState>,
    timeout: Arc<TimeoutState>,
    aux_cap: usize,
    hook_installed: bool,
    /// Hard allocator limit applied while Lua code runs (`0` = unlimited).
    mem_limit: usize,
    sandbox: SandboxTables,
    scratch: LuaScratch,
}

/// Lifts the hard Lua memory limit for bounded Rust-side setup and restores it on drop.
///
/// With a limit set, mlua wraps every Rust-side string/table/callback creation in a protected
/// call (extra C closure + `lua_pcall`). Setup work is bounded by the request (KEYS/ARGV are
/// already in memory), so it runs unlimited; the script body runs under the hard limit.
struct MemLimitLift<'a> {
    lua: &'a Lua,
    limit: usize,
}

impl<'a> MemLimitLift<'a> {
    fn new(lua: &'a Lua, limit: usize) -> Self {
        if limit > 0 {
            let _ = lua.set_memory_limit(0);
        }
        Self { lua, limit }
    }

    fn enforce(&self, on: bool) {
        if self.limit > 0 {
            let _ = self.lua.set_memory_limit(if on { self.limit } else { 0 });
        }
    }
}

impl Drop for MemLimitLift<'_> {
    fn drop(&mut self) {
        self.enforce(true);
    }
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

fn validate_script_source(script: &[u8]) -> Result<(), String> {
    if script.len() > MAX_SCRIPT_BYTES {
        return Err(format!(
            "ERR Lua script exceeds maximum size ({MAX_SCRIPT_BYTES} bytes)"
        ));
    }
    if script.starts_with(b"\x1b") {
        return Err("ERR Lua bytecode is not allowed".to_string());
    }
    Ok(())
}

impl LuaEngine {
    pub fn new(time_limit_ms: u64) -> Self {
        Self::with_max_memory(time_limit_ms, 64 * 1024 * 1024)
    }

    pub fn with_max_memory(time_limit_ms: u64, max_memory_bytes: u64) -> Self {
        Self {
            engine_id: NEXT_ENGINE_ID.fetch_add(1, Relaxed),
            alive: Arc::new(AtomicBool::new(true)),
            key_locks: KeyLockStripes::new(),
            cache: ScriptCache::default(),
            time_limit_ms: AtomicU64::new(time_limit_ms),
            max_memory_bytes,
        }
    }

    pub fn max_memory_bytes(&self) -> u64 {
        self.max_memory_bytes
    }

    fn with_thread_vm<R>(
        &self,
        f: impl FnOnce(&mut LuaInner) -> Result<R, String>,
    ) -> Result<R, String> {
        let cache_epoch = self.cache.epoch();
        let max_mem = usize::try_from(self.max_memory_bytes).unwrap_or(usize::MAX);
        THREAD_VMS.with(|cell| {
            let mut vms = cell.borrow_mut();
            let pos = if let Some(idx) = vms.iter().position(|s| s.engine_id == self.engine_id) {
                idx
            } else {
                vms.retain(|s| s.alive.load(Relaxed));
                let inner = LuaInner::new(cache_epoch, max_mem)
                    .map_err(|e| format!("ERR Lua init failed: {e}"))?;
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
        validate_script_source(script)?;
        let sha1 = sha1_bytes(script);
        let sha_hex = format_sha1(&sha1);
        self.with_thread_vm(|inner| {
            let chunk_name = format!("@user_script_{sha_hex}");
            let func = inner
                .lua
                .load(script)
                .set_name(chunk_name)
                .set_mode(ChunkMode::Text)
                .into_function()
                .map_err(|e| format!("ERR Error compiling script (new function): {e}"))?;
            self.cache
                .insert(sha1, script.to_vec())
                .map_err(str::to_string)?;
            let key = inner
                .lua
                .create_registry_value(func)
                .map_err(|e| format!("ERR Error caching script: {e}"))?;
            inner.compiled.insert(sha1, key);
            Ok(())
        })?;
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
        if let Some(script) = source
            && let Err(msg) = validate_script_source(script)
        {
            reply::error(c.out, &msg);
            return;
        }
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
                if let Err(msg) = validate_script_source(script) {
                    reply::error(c.out, &msg);
                    return Ok(());
                }
                let hex = format_sha1(&sha1);
                let chunk_name = format!("@user_script_{hex}");
                sha_hex = Some(hex);
                let f = match inner
                    .lua
                    .load(script)
                    .set_name(chunk_name)
                    .set_mode(ChunkMode::Text)
                    .into_function()
                {
                    Ok(f) => f,
                    Err(e) => {
                        reply::error(
                            c.out,
                            &format!("ERR Error compiling script (new function): {e}"),
                        );
                        return Ok(());
                    }
                };
                if source.is_some()
                    && !self.cache.exists(&sha1)
                    && let Err(msg) = self.cache.insert(sha1, script.to_vec())
                {
                    reply::error(c.out, msg);
                    return Ok(());
                }
                if let Ok(key) = inner.lua.create_registry_value(f.clone()) {
                    inner.compiled.insert(sha1, key);
                }
                f
            };

            let _script_rw = if eval_args.read_only {
                None
            } else {
                Some(c.shared.script_exec_lock.write())
            };
            let _script_ro = if eval_args.read_only {
                Some(c.shared.script_exec_lock.read())
            } else {
                None
            };
            let _key_guard = self.key_locks.lock(&eval_args);
            let result = run_sandboxed(inner, func, c, eval_args, limit_ms);
            drop(_key_guard);
            drop(_script_ro);
            drop(_script_rw);

            if let Err(err) = result {
                let _ = inner.lua.gc_collect();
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
    fn new(epoch: u64, max_memory: usize) -> mlua::Result<Self> {
        let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH;
        let lua = Lua::new_with(libs, LuaOptions::default())?;
        let timeout = Arc::new(TimeoutState {
            start: Instant::now(),
            deadline_ns: AtomicU64::new(u64::MAX),
            limit_ms: AtomicU64::new(0),
            timed_out: AtomicBool::new(false),
        });
        let aux_cap = effective_aux_cap(max_memory as u64);
        let sandbox = configure_sandbox(&lua, &timeout, aux_cap)?;
        let mut mem_limit = 0;
        if max_memory > 0 {
            let used = lua.used_memory();
            mem_limit = max_memory.max(used.saturating_add(64 * 1024));
            let _ = lua.set_memory_limit(mem_limit)?;
        }
        Ok(Self {
            lua,
            epoch,
            compiled: HashMap::with_hasher(RandomState::new()),
            timeout,
            aux_cap,
            hook_installed: false,
            mem_limit,
            sandbox,
            scratch: LuaScratch::new(),
        })
    }
}

pub(crate) fn check_lua_deadline(timeout: &TimeoutState) -> mlua::Result<()> {
    let limit = timeout.limit_ms.load(Relaxed);
    if limit > 0 {
        let elapsed_ns = timeout.start.elapsed().as_nanos() as u64;
        if elapsed_ns >= timeout.deadline_ns.load(Relaxed) {
            timeout.timed_out.store(true, Relaxed);
            return Err(mlua::Error::RuntimeError(format!(
                "Script exceeded lua-time-limit ({limit} ms)"
            )));
        }
    }
    Ok(())
}

fn lua_less_than(lt_fn: &Function, a: Value, b: Value) -> mlua::Result<bool> {
    match (&a, &b) {
        (Value::Integer(x), Value::Integer(y)) => Ok(x < y),
        (Value::Number(x), Value::Number(y)) => Ok(x < y),
        (Value::Integer(x), Value::Number(y)) => Ok((*x as f64) < *y),
        (Value::Number(x), Value::Integer(y)) => Ok(*x < (*y as f64)),
        (Value::String(x), Value::String(y)) => Ok(x.as_bytes() < y.as_bytes()),
        _ => lt_fn.call::<bool>((a, b)),
    }
}

fn wrap_table_lib(
    lua: &Lua,
    table_tbl: &Table,
    timeout: &Arc<TimeoutState>,
    aux_cap: usize,
) -> mlua::Result<()> {
    let orig_concat: Function = table_tbl.raw_get("concat")?;
    let state_concat = Arc::clone(timeout);
    let bounded_concat =
        lua.create_function(move |_, args: MultiValue| -> mlua::Result<Value> {
            check_lua_deadline(&state_concat)?;
            let mut iter = args.iter();
            if let Some(Value::Table(tbl)) = iter.next() {
                let sep_len = match iter.next() {
                    Some(Value::String(s)) => s.as_bytes().len(),
                    Some(Value::Integer(i)) => itoa::Buffer::new().format(*i).len(),
                    Some(Value::Number(n)) => format!("{n}").len(),
                    _ => 0,
                };
                let start_idx: mlua::Integer = match iter.next() {
                    Some(Value::Integer(i)) => *i,
                    Some(Value::Number(n)) if n.is_finite() => *n as mlua::Integer,
                    _ => 1,
                };
                let end_idx: mlua::Integer = match iter.next() {
                    Some(Value::Integer(j)) => *j,
                    Some(Value::Number(n)) if n.is_finite() => *n as mlua::Integer,
                    _ => tbl.raw_len() as mlua::Integer,
                };
                if end_idx >= start_idx {
                    let mut total_bytes: usize = 0;
                    for idx in start_idx..=end_idx {
                        if (idx - start_idx) & 1023 == 0 {
                            check_lua_deadline(&state_concat)?;
                        }
                        let elem_len = match tbl.raw_get::<Value>(idx)? {
                            Value::String(s) => s.as_bytes().len(),
                            Value::Integer(i) => itoa::Buffer::new().format(i).len(),
                            Value::Number(n) => format!("{n}").len(),
                            _ => break,
                        };
                        let add =
                            elem_len.saturating_add(if idx > start_idx { sep_len } else { 0 });
                        total_bytes = total_bytes.saturating_add(add);
                        if total_bytes > aux_cap {
                            return Err(mlua::Error::RuntimeError(
                                "table.concat output exceeds maximum allowed size".to_string(),
                            ));
                        }
                    }
                }
            }
            let res: Value = orig_concat.call(args)?;
            check_lua_deadline(&state_concat)?;
            Ok(res)
        })?;
    table_tbl.raw_set("concat", bounded_concat)?;

    let orig_sort: Function = table_tbl.raw_get("sort")?;
    let lt_fn: Function = lua
        .load("return function(a, b) return a < b end")
        .set_mode(ChunkMode::Text)
        .eval()?;
    let state = Arc::clone(timeout);
    let bounded_sort =
        lua.create_function(move |lua_cb, args: MultiValue| -> mlua::Result<Value> {
            check_lua_deadline(&state)?;
            let mut iter = args.into_iter();
            let Some(tbl) = iter.next() else {
                return orig_sort.call(MultiValue::new());
            };
            let comp_opt = iter.next();
            let state_cmp = Arc::clone(&state);
            let wrapped_comp = match comp_opt {
                Some(Value::Nil) | None => {
                    let lt = lt_fn.clone();
                    lua_cb.create_function(
                        move |_, (a, b): (Value, Value)| -> mlua::Result<bool> {
                            check_lua_deadline(&state_cmp)?;
                            lua_less_than(&lt, a, b)
                        },
                    )?
                }
                Some(Value::Function(custom)) => lua_cb.create_function(
                    move |_, (a, b): (Value, Value)| -> mlua::Result<bool> {
                        check_lua_deadline(&state_cmp)?;
                        custom.call::<bool>((a, b))
                    },
                )?,
                Some(other) => {
                    return orig_sort.call((tbl, other));
                }
            };
            let res: Value = orig_sort.call((tbl, wrapped_comp))?;
            check_lua_deadline(&state)?;
            Ok(res)
        })?;
    table_tbl.raw_set("sort", bounded_sort)?;
    Ok(())
}

fn make_readonly_mt(lua: &Lua, target: &Table, readonly_err: &Function) -> mlua::Result<Table> {
    let mt = lua.create_table_with_capacity(0, 3)?;
    mt.raw_set("__index", target.clone())?;
    mt.raw_set("__newindex", readonly_err.clone())?;
    mt.raw_set("__metatable", Value::Boolean(false))?;
    Ok(mt)
}

fn make_proxy(lua: &Lua, mt: &Table) -> mlua::Result<Table> {
    let proxy = lua.create_table()?;
    proxy.set_metatable(Some(mt.clone()))?;
    Ok(proxy)
}

fn wrap_string_lib(
    lua: &Lua,
    string_tbl: &Table,
    timeout: &Arc<TimeoutState>,
    aux_cap: usize,
) -> mlua::Result<()> {
    string_tbl.raw_set("dump", Value::Nil)?;

    let orig_rep: Function = string_tbl.raw_get("rep")?;
    let state_rep = Arc::clone(timeout);
    let bounded_rep = lua.create_function(move |_, args: MultiValue| -> mlua::Result<Value> {
        check_lua_deadline(&state_rep)?;
        let mut iter = args.iter();
        if let (Some(Value::String(s)), Some(count_val)) = (iter.next(), iter.next()) {
            let count = match count_val {
                Value::Integer(i) => Some(*i),
                Value::Number(n) if n.is_finite() => Some(*n as mlua::Integer),
                _ => None,
            };
            if let Some(n) = count
                && n > 0
            {
                let s_len = s.as_bytes().len();
                let sep_len = match iter.next() {
                    Some(Value::String(sep)) => sep.as_bytes().len(),
                    _ => 0,
                };
                let n_usize = usize::try_from(n).unwrap_or(usize::MAX);
                let total = s_len
                    .checked_mul(n_usize)
                    .and_then(|b| b.checked_add(sep_len.saturating_mul(n_usize.saturating_sub(1))));
                if total.is_none_or(|t| t > aux_cap) {
                    return Err(mlua::Error::RuntimeError(
                        "string.rep output exceeds maximum allowed size".to_string(),
                    ));
                }
            }
        }
        let res = orig_rep.call(args)?;
        check_lua_deadline(&state_rep)?;
        Ok(res)
    })?;
    string_tbl.raw_set("rep", bounded_rep)?;

    crate::lua_pattern::install_pattern_funcs(lua, string_tbl, timeout, aux_cap)?;

    Ok(())
}

fn configure_sandbox(
    lua: &Lua,
    timeout: &Arc<TimeoutState>,
    aux_cap: usize,
) -> mlua::Result<SandboxTables> {
    let globals = lua.globals();
    for forbidden in [
        "dofile",
        "loadfile",
        "io",
        "os",
        "package",
        "debug",
        "require",
        "module",
        "loadstring",
        "load",
        "getfenv",
        "setfenv",
        "_G",
        "newproxy",
        "collectgarbage",
    ] {
        globals.raw_set(forbidden, Value::Nil)?;
    }

    // Wrap pcall/xpcall so an execution timeout cannot be caught and swallowed inside Lua.
    let orig_pcall: Function = globals.raw_get("pcall")?;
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
    globals.raw_set("pcall", safe_pcall)?;

    let orig_xpcall: Function = globals.raw_get("xpcall")?;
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
    globals.raw_set("xpcall", safe_xpcall)?;

    let readonly_err = lua.create_function(|_, _: MultiValue| -> mlua::Result<()> {
        Err(mlua::Error::RuntimeError(
            "Attempt to modify a read-only table".to_string(),
        ))
    })?;

    let string_tbl: Table = globals.raw_get("string")?;
    wrap_string_lib(lua, &string_tbl, timeout, aux_cap)?;
    let string_mt = make_readonly_mt(lua, &string_tbl, &readonly_err)?;
    globals.raw_set("string", make_proxy(lua, &string_mt)?)?;

    // Lock the shared string metatable so `getmetatable("")` cannot leak or be mutated across sessions.
    let str_mt: Table = lua
        .load("return getmetatable('')")
        .set_mode(ChunkMode::Text)
        .eval()?;
    str_mt.raw_set("__index", string_tbl)?;
    str_mt.raw_set("__newindex", readonly_err.clone())?;
    str_mt.raw_set("__metatable", Value::Boolean(false))?;

    let table_tbl: Table = globals.raw_get("table")?;
    wrap_table_lib(lua, &table_tbl, timeout, aux_cap)?;
    let table_mt = make_readonly_mt(lua, &table_tbl, &readonly_err)?;
    globals.raw_set("table", make_proxy(lua, &table_mt)?)?;

    let math_tbl: Table = globals.raw_get("math")?;
    let math_mt = make_readonly_mt(lua, &math_tbl, &readonly_err)?;
    globals.raw_set("math", make_proxy(lua, &math_mt)?)?;

    let bit_tbl = build_bit_lib(lua)?;
    let bit_mt = make_readonly_mt(lua, &bit_tbl, &readonly_err)?;
    globals.raw_set("bit", make_proxy(lua, &bit_mt)?)?;

    let cjson_tbl = build_cjson_lib(lua, timeout, aux_cap)?;
    let cjson_mt = make_readonly_mt(lua, &cjson_tbl, &readonly_err)?;
    globals.raw_set("cjson", make_proxy(lua, &cjson_mt)?)?;

    let redis_static_tbl = build_redis_lib(lua)?;
    let redis_mt = make_readonly_mt(lua, &redis_static_tbl, &readonly_err)?;
    let redis_inner = make_proxy(lua, &redis_mt)?;
    let redis_proxy_mt = make_readonly_mt(lua, &redis_inner, &readonly_err)?;
    let redis_proxy = make_proxy(lua, &redis_proxy_mt)?;
    globals.raw_set("redis", redis_proxy.clone())?;

    let mut lib_proxies = Vec::with_capacity(5);
    for (name, mt) in [
        ("string", &string_mt),
        ("table", &table_mt),
        ("math", &math_mt),
        ("bit", &bit_mt),
        ("cjson", &cjson_mt),
    ] {
        let proxy: Table = globals.raw_get(name)?;
        lib_proxies.push((name, proxy, mt.clone()));
    }

    let env_mt = lua.create_table_with_capacity(0, 2)?;
    env_mt.raw_set("__index", globals.clone())?;
    env_mt.raw_set("__metatable", Value::Boolean(false))?;

    let dummy_mt = lua.create_table_with_capacity(0, 2)?;
    dummy_mt.raw_set("__newindex", readonly_err.clone())?;
    dummy_mt.raw_set("__metatable", Value::Boolean(false))?;
    let dummy_env = make_proxy(lua, &dummy_mt)?;

    Ok(SandboxTables {
        globals,
        lib_proxies,
        redis_inner,
        redis_proxy,
        env_mt,
        dummy_env,
        readonly_err,
        redis_mt,
    })
}

struct ScriptExecCtx<'a> {
    shared: &'a Shared,
    session: &'a mut Session,
    clock: Clock,
    read_only: bool,
    declared_keys: &'a [&'a [u8]],
    timeout: &'a TimeoutState,
    aux_cap: usize,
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
    let mem = MemLimitLift::new(lua, inner.mem_limit);
    inner.timeout.timed_out.store(false, Relaxed);

    // Fresh per-invocation environment and stdlib/redis proxies prevent cross-session state poisoning.
    let env = lua.create_table()?;
    env.set_metatable(Some(inner.sandbox.env_mt.clone()))?;

    let keys_tbl = lua.create_table_with_capacity(eval_args.keys.len(), 0)?;
    for (i, k) in eval_args.keys.iter().enumerate() {
        keys_tbl.raw_set(i + 1, lua.create_string(k)?)?;
    }
    let argv_tbl = lua.create_table_with_capacity(eval_args.argv.len(), 0)?;
    for (i, a) in eval_args.argv.iter().enumerate() {
        argv_tbl.raw_set(i + 1, lua.create_string(a)?)?;
    }
    let redis_inner = inner.sandbox.redis_inner.clone();

    env.raw_set("KEYS", keys_tbl)?;
    env.raw_set("ARGV", argv_tbl)?;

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
                move |_lua, _debug| match check_lua_deadline(&state) {
                    Ok(()) => Ok(VmState::Continue),
                    Err(e) => Err(e),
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
        declared_keys: eval_args.keys,
        timeout: &inner.timeout,
        aux_cap: inner.aux_cap,
        scratch: &mut inner.scratch,
    });
    let dummy_env = inner.sandbox.dummy_env.clone();

    let res = lua.scope(|scope| {
        let call_fn = scope.create_function_mut(|lua, args: MultiValue| {
            dispatch_redis_call(lua, &exec_ctx, args, false)
        })?;
        let pcall_fn = scope.create_function_mut(|lua, args: MultiValue| {
            dispatch_redis_call(lua, &exec_ctx, args, true)
        })?;
        redis_inner.raw_set("call", call_fn)?;
        redis_inner.raw_set("pcall", pcall_fn)?;

        mem.enforce(true);
        let result = func.call::<Value>(());
        mem.enforce(false);
        let _ = redis_inner.raw_set("call", Value::Nil);
        let _ = redis_inner.raw_set("pcall", Value::Nil);
        // Detach per-invocation environment so cached functions do not retain session objects.
        let _ = func.set_environment(dummy_env);
        let value = result?;
        // Enforce wall-clock deadline even if a C library call consumed the budget right before returning.
        check_lua_deadline(&inner.timeout)?;

        let saved_len = out.len();
        if let Err(err) = write_lua_as_resp(&value, out, resp3, 0) {
            out.truncate(saved_len);
            return Err(err);
        }
        Ok(())
    });
    // Shared proxies must stay empty: raw writes (`rawset`, `table.insert`, ...) bypass the
    // read-only metatable, so a dirtied proxy is replaced before the next invocation.
    scrub_shared_proxies(lua, &mut inner.sandbox)?;
    res
}

fn table_is_empty(t: &Table) -> bool {
    t.pairs::<Value, Value>().next().is_none()
}

fn scrub_shared_proxies(lua: &Lua, sb: &mut SandboxTables) -> mlua::Result<()> {
    let SandboxTables {
        globals,
        lib_proxies,
        redis_inner,
        redis_proxy,
        redis_mt,
        readonly_err,
        ..
    } = sb;
    for (name, proxy, mt) in lib_proxies.iter_mut() {
        if !table_is_empty(proxy) {
            let fresh = make_proxy(lua, mt)?;
            globals.raw_set(*name, fresh.clone())?;
            *proxy = fresh;
        }
    }
    if !table_is_empty(redis_inner) || !table_is_empty(redis_proxy) {
        let fresh_inner = make_proxy(lua, redis_mt)?;
        let fresh_mt = make_readonly_mt(lua, &fresh_inner, readonly_err)?;
        let fresh_proxy = make_proxy(lua, &fresh_mt)?;
        globals.raw_set("redis", fresh_proxy.clone())?;
        *redis_inner = fresh_inner;
        *redis_proxy = fresh_proxy;
    }
    Ok(())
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
    check_lua_deadline(ctx.timeout)?;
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
        if end > ctx.aux_cap {
            return Err(mlua::Error::RuntimeError(
                "Lua redis lib command arguments exceed maximum allowed size".to_string(),
            ));
        }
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

    let cmd_args = Args::new(&ctx.scratch.arg_buf, &ctx.scratch.arg_ranges);
    if ctx.read_only && is_disallowed_in_readonly(cmd_upper, &cmd_args) {
        drop(ctx);
        let msg = "ERR Write commands are not allowed from read-only scripts.";
        return if is_pcall {
            make_status_or_error_table(lua, "err", msg.as_bytes())
        } else {
            Err(mlua::Error::RuntimeError(msg.to_string()))
        };
    }
    if is_forbidden_in_script(cmd_upper, &cmd_args) {
        drop(ctx);
        let msg = "ERR This Redis command is not allowed from script";
        return if is_pcall {
            make_status_or_error_table(lua, "err", msg.as_bytes())
        } else {
            Err(mlua::Error::RuntimeError(msg.to_string()))
        };
    }

    // When KEYS are declared, KeyLockStripes only locks those key stripes; block undeclared key access.
    if !ctx.declared_keys.is_empty() {
        let mut undeclared = false;
        crate::acl::visit_command_keys(cmd_upper, &cmd_args, |k| {
            if !ctx.declared_keys.contains(&k) {
                undeclared = true;
                false
            } else {
                true
            }
        });
        if undeclared {
            drop(ctx);
            let msg = "ERR Lua script attempted to access a key not declared in KEYS";
            return if is_pcall {
                make_status_or_error_table(lua, "err", msg.as_bytes())
            } else {
                Err(mlua::Error::RuntimeError(msg.to_string()))
            };
        }
    }

    let shared = ctx.shared;
    let clock = ctx.clock;
    let saved_resp3 = ctx.session.resp3;
    ctx.session.resp3 = false;
    ctx.scratch.sub_out.clear();
    let ctx_ref = &mut *ctx;
    {
        let cmd_args = Args::new(&ctx_ref.scratch.arg_buf, &ctx_ref.scratch.arg_ranges);
        commands::execute_in_script(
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

fn is_forbidden_in_script(cmd: &[u8], args: &Args) -> bool {
    if matches!(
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
            | b"REPLICAOF"
            | b"SLAVEOF"
            | b"REPLCONF"
            | b"REPLSYNC"
            | b"MIGRATE"
            | b"DEBUG"
            | b"FLUSHALL"
            | b"FLUSHDB"
    ) {
        return true;
    }
    let sub_upper =
        || -> Option<Vec<u8>> { (args.len() >= 2).then(|| args.get(1).to_ascii_uppercase()) };
    match cmd {
        b"CONFIG" => !sub_upper().is_some_and(|s| s == b"GET"),
        b"ACL" => !sub_upper().is_some_and(|s| {
            matches!(
                s.as_slice(),
                b"WHOAMI" | b"LIST" | b"USERS" | b"CAT" | b"GETUSER"
            )
        }),
        b"CLUSTER" => !sub_upper().is_some_and(|s| {
            matches!(
                s.as_slice(),
                b"INFO" | b"NODES" | b"SLOTS" | b"SHARDS" | b"KEYSLOT" | b"MYID"
            )
        }),
        _ => false,
    }
}

fn is_disallowed_in_readonly(cmd: &[u8], args: &Args) -> bool {
    let sub_upper =
        || -> Option<Vec<u8>> { (args.len() >= 2).then(|| args.get(1).to_ascii_uppercase()) };
    match cmd {
        b"CONFIG" => return !sub_upper().is_some_and(|s| s == b"GET"),
        b"CLIENT" => {
            return !sub_upper()
                .is_some_and(|s| matches!(s.as_slice(), b"ID" | b"GETNAME" | b"INFO" | b"LIST"));
        }
        b"ACL" => {
            return !sub_upper().is_some_and(|s| {
                matches!(
                    s.as_slice(),
                    b"WHOAMI" | b"LIST" | b"USERS" | b"CAT" | b"GETUSER"
                )
            });
        }
        b"CLUSTER" => {
            return !sub_upper().is_some_and(|s| {
                matches!(
                    s.as_slice(),
                    b"INFO" | b"NODES" | b"SLOTS" | b"SHARDS" | b"KEYSLOT" | b"MYID"
                )
            });
        }
        b"PUBLISH" | b"READONLY" | b"READWRITE" | b"ASKING" | b"REPLICAOF" | b"SLAVEOF"
        | b"REPLCONF" | b"REPLSYNC" | b"MIGRATE" => return true,
        _ => {}
    }
    let Some(cats) = crate::acl::command_cats_upper(cmd) else {
        return true;
    };
    (cats & (crate::acl::cat::WRITE | crate::acl::cat::ADMIN | crate::acl::cat::DANGEROUS)) != 0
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

fn build_cjson_lib(lua: &Lua, timeout: &Arc<TimeoutState>, aux_cap: usize) -> mlua::Result<Table> {
    let cjson = lua.create_table()?;
    cjson.set("null", cjson_null_value())?;

    let st_enc = Arc::clone(timeout);
    cjson.set(
        "encode",
        lua.create_function(move |_, val: Value| -> mlua::Result<String> {
            check_lua_deadline(&st_enc)?;
            let mut budget = 0usize;
            let mut nodes = 0usize;
            let json = lua_to_json(&val, 0, &mut budget, &mut nodes, &st_enc, aux_cap)?;
            let encoded = serde_json::to_string(&json)
                .map_err(|e| mlua::Error::RuntimeError(format!("cjson.encode failed: {e}")))?;
            if encoded.len() > aux_cap {
                return Err(mlua::Error::RuntimeError(
                    "cjson.encode output exceeds maximum allowed size".to_string(),
                ));
            }
            Ok(encoded)
        })?,
    )?;

    let st_dec = Arc::clone(timeout);
    cjson.set(
        "decode",
        lua.create_function(move |lua, s: mlua::LuaString| -> mlua::Result<Value> {
            check_lua_deadline(&st_dec)?;
            if s.as_bytes().len() > aux_cap {
                return Err(mlua::Error::RuntimeError(
                    "cjson.decode input exceeds maximum allowed size".to_string(),
                ));
            }
            let text = s
                .to_str()
                .map_err(|e| mlua::Error::RuntimeError(format!("invalid UTF-8 JSON: {e}")))?;
            let json: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| mlua::Error::RuntimeError(format!("Expected JSON value: {e}")))?;
            let mut nodes = 0usize;
            json_to_lua(lua, &json, 0, &mut nodes, &st_dec)
        })?,
    )?;

    Ok(cjson)
}

fn account_cjson_bytes(budget: &mut usize, add: usize, aux_cap: usize) -> mlua::Result<()> {
    *budget = budget.saturating_add(add);
    if *budget > aux_cap {
        return Err(mlua::Error::RuntimeError(
            "cjson.encode output exceeds maximum allowed size".to_string(),
        ));
    }
    Ok(())
}

fn tick_cjson_node(nodes: &mut usize, timeout: &TimeoutState) -> mlua::Result<()> {
    *nodes += 1;
    if (*nodes & 255) == 0 {
        check_lua_deadline(timeout)?;
    }
    Ok(())
}

fn lua_to_json(
    val: &Value,
    depth: usize,
    budget: &mut usize,
    nodes: &mut usize,
    timeout: &TimeoutState,
    aux_cap: usize,
) -> mlua::Result<serde_json::Value> {
    if depth >= MAX_NESTING_DEPTH {
        return Err(mlua::Error::RuntimeError(
            "Cannot serialise, excessive nesting".to_string(),
        ));
    }
    tick_cjson_node(nodes, timeout)?;
    match val {
        Value::Nil => {
            account_cjson_bytes(budget, 4, aux_cap)?;
            Ok(serde_json::Value::Null)
        }
        Value::LightUserData(p) if p.0.is_null() => {
            account_cjson_bytes(budget, 4, aux_cap)?;
            Ok(serde_json::Value::Null)
        }
        Value::Boolean(b) => {
            account_cjson_bytes(budget, if *b { 4 } else { 5 }, aux_cap)?;
            Ok(serde_json::Value::Bool(*b))
        }
        Value::Integer(i) => {
            account_cjson_bytes(budget, 8, aux_cap)?;
            Ok(serde_json::Value::Number((*i).into()))
        }
        Value::Number(n) => {
            account_cjson_bytes(budget, 8, aux_cap)?;
            serde_json::Number::from_f64(*n)
                .map(serde_json::Value::Number)
                .ok_or_else(|| {
                    mlua::Error::RuntimeError(
                        "Cannot serialise number: value must not be NaN or Infinity".to_string(),
                    )
                })
        }
        Value::String(s) => {
            let bytes = s.as_bytes();
            account_cjson_bytes(budget, bytes.len().saturating_add(2), aux_cap)?;
            let text = String::from_utf8_lossy(&bytes).into_owned();
            Ok(serde_json::Value::String(text))
        }
        Value::Table(t) => table_to_json(t, depth, budget, nodes, timeout, aux_cap),
        _ => Err(mlua::Error::RuntimeError(format!(
            "Cannot serialise {}",
            val.type_name()
        ))),
    }
}

fn table_to_json(
    t: &Table,
    depth: usize,
    budget: &mut usize,
    nodes: &mut usize,
    timeout: &TimeoutState,
    aux_cap: usize,
) -> mlua::Result<serde_json::Value> {
    let mut max_idx: usize = 0;
    let mut int_count: usize = 0;
    let mut has_non_array_key = false;

    for pair in t.pairs::<Value, Value>() {
        tick_cjson_node(nodes, timeout)?;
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
        let mut arr = Vec::with_capacity(max_idx.min(1024));
        for i in 1..=max_idx {
            let v: Value = t.raw_get(i)?;
            arr.push(lua_to_json(&v, depth + 1, budget, nodes, timeout, aux_cap)?);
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
        account_cjson_bytes(budget, key.len().saturating_add(4), aux_cap)?;
        map.insert(
            key,
            lua_to_json(&v, depth + 1, budget, nodes, timeout, aux_cap)?,
        );
    }
    Ok(serde_json::Value::Object(map))
}

fn json_to_lua(
    lua: &Lua,
    json: &serde_json::Value,
    depth: usize,
    nodes: &mut usize,
    timeout: &TimeoutState,
) -> mlua::Result<Value> {
    if depth >= MAX_NESTING_DEPTH {
        return Err(mlua::Error::RuntimeError(
            "Cannot deserialise, excessive nesting".to_string(),
        ));
    }
    tick_cjson_node(nodes, timeout)?;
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
                tbl.raw_set(i + 1, json_to_lua(lua, v, depth + 1, nodes, timeout)?)?;
            }
            Ok(Value::Table(tbl))
        }
        serde_json::Value::Object(map) => {
            let tbl = lua.create_table_with_capacity(0, map.len())?;
            for (k, v) in map {
                tbl.raw_set(
                    lua.create_string(k.as_bytes())?,
                    json_to_lua(lua, v, depth + 1, nodes, timeout)?,
                )?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acl::{all_command_defs, cat};

    #[test]
    fn eval_ro_blocks_all_write_admin_dangerous_commands_from_acl() {
        let empty = Args::new(b"", &[]);
        for (upper, lower, cats) in all_command_defs() {
            if (cats & (cat::WRITE | cat::ADMIN | cat::DANGEROUS)) != 0
                && !matches!(upper, b"CONFIG" | b"CLIENT" | b"ACL" | b"CLUSTER")
            {
                assert!(
                    is_disallowed_in_readonly(upper, &empty),
                    "command {lower} with write/admin/dangerous category was allowed in EVAL_RO"
                );
            }
        }

        // RESTORE and unknown commands must be blocked.
        let restore_args = Args::new(b"RESTOREk0v", &[(0, 7), (7, 8), (8, 9), (9, 10)]);
        assert!(is_disallowed_in_readonly(b"RESTORE", &restore_args));
        assert!(is_disallowed_in_readonly(b"UNKNOWNCMD", &empty));

        // Explicit read-only subcommands allowed, mutators and bare calls blocked.
        assert!(is_disallowed_in_readonly(b"CONFIG", &empty));
        let cfg_get = Args::new(b"CONFIGGET*", &[(0, 6), (6, 9), (9, 10)]);
        assert!(!is_disallowed_in_readonly(b"CONFIG", &cfg_get));
        let cfg_set = Args::new(b"CONFIGSETab", &[(0, 6), (6, 9), (9, 10), (10, 11)]);
        assert!(is_disallowed_in_readonly(b"CONFIG", &cfg_set));

        let cli_id = Args::new(b"CLIENTID", &[(0, 6), (6, 8)]);
        assert!(!is_disallowed_in_readonly(b"CLIENT", &cli_id));
        let cli_setname = Args::new(b"CLIENTSETNAMEx", &[(0, 6), (6, 13), (13, 14)]);
        assert!(is_disallowed_in_readonly(b"CLIENT", &cli_setname));

        let acl_whoami = Args::new(b"ACLWHOAMI", &[(0, 3), (3, 9)]);
        assert!(!is_disallowed_in_readonly(b"ACL", &acl_whoami));
        let acl_setuser = Args::new(b"ACLSETUSERu", &[(0, 3), (3, 10), (10, 11)]);
        assert!(is_disallowed_in_readonly(b"ACL", &acl_setuser));

        let cl_info = Args::new(b"CLUSTERINFO", &[(0, 7), (7, 11)]);
        assert!(!is_disallowed_in_readonly(b"CLUSTER", &cl_info));
        let cl_add = Args::new(b"CLUSTERADDSLOTS1", &[(0, 7), (7, 15), (15, 16)]);
        assert!(is_disallowed_in_readonly(b"CLUSTER", &cl_add));
    }

    #[test]
    fn script_cache_enforces_count_and_byte_limits_until_flush() {
        let cache = ScriptCache::default();
        for i in 0..MAX_CACHED_SCRIPTS {
            let s = format!("return {i}").into_bytes();
            cache.insert(sha1_bytes(&s), s).unwrap();
        }
        let extra = b"return 999999".to_vec();
        assert!(cache.insert(sha1_bytes(&extra), extra.clone()).is_err());

        cache.flush();
        assert!(cache.insert(sha1_bytes(&extra), extra).is_ok());

        // Byte cap enforcement.
        cache.flush();
        let chunk = vec![b' '; 512 * 1024]; // 512 KiB each -> 64 scripts = 32 MiB.
        for i in 0..64 {
            let mut s = format!("-- {i:04}\n").into_bytes();
            s.resize(512 * 1024, b' ');
            cache.insert(sha1_bytes(&s), s).unwrap();
        }
        assert_eq!(chunk.len(), 512 * 1024);
        let over = b"-- overflow\n".to_vec();
        assert!(cache.insert(sha1_bytes(&over), over).is_err());
    }

    #[test]
    fn rejects_bytecode_and_oversized_scripts() {
        let engine = LuaEngine::new(500);
        assert!(engine.load_script(b"\x1bLuaQ\x00").is_err());
        let huge = vec![b' '; MAX_SCRIPT_BYTES + 1];
        assert!(engine.load_script(&huge).is_err());
    }
}
