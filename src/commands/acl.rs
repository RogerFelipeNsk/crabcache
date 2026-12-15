//! ACL management commands: WHOAMI, LIST, USERS, GETUSER, SETUSER, DELUSER, CAT, HELP.

use super::Ctx;
use crate::acl::{ALL_COMMANDS_MASK, CATEGORIES, category_bit_by_name, category_commands};
use crate::protocol::{Args, reply};

pub fn acl(c: &mut Ctx, args: &Args) {
    let sub = args.get(1).to_ascii_uppercase();
    match (sub.as_slice(), args.len()) {
        (b"WHOAMI", 2) => reply::bulk(c.out, c.session.username.as_bytes()),
        (b"LIST", 2) => {
            let entries = c.shared.acl.list_users();
            reply::array(c.out, entries.len());
            for entry in entries {
                reply::bulk(c.out, entry.as_bytes());
            }
        }
        (b"USERS", 2) => {
            let names = c.shared.acl.usernames();
            reply::array(c.out, names.len());
            for name in names {
                reply::bulk(c.out, name.as_bytes());
            }
        }
        (b"GETUSER", 3) => getuser(c, args),
        (b"SETUSER", n) if n >= 3 => setuser(c, args),
        (b"DELUSER", n) if n >= 3 => deluser(c, args),
        (b"CAT", 2) => {
            reply::array(c.out, CATEGORIES.len());
            for &(cat_name, _) in CATEGORIES {
                reply::bulk(c.out, cat_name.as_bytes());
            }
        }
        (b"CAT", 3) => {
            let cat_name = String::from_utf8_lossy(args.get(2));
            let Some(bit) = category_bit_by_name(&cat_name) else {
                return reply::error(c.out, &format!("ERR Unknown category '{cat_name}'"));
            };
            let cmds = category_commands(bit);
            reply::array(c.out, cmds.len());
            for cmd in cmds {
                reply::bulk(c.out, cmd.as_bytes());
            }
        }
        (b"HELP", 2) => {
            const LINES: &[&[u8]] = &[
                b"ACL <subcommand> [<arg> [value] ...]. Subcommands are:",
                b"CAT [<category>] -- List all categories or commands inside a category.",
                b"DELUSER <username> [<username> ...] -- Delete a list of users.",
                b"GETUSER <username> -- Get the user's details.",
                b"LIST -- Show user details in config file format.",
                b"SETUSER <username> [attribs ...] -- Create or modify a user.",
                b"USERS -- List all the registered usernames.",
                b"WHOAMI -- Return the current connection username.",
            ];
            reply::array(c.out, LINES.len());
            for line in LINES {
                reply::bulk(c.out, line);
            }
        }
        _ => reply::error(
            c.out,
            &format!(
                "ERR unknown subcommand or wrong number of arguments for 'acl|{}'. Try ACL HELP.",
                String::from_utf8_lossy(args.get(1)).to_ascii_lowercase()
            ),
        ),
    }
}

fn getuser(c: &mut Ctx, args: &Args) {
    let Ok(uname) = std::str::from_utf8(args.get(2)) else {
        return reply::null(c.out, c.session.resp3);
    };
    let Some(user) = c.shared.acl.get_user(uname) else {
        return reply::null(c.out, c.session.resp3);
    };

    let mut flags: Vec<&'static str> = vec![if user.enabled { "on" } else { "off" }];
    if user.nopass {
        flags.push("nopass");
    }
    if user.all_keys {
        flags.push("allkeys");
    }
    if user.cmd_mask == ALL_COMMANDS_MASK {
        flags.push("allcommands");
    }
    if user.all_channels {
        flags.push("allchannels");
    }

    reply::map(c.out, 5, c.session.resp3);

    reply::bulk(c.out, b"flags");
    reply::array(c.out, flags.len());
    for f in flags {
        reply::bulk(c.out, f.as_bytes());
    }

    reply::bulk(c.out, b"passwords");
    reply::array(c.out, user.passwords.len());
    for pwd_hash in &user.passwords {
        reply::bulk(c.out, pwd_hash.as_bytes());
    }

    reply::bulk(c.out, b"commands");
    reply::bulk(c.out, user.format_commands().as_bytes());

    reply::bulk(c.out, b"keys");
    reply::bulk(c.out, user.format_keys().as_bytes());

    reply::bulk(c.out, b"channels");
    reply::bulk(c.out, user.format_channels().as_bytes());
}

fn setuser(c: &mut Ctx, args: &Args) {
    let Ok(uname) = std::str::from_utf8(args.get(2)) else {
        return reply::error(c.out, "ERR Invalid UTF-8 in username");
    };
    let mut rules = Vec::with_capacity(args.len().saturating_sub(3));
    for raw in args.iter().skip(3) {
        let Ok(rule) = std::str::from_utf8(raw) else {
            return reply::error(c.out, "ERR Invalid UTF-8 in ACL rule");
        };
        rules.push(rule);
    }
    match c.shared.acl.set_user(uname, &rules) {
        Ok(()) => reply::ok(c.out),
        Err(msg) => reply::error(c.out, &format!("ERR {msg}")),
    }
}

fn deluser(c: &mut Ctx, args: &Args) {
    let mut names = Vec::with_capacity(args.len().saturating_sub(2));
    for raw in args.iter().skip(2) {
        if let Ok(s) = std::str::from_utf8(raw) {
            names.push(s);
        }
    }
    match c.shared.acl.del_users(&names) {
        Ok(removed) => {
            for name in &names {
                c.shared.pubsub.disconnect_user(name);
            }
            reply::int(c.out, removed as i64)
        }
        Err(msg) => reply::error(c.out, &format!("ERR {msg}")),
    }
}
