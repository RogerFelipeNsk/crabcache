//! Lua scripting commands: EVAL, EVALSHA, EVAL_RO, EVALSHA_RO, SCRIPT.

use super::Ctx;
use crate::lua::{EvalArgs, parse_sha1_hex};
use crate::protocol::{Args, reply};
use crate::util::{eq_ic, parse_i64};

const STACK_EVAL_SLICE: usize = 8;

fn with_eval_args(
    c: &mut Ctx,
    args: &Args,
    read_only: bool,
    f: impl FnOnce(&mut Ctx, EvalArgs<'_>),
) {
    let Some(numkeys) = parse_i64(args.get(2)) else {
        reply::not_integer(c.out);
        return;
    };
    if numkeys < 0 {
        reply::error(c.out, "ERR Number of keys can't be negative");
        return;
    }
    let numkeys = numkeys as usize;
    if numkeys > args.len() - 3 {
        reply::error(
            c.out,
            "ERR Number of keys can't be greater than number of args",
        );
        return;
    }
    let numargv = args.len() - 3 - numkeys;
    if numkeys <= STACK_EVAL_SLICE && numargv <= STACK_EVAL_SLICE {
        let mut keys = [b"".as_slice(); STACK_EVAL_SLICE];
        let mut argv = [b"".as_slice(); STACK_EVAL_SLICE];
        for (dst, i) in keys[..numkeys].iter_mut().zip(3..3 + numkeys) {
            *dst = args.get(i);
        }
        for (dst, i) in argv[..numargv].iter_mut().zip(3 + numkeys..args.len()) {
            *dst = args.get(i);
        }
        f(
            c,
            EvalArgs {
                keys: &keys[..numkeys],
                argv: &argv[..numargv],
                read_only,
            },
        );
    } else {
        let keys: Vec<&[u8]> = (3..3 + numkeys).map(|i| args.get(i)).collect();
        let argv: Vec<&[u8]> = (3 + numkeys..args.len()).map(|i| args.get(i)).collect();
        f(
            c,
            EvalArgs {
                keys: &keys,
                argv: &argv,
                read_only,
            },
        );
    }
}

fn eval_impl(c: &mut Ctx, args: &Args, read_only: bool) {
    let script = args.get(1);
    with_eval_args(c, args, read_only, |c, eval_args| {
        c.shared.lua.eval(c, script, eval_args);
    });
}

fn evalsha_impl(c: &mut Ctx, args: &Args, read_only: bool) {
    let sha_arg = args.get(1);
    with_eval_args(c, args, read_only, |c, eval_args| {
        let Some(sha1) = parse_sha1_hex(sha_arg) else {
            return reply::error(c.out, "NOSCRIPT No matching script. Please use EVAL.");
        };
        c.shared.lua.eval_sha1(c, sha1, eval_args);
    });
}

pub fn eval(c: &mut Ctx, args: &Args) {
    eval_impl(c, args, false);
}

pub fn eval_ro(c: &mut Ctx, args: &Args) {
    eval_impl(c, args, true);
}

pub fn evalsha(c: &mut Ctx, args: &Args) {
    evalsha_impl(c, args, false);
}

pub fn evalsha_ro(c: &mut Ctx, args: &Args) {
    evalsha_impl(c, args, true);
}

pub fn script(c: &mut Ctx, args: &Args) {
    let sub = args.get(1).to_ascii_uppercase();
    match sub.as_slice() {
        b"LOAD" if args.len() == 3 => match c.shared.lua.load_script(args.get(2)) {
            Ok(hex) => reply::bulk(c.out, hex.as_bytes()),
            Err(msg) => reply::error(c.out, &msg),
        },
        b"EXISTS" if args.len() >= 3 => {
            reply::array(c.out, args.len() - 2);
            for sha_arg in args.iter().skip(2) {
                let exists =
                    parse_sha1_hex(sha_arg).is_some_and(|sha1| c.shared.lua.cache.exists(&sha1));
                reply::int(c.out, i64::from(exists));
            }
        }
        b"FLUSH" if args.len() == 2 => {
            c.shared.lua.cache.flush();
            reply::ok(c.out);
        }
        b"FLUSH" if args.len() == 3 => {
            if eq_ic(args.get(2), "ASYNC") || eq_ic(args.get(2), "SYNC") {
                c.shared.lua.cache.flush();
                reply::ok(c.out);
            } else {
                reply::error(c.out, "ERR SCRIPT FLUSH only support SYNC|ASYNC option");
            }
        }
        b"HELP" if args.len() == 2 => {
            const LINES: &[&[u8]] = &[
                b"SCRIPT <subcommand> [<arg> [value] ...]. Subcommands are:",
                b"EXISTS <sha1> [<sha1> ...] -- Return information about the existence of the scripts in the script cache.",
                b"FLUSH [ASYNC|SYNC] -- Flush the Lua scripts cache.",
                b"LOAD <script> -- Load a script into the scripts cache without executing it.",
            ];
            reply::array(c.out, LINES.len());
            for line in LINES {
                reply::bulk(c.out, line);
            }
        }
        _ => reply::error(
            c.out,
            &format!(
                "ERR Unknown subcommand or wrong number of arguments for '{}'. Try SCRIPT HELP.",
                String::from_utf8_lossy(args.get(1))
            ),
        ),
    }
}
