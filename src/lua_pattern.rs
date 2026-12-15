//! Preemptible pure-Rust Lua 5.1 pattern matcher (`string.find`, `match`, `gmatch`, `gsub`).
//!
//! Completely replaces Lua 5.1's un-instrumented C pattern routines so every matching step checks
//! a hard step budget (`MAX_PATTERN_STEPS`) and the active `lua-time-limit` wall-clock deadline.

use crate::lua::{MAX_LUA_PATTERN_BYTES, TimeoutState, check_lua_deadline};
use mlua::{Function, Lua, MultiValue, Table, Value};
use std::sync::Arc;

pub(crate) const MAX_PATTERN_STEPS: usize = 200_000;
const MAX_CAPTURES: usize = 32;
const MAX_MATCH_DEPTH: usize = 200;

#[derive(Clone, Copy)]
enum CaptureState {
    Unfinished,
    Position,
    Len(usize),
}

struct MatchState<'a> {
    src: &'a [u8],
    pat: &'a [u8],
    timeout: &'a TimeoutState,
    steps: usize,
    depth: usize,
    level: usize,
    captures: [(usize, CaptureState); MAX_CAPTURES],
}

impl<'a> MatchState<'a> {
    fn new(src: &'a [u8], pat: &'a [u8], timeout: &'a TimeoutState) -> Self {
        Self {
            src,
            pat,
            timeout,
            steps: 0,
            depth: 0,
            level: 0,
            captures: [(0, CaptureState::Unfinished); MAX_CAPTURES],
        }
    }

    #[inline]
    fn tick_step(&mut self) -> mlua::Result<()> {
        self.steps += 1;
        if self.steps > MAX_PATTERN_STEPS {
            return Err(mlua::Error::RuntimeError(
                "Lua pattern step limit exceeded".to_string(),
            ));
        }
        if (self.steps & 255) == 0 {
            check_lua_deadline(self.timeout)?;
        }
        Ok(())
    }

    fn check_unfinished_captures(&self) -> mlua::Result<()> {
        for &(init, state) in &self.captures[..self.level] {
            let _ = init;
            if matches!(state, CaptureState::Unfinished) {
                return Err(mlua::Error::RuntimeError("unfinished capture".to_string()));
            }
        }
        Ok(())
    }

    fn capture_to_unfinished(&self) -> mlua::Result<usize> {
        for i in (0..self.level).rev() {
            if matches!(self.captures[i].1, CaptureState::Unfinished) {
                return Ok(i);
            }
        }
        Err(mlua::Error::RuntimeError(
            "invalid pattern capture".to_string(),
        ))
    }

    fn check_capture(&self, idx_byte: u8) -> mlua::Result<usize> {
        let idx = usize::from(idx_byte.wrapping_sub(b'1'));
        if idx >= self.level || matches!(self.captures[idx].1, CaptureState::Unfinished) {
            return Err(mlua::Error::RuntimeError(format!(
                "invalid capture index %{}",
                idx + 1
            )));
        }
        Ok(idx)
    }

    fn class_end(&self, p: usize) -> mlua::Result<usize> {
        match self.pat[p] {
            b'%' => {
                if p + 1 >= self.pat.len() {
                    return Err(mlua::Error::RuntimeError(
                        "malformed pattern (ends with '%')".to_string(),
                    ));
                }
                Ok(p + 2)
            }
            b'[' => {
                let mut i = p + 1;
                if i < self.pat.len() && self.pat[i] == b'^' {
                    i += 1;
                }
                loop {
                    if i >= self.pat.len() {
                        return Err(mlua::Error::RuntimeError(
                            "malformed pattern (missing ']')".to_string(),
                        ));
                    }
                    let b = self.pat[i];
                    i += 1;
                    if b == b'%' && i < self.pat.len() {
                        i += 1;
                    }
                    if i < self.pat.len() && self.pat[i] == b']' {
                        return Ok(i + 1);
                    }
                }
            }
            _ => Ok(p + 1),
        }
    }

    fn single_match(&self, c: u8, p: usize, ep: usize) -> bool {
        match self.pat[p] {
            b'.' => true,
            b'%' => match_class(c, self.pat[p + 1]),
            b'[' => match_bracket_class(c, self.pat, p, ep),
            lit => lit == c,
        }
    }

    fn match_at(&mut self, mut s: usize, mut p: usize) -> mlua::Result<Option<usize>> {
        if self.depth >= MAX_MATCH_DEPTH {
            return Err(mlua::Error::RuntimeError("pattern too complex".to_string()));
        }
        self.depth += 1;
        let res = self.match_loop(&mut s, &mut p);
        self.depth -= 1;
        res
    }

    fn match_loop(&mut self, s: &mut usize, p: &mut usize) -> mlua::Result<Option<usize>> {
        loop {
            self.tick_step()?;
            if *p >= self.pat.len() {
                return Ok(Some(*s));
            }
            match self.pat[*p] {
                b'(' => {
                    if self.pat.get(*p + 1) == Some(&b')') {
                        return self.start_capture(*s, *p + 2, CaptureState::Position);
                    }
                    return self.start_capture(*s, *p + 1, CaptureState::Unfinished);
                }
                b')' => {
                    return self.end_capture(*s, *p + 1);
                }
                b'$' if *p + 1 == self.pat.len() => {
                    return Ok((*s == self.src.len()).then_some(*s));
                }
                b'%' => match self.pat.get(*p + 1).copied() {
                    Some(b'b') => {
                        let Some(next_s) = self.match_balance(*s, *p)? else {
                            return Ok(None);
                        };
                        *s = next_s;
                        *p += 4;
                        continue;
                    }
                    Some(b'f') => {
                        *p += 2;
                        if self.pat.get(*p) != Some(&b'[') {
                            return Err(mlua::Error::RuntimeError(
                                "missing '[' after '%f' in pattern".to_string(),
                            ));
                        }
                        let ep = self.class_end(*p)?;
                        let prev = if *s == 0 { 0 } else { self.src[*s - 1] };
                        let curr = if *s >= self.src.len() {
                            0
                        } else {
                            self.src[*s]
                        };
                        if !match_bracket_class(prev, self.pat, *p, ep)
                            && match_bracket_class(curr, self.pat, *p, ep)
                        {
                            *p = ep;
                            continue;
                        }
                        return Ok(None);
                    }
                    Some(d @ b'0'..=b'9') => {
                        let Some(next_s) = self.match_capture(*s, d)? else {
                            return Ok(None);
                        };
                        *s = next_s;
                        *p += 2;
                        continue;
                    }
                    _ => {}
                },
                _ => {}
            }

            let ep = self.class_end(*p)?;
            let m = *s < self.src.len() && self.single_match(self.src[*s], *p, ep);
            match self.pat.get(ep).copied() {
                Some(b'?') => {
                    if m && let Some(res) = self.match_at(*s + 1, ep + 1)? {
                        return Ok(Some(res));
                    }
                    *p = ep + 1;
                }
                Some(b'*') => return self.max_expand(*s, *p, ep),
                Some(b'+') => {
                    return if m {
                        self.max_expand(*s + 1, *p, ep)
                    } else {
                        Ok(None)
                    };
                }
                Some(b'-') => return self.min_expand(*s, *p, ep),
                _ => {
                    if !m {
                        return Ok(None);
                    }
                    *s += 1;
                    *p = ep;
                }
            }
        }
    }

    fn start_capture(
        &mut self,
        s: usize,
        p: usize,
        what: CaptureState,
    ) -> mlua::Result<Option<usize>> {
        let level = self.level;
        if level >= MAX_CAPTURES {
            return Err(mlua::Error::RuntimeError("too many captures".to_string()));
        }
        self.captures[level] = (s, what);
        self.level = level + 1;
        let res = self.match_at(s, p)?;
        if res.is_none() {
            self.level -= 1;
        }
        Ok(res)
    }

    fn end_capture(&mut self, s: usize, p: usize) -> mlua::Result<Option<usize>> {
        let idx = self.capture_to_unfinished()?;
        let init = self.captures[idx].0;
        self.captures[idx].1 = CaptureState::Len(s - init);
        let res = self.match_at(s, p)?;
        if res.is_none() {
            self.captures[idx].1 = CaptureState::Unfinished;
        }
        Ok(res)
    }

    fn match_capture(&self, s: usize, idx_byte: u8) -> mlua::Result<Option<usize>> {
        let idx = self.check_capture(idx_byte)?;
        let (init, state) = self.captures[idx];
        let CaptureState::Len(len) = state else {
            return Err(mlua::Error::RuntimeError(
                "invalid pattern capture".to_string(),
            ));
        };
        if s + len <= self.src.len() && self.src[s..s + len] == self.src[init..init + len] {
            Ok(Some(s + len))
        } else {
            Ok(None)
        }
    }

    fn match_balance(&mut self, s: usize, p: usize) -> mlua::Result<Option<usize>> {
        if p + 3 >= self.pat.len() {
            return Err(mlua::Error::RuntimeError(
                "malformed pattern (missing arguments to '%b')".to_string(),
            ));
        }
        let open = self.pat[p + 2];
        let close = self.pat[p + 3];
        if s >= self.src.len() || self.src[s] != open {
            return Ok(None);
        }
        let mut cont = 1usize;
        let mut i = s + 1;
        while i < self.src.len() {
            self.tick_step()?;
            if self.src[i] == close {
                cont -= 1;
                if cont == 0 {
                    return Ok(Some(i + 1));
                }
            } else if self.src[i] == open {
                cont += 1;
            }
            i += 1;
        }
        Ok(None)
    }

    fn max_expand(&mut self, s: usize, p: usize, ep: usize) -> mlua::Result<Option<usize>> {
        let mut i = 0usize;
        while s + i < self.src.len() && self.single_match(self.src[s + i], p, ep) {
            self.tick_step()?;
            i += 1;
        }
        loop {
            if let Some(res) = self.match_at(s + i, ep + 1)? {
                return Ok(Some(res));
            }
            if i == 0 {
                break;
            }
            i -= 1;
        }
        Ok(None)
    }

    fn min_expand(&mut self, mut s: usize, p: usize, ep: usize) -> mlua::Result<Option<usize>> {
        loop {
            if let Some(res) = self.match_at(s, ep + 1)? {
                return Ok(Some(res));
            }
            self.tick_step()?;
            if s < self.src.len() && self.single_match(self.src[s], p, ep) {
                s += 1;
            } else {
                return Ok(None);
            }
        }
    }

    fn collect_captures(
        &self,
        lua: &Lua,
        s_start: usize,
        s_end: usize,
    ) -> mlua::Result<Vec<Value>> {
        self.check_unfinished_captures()?;
        let n = if self.level == 0 { 1 } else { self.level };
        let mut out = Vec::with_capacity(n);
        if self.level == 0 {
            out.push(Value::String(lua.create_string(&self.src[s_start..s_end])?));
        } else {
            for i in 0..self.level {
                let (init, state) = self.captures[i];
                match state {
                    CaptureState::Position => {
                        out.push(Value::Integer((init + 1) as mlua::Integer));
                    }
                    CaptureState::Len(len) => {
                        out.push(Value::String(
                            lua.create_string(&self.src[init..init + len])?,
                        ));
                    }
                    CaptureState::Unfinished => {
                        return Err(mlua::Error::RuntimeError("unfinished capture".to_string()));
                    }
                }
            }
        }
        Ok(out)
    }
}

fn match_class(c: u8, cl: u8) -> bool {
    let res = match cl.to_ascii_lowercase() {
        b'a' => c.is_ascii_alphabetic(),
        b'c' => c.is_ascii_control(),
        b'd' => c.is_ascii_digit(),
        b'l' => c.is_ascii_lowercase(),
        b'p' => c.is_ascii_punctuation(),
        b's' => matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c),
        b'u' => c.is_ascii_uppercase(),
        b'w' => c.is_ascii_alphanumeric(),
        b'x' => c.is_ascii_hexdigit(),
        b'z' => c == 0,
        _ => return cl == c,
    };
    if cl.is_ascii_lowercase() { res } else { !res }
}

fn match_bracket_class(c: u8, pat: &[u8], p: usize, ec: usize) -> bool {
    let mut sig = true;
    let mut i = p + 1;
    if i < ec - 1 && pat[i] == b'^' {
        sig = false;
        i += 1;
    }
    while i < ec - 1 {
        if pat[i] == b'%' {
            i += 1;
            if i < ec - 1 && match_class(c, pat[i]) {
                return sig;
            }
            i += 1;
        } else if i + 2 < ec - 1 && pat[i + 1] == b'-' {
            let lo = pat[i];
            let hi = pat[i + 2];
            i += 3;
            if lo <= c && c <= hi {
                return sig;
            }
        } else {
            if pat[i] == c {
                return sig;
            }
            i += 1;
        }
    }
    !sig
}

fn pos_relat(pos: mlua::Integer, len: usize) -> usize {
    if pos >= 0 {
        let p = pos as usize;
        p.saturating_sub(1)
    } else {
        let neg = pos.unsigned_abs() as usize;
        len.saturating_sub(neg)
    }
}

fn parse_int_arg(
    val: Option<&Value>,
    fn_name: &str,
    arg_idx: usize,
) -> mlua::Result<mlua::Integer> {
    match val {
        None | Some(Value::Nil) => Ok(1),
        Some(Value::Integer(i)) => Ok(*i),
        Some(Value::Number(n)) if n.is_finite() => Ok(*n as mlua::Integer),
        Some(Value::String(s)) => std::str::from_utf8(&s.as_bytes())
            .ok()
            .and_then(|txt| txt.trim().parse::<mlua::Integer>().ok())
            .ok_or_else(|| {
                mlua::Error::RuntimeError(format!(
                    "bad argument #{arg_idx} to '{fn_name}' (number expected)"
                ))
            }),
        _ => Err(mlua::Error::RuntimeError(format!(
            "bad argument #{arg_idx} to '{fn_name}' (number expected)"
        ))),
    }
}

fn require_bytes_arg(val: Option<Value>, fn_name: &str, arg_idx: usize) -> mlua::Result<Vec<u8>> {
    match val {
        Some(Value::String(s)) => Ok(s.as_bytes().to_vec()),
        Some(Value::Integer(i)) => Ok(itoa::Buffer::new().format(i).as_bytes().to_vec()),
        Some(Value::Number(n)) => Ok(format!("{n}").into_bytes()),
        _ => Err(mlua::Error::RuntimeError(format!(
            "bad argument #{arg_idx} to '{fn_name}' (string expected)"
        ))),
    }
}

fn is_lua_truthy(val: Option<&Value>) -> bool {
    !matches!(val, None | Some(Value::Nil) | Some(Value::Boolean(false)))
}

fn has_specials(pat: &[u8]) -> bool {
    pat.iter().any(|&b| {
        matches!(
            b,
            b'^' | b'$' | b'*' | b'+' | b'?' | b'-' | b'.' | b'(' | b'[' | b'%'
        )
    })
}

fn find_plain(hay: &[u8], needle: &[u8], init: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(init);
    }
    hay.get(init..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|off| init + off)
}

fn str_find_aux(
    lua: &Lua,
    args: MultiValue,
    find: bool,
    timeout: &TimeoutState,
    aux_cap: usize,
) -> mlua::Result<MultiValue> {
    let fn_name = if find { "find" } else { "match" };
    let mut iter = args.into_iter();
    let s = require_bytes_arg(iter.next(), fn_name, 1)?;
    if s.len() > aux_cap {
        return Err(mlua::Error::RuntimeError(format!(
            "string.{fn_name} subject exceeds maximum allowed size"
        )));
    }
    let pat = require_bytes_arg(iter.next(), fn_name, 2)?;
    if pat.len() > MAX_LUA_PATTERN_BYTES {
        return Err(mlua::Error::RuntimeError(format!(
            "string.{fn_name} pattern exceeds maximum allowed size"
        )));
    }
    let init_val = iter.next();
    let init_i = parse_int_arg(init_val.as_ref(), fn_name, 3)?;
    let init = pos_relat(init_i, s.len());
    if init > s.len() {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    }
    let plain = find && (is_lua_truthy(iter.next().as_ref()) || !has_specials(&pat));
    if plain {
        if let Some(pos) = find_plain(&s, &pat, init) {
            return Ok(MultiValue::from_vec(vec![
                Value::Integer((pos + 1) as mlua::Integer),
                Value::Integer((pos + pat.len()) as mlua::Integer),
            ]));
        }
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    }

    let anchor = pat.first() == Some(&b'^');
    let p_start = usize::from(anchor);
    let mut ms = MatchState::new(&s, &pat, timeout);
    let mut s1 = init;
    loop {
        check_lua_deadline(timeout)?;
        ms.level = 0;
        if let Some(end) = ms.match_at(s1, p_start)? {
            ms.check_unfinished_captures()?;
            if find {
                let mut vals = Vec::with_capacity(2 + ms.level);
                vals.push(Value::Integer((s1 + 1) as mlua::Integer));
                vals.push(Value::Integer(end as mlua::Integer));
                if ms.level > 0 {
                    vals.extend(ms.collect_captures(lua, s1, end)?);
                }
                return Ok(MultiValue::from_vec(vals));
            }
            return Ok(MultiValue::from_vec(ms.collect_captures(lua, s1, end)?));
        }
        if anchor || s1 >= s.len() {
            break;
        }
        s1 += 1;
    }
    Ok(MultiValue::from_vec(vec![Value::Nil]))
}

fn str_gmatch(
    lua: &Lua,
    args: MultiValue,
    timeout: &Arc<TimeoutState>,
    aux_cap: usize,
) -> mlua::Result<Function> {
    let mut iter = args.into_iter();
    let s = require_bytes_arg(iter.next(), "gmatch", 1)?;
    if s.len() > aux_cap {
        return Err(mlua::Error::RuntimeError(
            "string.gmatch subject exceeds maximum allowed size".to_string(),
        ));
    }
    let pat = require_bytes_arg(iter.next(), "gmatch", 2)?;
    if pat.len() > MAX_LUA_PATTERN_BYTES {
        return Err(mlua::Error::RuntimeError(
            "string.gmatch pattern exceeds maximum allowed size".to_string(),
        ));
    }
    let src: Arc<[u8]> = Arc::from(s);
    let pat: Arc<[u8]> = Arc::from(pat);
    let mut pos = 0usize;
    let mut done = false;
    let state = Arc::clone(timeout);

    lua.create_function_mut(move |lua_cb, _: MultiValue| -> mlua::Result<MultiValue> {
        check_lua_deadline(&state)?;
        if done || pos > src.len() {
            return Ok(MultiValue::new());
        }
        let mut ms = MatchState::new(&src, &pat, &state);
        while pos <= src.len() {
            check_lua_deadline(&state)?;
            ms.level = 0;
            if let Some(end) = ms.match_at(pos, 0)? {
                let start = pos;
                if end == pos {
                    pos += 1;
                } else {
                    pos = end;
                }
                return Ok(MultiValue::from_vec(
                    ms.collect_captures(lua_cb, start, end)?,
                ));
            }
            pos += 1;
        }
        done = true;
        Ok(MultiValue::new())
    })
}

fn append_checked(out: &mut Vec<u8>, bytes: &[u8], aux_cap: usize) -> mlua::Result<()> {
    if out.len().saturating_add(bytes.len()) > aux_cap {
        return Err(mlua::Error::RuntimeError(
            "string.gsub output exceeds maximum allowed size".to_string(),
        ));
    }
    out.extend_from_slice(bytes);
    Ok(())
}

fn append_gsub_string_repl(
    out: &mut Vec<u8>,
    ms: &MatchState<'_>,
    s_start: usize,
    s_end: usize,
    repl: &[u8],
    aux_cap: usize,
) -> mlua::Result<()> {
    let mut i = 0usize;
    while i < repl.len() {
        if repl[i] != b'%' {
            let next_pct = repl[i..]
                .iter()
                .position(|&b| b == b'%')
                .map_or(repl.len(), |off| i + off);
            append_checked(out, &repl[i..next_pct], aux_cap)?;
            i = next_pct;
        } else {
            i += 1;
            if i >= repl.len() {
                append_checked(out, b"%", aux_cap)?;
                break;
            }
            let ch = repl[i];
            i += 1;
            if ch == b'%' || !ch.is_ascii_digit() {
                append_checked(out, &[ch], aux_cap)?;
            } else if ch == b'0' {
                append_checked(out, &ms.src[s_start..s_end], aux_cap)?;
            } else {
                let idx = ms.check_capture(ch)?;
                let (init, state) = ms.captures[idx];
                match state {
                    CaptureState::Position => {
                        let mut buf = itoa::Buffer::new();
                        append_checked(out, buf.format(init + 1).as_bytes(), aux_cap)?;
                    }
                    CaptureState::Len(len) => {
                        append_checked(out, &ms.src[init..init + len], aux_cap)?;
                    }
                    CaptureState::Unfinished => {
                        return Err(mlua::Error::RuntimeError("unfinished capture".to_string()));
                    }
                }
            }
        }
    }
    Ok(())
}

fn append_gsub_value(
    lua: &Lua,
    out: &mut Vec<u8>,
    ms: &MatchState<'_>,
    s_start: usize,
    s_end: usize,
    repl: &Value,
    aux_cap: usize,
) -> mlua::Result<()> {
    match repl {
        Value::String(r) => {
            append_gsub_string_repl(out, ms, s_start, s_end, &r.as_bytes(), aux_cap)
        }
        Value::Integer(i) => {
            append_checked(out, itoa::Buffer::new().format(*i).as_bytes(), aux_cap)
        }
        Value::Number(n) => append_checked(out, format!("{n}").as_bytes(), aux_cap),
        Value::Function(f) => {
            let args = MultiValue::from_vec(ms.collect_captures(lua, s_start, s_end)?);
            let res: Value = f.call(args)?;
            append_repl_result(out, ms.src, s_start, s_end, res, aux_cap)
        }
        Value::Table(t) => {
            let mut caps = ms.collect_captures(lua, s_start, s_end)?;
            let key = caps.drain(..).next().unwrap_or(Value::Nil);
            let res: Value = t.get(key)?;
            append_repl_result(out, ms.src, s_start, s_end, res, aux_cap)
        }
        _ => Err(mlua::Error::RuntimeError(
            "bad argument #3 to 'gsub' (string/function/table expected)".to_string(),
        )),
    }
}

fn append_repl_result(
    out: &mut Vec<u8>,
    src: &[u8],
    s_start: usize,
    s_end: usize,
    res: Value,
    aux_cap: usize,
) -> mlua::Result<()> {
    match res {
        Value::Nil | Value::Boolean(false) => append_checked(out, &src[s_start..s_end], aux_cap),
        Value::String(s) => append_checked(out, &s.as_bytes(), aux_cap),
        Value::Integer(i) => append_checked(out, itoa::Buffer::new().format(i).as_bytes(), aux_cap),
        Value::Number(n) => append_checked(out, format!("{n}").as_bytes(), aux_cap),
        other => Err(mlua::Error::RuntimeError(format!(
            "invalid replacement value (a {})",
            other.type_name()
        ))),
    }
}

fn str_gsub(
    lua: &Lua,
    args: MultiValue,
    timeout: &TimeoutState,
    aux_cap: usize,
) -> mlua::Result<MultiValue> {
    let mut iter = args.into_iter();
    let s = require_bytes_arg(iter.next(), "gsub", 1)?;
    if s.len() > aux_cap {
        return Err(mlua::Error::RuntimeError(
            "string.gsub subject exceeds maximum allowed size".to_string(),
        ));
    }
    let pat = require_bytes_arg(iter.next(), "gsub", 2)?;
    if pat.len() > MAX_LUA_PATTERN_BYTES {
        return Err(mlua::Error::RuntimeError(
            "string.gsub pattern exceeds maximum allowed size".to_string(),
        ));
    }
    let repl = iter.next().ok_or_else(|| {
        mlua::Error::RuntimeError("bad argument #3 to 'gsub' (value expected)".to_string())
    })?;
    if let Value::String(ref rs) = repl
        && rs.as_bytes().len() > aux_cap
    {
        return Err(mlua::Error::RuntimeError(
            "string.gsub replacement exceeds maximum allowed size".to_string(),
        ));
    }
    let max_s = match iter.next() {
        None | Some(Value::Nil) => s.len() + 1,
        Some(v) => {
            let n = parse_int_arg(Some(&v), "gsub", 4)?;
            n.max(0) as usize
        }
    };

    let anchor = pat.first() == Some(&b'^');
    let p_start = usize::from(anchor);
    let mut ms = MatchState::new(&s, &pat, timeout);
    let mut src = 0usize;
    let mut count = 0usize;
    let mut out = Vec::with_capacity(s.len().min(aux_cap));

    while count < max_s {
        check_lua_deadline(timeout)?;
        ms.level = 0;
        if let Some(end) = ms.match_at(src, p_start)? {
            ms.check_unfinished_captures()?;
            count += 1;
            append_gsub_value(lua, &mut out, &ms, src, end, &repl, aux_cap)?;
            if end > src {
                src = end;
            } else if src < s.len() {
                append_checked(&mut out, &[s[src]], aux_cap)?;
                src += 1;
            } else {
                break;
            }
        } else if src < s.len() {
            append_checked(&mut out, &[s[src]], aux_cap)?;
            src += 1;
        } else {
            break;
        }
        if anchor {
            break;
        }
    }
    if src < s.len() {
        append_checked(&mut out, &s[src..], aux_cap)?;
    }

    Ok(MultiValue::from_vec(vec![
        Value::String(lua.create_string(&out)?),
        Value::Integer(count as mlua::Integer),
    ]))
}

pub(crate) fn install_pattern_funcs(
    lua: &Lua,
    string_tbl: &Table,
    timeout: &Arc<TimeoutState>,
    aux_cap: usize,
) -> mlua::Result<()> {
    let st = Arc::clone(timeout);
    string_tbl.raw_set(
        "find",
        lua.create_function(move |lua_cb, args: MultiValue| {
            str_find_aux(lua_cb, args, true, &st, aux_cap)
        })?,
    )?;

    let st = Arc::clone(timeout);
    string_tbl.raw_set(
        "match",
        lua.create_function(move |lua_cb, args: MultiValue| {
            str_find_aux(lua_cb, args, false, &st, aux_cap)
        })?,
    )?;

    let st = Arc::clone(timeout);
    string_tbl.raw_set(
        "gmatch",
        lua.create_function(move |lua_cb, args: MultiValue| {
            str_gmatch(lua_cb, args, &st, aux_cap)
        })?,
    )?;

    let st = Arc::clone(timeout);
    string_tbl.raw_set(
        "gsub",
        lua.create_function(move |lua_cb, args: MultiValue| str_gsub(lua_cb, args, &st, aux_cap))?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mlua::{LuaOptions, StdLib};
    use std::sync::atomic::{AtomicBool, AtomicU64};
    use std::time::Instant;

    fn test_timeout(limit_ms: u64) -> Arc<TimeoutState> {
        let start = Instant::now();
        let deadline_ns = if limit_ms > 0 {
            limit_ms.saturating_mul(1_000_000)
        } else {
            u64::MAX
        };
        Arc::new(TimeoutState {
            start,
            deadline_ns: AtomicU64::new(deadline_ns),
            limit_ms: AtomicU64::new(limit_ms),
            timed_out: AtomicBool::new(false),
        })
    }

    fn setup_lua(limit_ms: u64, aux_cap: usize) -> Lua {
        let lua = Lua::new_with(
            StdLib::TABLE | StdLib::STRING | StdLib::MATH,
            LuaOptions::default(),
        )
        .unwrap();
        let st_tbl: Table = lua.globals().get("string").unwrap();
        install_pattern_funcs(&lua, &st_tbl, &test_timeout(limit_ms), aux_cap).unwrap();
        lua
    }

    #[test]
    fn classes_sets_quantifiers_captures_and_positions() {
        let lua = setup_lua(0, 1024 * 1024);

        let (s, e, cap): (i64, i64, String) = lua
            .load(r#"return string.find("user:42-ok", "^(%a+):%d+")"#)
            .eval()
            .unwrap();
        assert_eq!((s, e, cap), (1, 7, "user".to_string()));

        // Negative init, plain find, non-greedy `-`, and position capture `()`.
        let (s2, e2): (i64, i64) = lua
            .load(r#"return string.find("a.b.c", ".", -3, true)"#)
            .eval()
            .unwrap();
        assert_eq!((s2, e2), (4, 4));

        let (p1, body, p2): (i64, String, i64) = lua
            .load(r#"return string.match("/*hi*//*yo*/", "/%*()(.-)()%*/")"#)
            .eval()
            .unwrap();
        assert_eq!((p1, body, p2), (3, "hi".to_string(), 5));

        // Character ranges and negated sets.
        let m: String = lua
            .load(r#"return string.match("99abc_12", "[^0-9]+")"#)
            .eval()
            .unwrap();
        assert_eq!(m, "abc_");

        // %z NUL class and %1 backreference.
        let nul_len: i64 = lua
            .load(r#"return #string.match("a\0b", "a%zb")"#)
            .eval()
            .unwrap();
        assert_eq!(nul_len, 3);

        let quote: String = lua
            .load(r#"return string.match([[say 'hello']], "(['\"])(.-)%1")"#)
            .eval()
            .unwrap();
        assert_eq!(quote, "'");
    }

    #[test]
    fn balanced_frontier_gmatch_and_gsub_variants() {
        let lua = setup_lua(0, 1024 * 1024);

        // %bxy balanced.
        let bal: String = lua
            .load(r#"return string.match("x(a(b)c)y", "%b()")"#)
            .eval()
            .unwrap();
        assert_eq!(bal, "(a(b)c)");

        // %f[set] frontier.
        let front: String = lua
            .load(r#"return string.gsub("the anthem is theme", "%f[%a]the%f[%A]", "THE")"#)
            .eval()
            .unwrap();
        assert_eq!(front, "THE anthem is theme");

        // gmatch including empty match non-infinite progress.
        let joined: String = lua
            .load(
                r#"
                local t = {}
                for w in string.gmatch("key=val, a=1", "(%w+)=(%w+)") do
                    t[#t + 1] = w
                end
                return table.concat(t, ",")
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(joined, "key,a");

        let empty_cnt: i64 = lua
            .load(
                r#"
                local n = 0
                for _ in string.gmatch("ab", "") do n = n + 1 end
                return n
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(empty_cnt, 3);

        // gsub with string (%0/%1/%%), table, and function.
        let (r_str, c_str): (String, i64) = lua
            .load(r#"return string.gsub("a=1 b=2", "(%w+)=(%d+)", "%1:%2%%")"#)
            .eval()
            .unwrap();
        assert_eq!((r_str, c_str), ("a:1% b:2%".to_string(), 2));

        let r_tbl: String = lua
            .load(r#"return string.gsub("$a-$b-$c", "%$(%w+)", {a="1", b="2"})"#)
            .eval()
            .unwrap();
        assert_eq!(r_tbl, "1-2-$c");

        let r_fn: String = lua
            .load(r#"return string.gsub("x1y2", "(%d)", function(d) return tostring(tonumber(d)*10) end)"#)
            .eval()
            .unwrap();
        assert_eq!(r_fn, "x10y20");
    }

    #[test]
    fn pathological_backtracking_aborts_on_step_budget_and_deadline() {
        // Step budget abort even when deadline is disabled (0 ms).
        let lua_steps = setup_lua(0, 1024 * 1024);
        let err = lua_steps
            .load(r#"return string.find(string.rep("a", 40), "a*a*a*a*a*a*a*a*c")"#)
            .eval::<Value>()
            .unwrap_err();
        assert!(
            err.to_string().contains("step limit"),
            "expected step limit error, got: {err}"
        );

        // Deadline abort under tight lua-time-limit.
        let lua_deadline = setup_lua(1, 1024 * 1024);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let err2 = lua_deadline
            .load(r#"return string.match("abc", "%a+")"#)
            .eval::<Value>()
            .unwrap_err();
        assert!(
            err2.to_string().contains("lua-time-limit"),
            "expected deadline error, got: {err2}"
        );

        // Output aux cap in gsub.
        let lua_cap = setup_lua(0, 64);
        let err3 = lua_cap
            .load(r#"return string.gsub("aaaaaaaaaa", "a", "bbbbbbbbbb")"#)
            .eval::<Value>()
            .unwrap_err();
        assert!(
            err3.to_string().contains("exceeds maximum allowed size"),
            "expected aux cap error, got: {err3}"
        );
    }
}
