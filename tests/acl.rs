mod common;

use common::{TestServer, array_items};
use crabcache::acl::sha256_hex;

fn bulk_text(reply: &[u8]) -> &str {
    assert_eq!(
        reply[0],
        b'$',
        "expected bulk string, got: {}",
        String::from_utf8_lossy(reply)
    );
    let hdr_end = reply.windows(2).position(|w| w == b"\r\n").unwrap();
    let len: usize = std::str::from_utf8(&reply[1..hdr_end])
        .unwrap()
        .parse()
        .unwrap();
    let start = hdr_end + 2;
    std::str::from_utf8(&reply[start..start + len]).unwrap()
}

fn assert_noperm(reply: &[u8], expected_substr: &str) {
    let text = String::from_utf8_lossy(reply);
    assert!(
        text.starts_with("-NOPERM"),
        "expected -NOPERM, got: {text:?}"
    );
    assert!(
        text.contains(expected_substr),
        "expected {expected_substr:?} in {text:?}"
    );
}

#[test]
fn requirepass_retro_compat_and_whoami() {
    let srv = TestServer::start(&["--requirepass", "s3cret"]);
    let mut raw = srv.raw();

    assert_eq!(
        raw.cmd(&[b"GET", b"k"]),
        b"-NOAUTH Authentication required.\r\n"
    );
    assert_eq!(
        raw.cmd(&[b"ACL", b"WHOAMI"]),
        b"-NOAUTH Authentication required.\r\n"
    );
    assert_eq!(
        raw.cmd(&[b"AUTH", b"wrong"]),
        b"-WRONGPASS invalid username-password pair or user is disabled.\r\n"
    );
    assert_eq!(
        raw.cmd(&[b"AUTH", b"default", b"wrong"]),
        b"-WRONGPASS invalid username-password pair or user is disabled.\r\n"
    );

    assert_eq!(raw.cmd(&[b"AUTH", b"s3cret"]), b"+OK\r\n");
    assert_eq!(bulk_text(&raw.cmd(&[b"ACL", b"WHOAMI"])), "default");
    assert_eq!(raw.cmd(&[b"SET", b"k", b"v"]), b"+OK\r\n");
    assert_eq!(bulk_text(&raw.cmd(&[b"GET", b"k"])), "v");

    // RESET drops authentication back to unauthenticated when default has a password.
    assert_eq!(raw.cmd(&[b"RESET"]), b"+RESET\r\n");
    assert_eq!(
        raw.cmd(&[b"GET", b"k"]),
        b"-NOAUTH Authentication required.\r\n"
    );

    // HELLO 3 AUTH default s3cret also authenticates.
    let hello = raw.cmd(&[b"HELLO", b"3", b"AUTH", b"default", b"s3cret"]);
    assert!(
        hello.starts_with(b"%"),
        "expected RESP3 map, got: {}",
        String::from_utf8_lossy(&hello)
    );
    assert_eq!(bulk_text(&raw.cmd(&[b"ACL", b"WHOAMI"])), "default");
}

#[test]
fn multi_tenant_acls_commands_keys_and_inspection() {
    let srv = TestServer::start(&[]);
    let mut admin = srv.raw();

    // Without --requirepass, default starts authenticated and AUTH <pwd> errors as in Redis.
    assert_eq!(bulk_text(&admin.cmd(&[b"ACL", b"WHOAMI"])), "default");
    assert!(
        admin
            .cmd(&[b"AUTH", b"anything"])
            .starts_with(b"-ERR AUTH <password> called without any password configured")
    );

    // Create tenant_a and readonly users.
    assert_eq!(
        admin.cmd(&[
            b"ACL",
            b"SETUSER",
            b"tenant_a",
            b"on",
            b">passA",
            b"~tenant_a:*",
            b"+@read",
            b"+@write",
            b"-flushall",
        ]),
        b"+OK\r\n"
    );
    assert_eq!(
        admin.cmd(&[
            b"ACL",
            b"SETUSER",
            b"readonly",
            b"on",
            b">passR",
            b"~*",
            b"+@read",
            b"-@write",
        ]),
        b"+OK\r\n"
    );
    assert_eq!(
        admin.cmd(&[
            b"ACL",
            b"SETUSER",
            b"disabled_u",
            b"off",
            b">passD",
            b"~*",
            b"+@all",
        ]),
        b"+OK\r\n"
    );

    // Validate AUTH failure cases.
    let mut bad = srv.raw();
    assert_eq!(
        bad.cmd(&[b"AUTH", b"tenant_a", b"wrong"]),
        b"-WRONGPASS invalid username-password pair or user is disabled.\r\n"
    );
    assert_eq!(
        bad.cmd(&[b"AUTH", b"unknown_user", b"pass"]),
        b"-WRONGPASS invalid username-password pair or user is disabled.\r\n"
    );
    assert_eq!(
        bad.cmd(&[b"AUTH", b"disabled_u", b"passD"]),
        b"-WRONGPASS invalid username-password pair or user is disabled.\r\n"
    );

    // Validate tenant_a via AUTH.
    let mut ca = srv.raw();
    assert_eq!(ca.cmd(&[b"AUTH", b"tenant_a", b"passA"]), b"+OK\r\n");
    assert_eq!(bulk_text(&ca.cmd(&[b"ACL", b"WHOAMI"])), "tenant_a");

    // tenant_a can read and write keys matching tenant_a:*.
    assert_eq!(ca.cmd(&[b"SET", b"tenant_a:k1", b"val1"]), b"+OK\r\n");
    assert_eq!(bulk_text(&ca.cmd(&[b"GET", b"tenant_a:k1"])), "val1");
    assert_eq!(
        ca.cmd(&[b"HSET", b"tenant_a:hash", b"f1", b"v1"]),
        b":1\r\n"
    );
    assert_eq!(
        bulk_text(&ca.cmd(&[b"HGET", b"tenant_a:hash", b"f1"])),
        "v1"
    );
    assert_eq!(ca.cmd(&[b"LPUSH", b"tenant_a:list", b"item"]), b":1\r\n");
    assert_eq!(ca.cmd(&[b"SADD", b"tenant_a:set", b"m1"]), b":1\r\n");
    assert_eq!(ca.cmd(&[b"ZADD", b"tenant_a:zset", b"1", b"z1"]), b":1\r\n");
    assert!(
        ca.cmd(&[b"XADD", b"tenant_a:stream", b"*", b"f", b"v"])
            .starts_with(b"$")
    );
    assert_eq!(
        ca.cmd(&[b"MSET", b"tenant_a:m1", b"1", b"tenant_a:m2", b"2"]),
        b"+OK\r\n"
    );
    assert_eq!(
        ca.cmd(&[b"RENAME", b"tenant_a:m1", b"tenant_a:m1_renamed"]),
        b"+OK\r\n"
    );

    // tenant_a is denied on tenant_b:* keys (including multi-key & RENAME dest).
    assert_noperm(
        &ca.cmd(&[b"SET", b"tenant_b:k1", b"val"]),
        "one of the keys",
    );
    assert_noperm(&ca.cmd(&[b"GET", b"tenant_b:k1"]), "one of the keys");
    assert_noperm(
        &ca.cmd(&[b"MGET", b"tenant_a:k1", b"tenant_b:k1"]),
        "one of the keys",
    );
    assert_noperm(
        &ca.cmd(&[b"RENAME", b"tenant_a:k1", b"tenant_b:k1"]),
        "one of the keys",
    );

    // tenant_a is denied on FLUSHALL and admin commands.
    assert_noperm(&ca.cmd(&[b"FLUSHALL"]), "run the 'flushall' command");
    assert_noperm(&ca.cmd(&[b"ACL", b"LIST"]), "run the 'acl' command");
    assert_noperm(
        &ca.cmd(&[b"CONFIG", b"GET", b"*"]),
        "run the 'config' command",
    );

    // MULTI/EXEC also enforces ACLs for tenant_a.
    assert_eq!(ca.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_noperm(&ca.cmd(&[b"SET", b"tenant_b:tx", b"1"]), "one of the keys");
    assert!(ca.cmd(&[b"EXEC"]).starts_with(b"-EXECABORT"));

    // Validate readonly via HELLO 3 AUTH.
    let mut cr = srv.raw();
    let hello_r = cr.cmd(&[b"HELLO", b"3", b"AUTH", b"readonly", b"passR"]);
    assert!(hello_r.starts_with(b"%"));
    assert_eq!(bulk_text(&cr.cmd(&[b"ACL", b"WHOAMI"])), "readonly");

    // readonly can read any key.
    assert_eq!(bulk_text(&cr.cmd(&[b"GET", b"tenant_a:k1"])), "val1");
    assert_eq!(
        bulk_text(&cr.cmd(&[b"HGET", b"tenant_a:hash", b"f1"])),
        "v1"
    );
    assert_eq!(
        array_items(&cr.cmd(&[b"LRANGE", b"tenant_a:list", b"0", b"-1"])).len(),
        1
    );
    assert_eq!(
        array_items(&cr.cmd(&[b"XRANGE", b"tenant_a:stream", b"-", b"+"])).len(),
        1
    );

    // readonly is denied on all write commands.
    assert_noperm(
        &cr.cmd(&[b"SET", b"tenant_a:k1", b"x"]),
        "run the 'set' command",
    );
    assert_noperm(&cr.cmd(&[b"DEL", b"tenant_a:k1"]), "run the 'del' command");
    assert_noperm(
        &cr.cmd(&[b"LPUSH", b"tenant_a:list", b"x"]),
        "run the 'lpush' command",
    );
    assert_noperm(
        &cr.cmd(&[b"HSET", b"tenant_a:hash", b"f2", b"v2"]),
        "run the 'hset' command",
    );
    assert_noperm(
        &cr.cmd(&[b"XADD", b"tenant_a:stream", b"*", b"a", b"b"]),
        "run the 'xadd' command",
    );

    // Verify ACL LIST never exposes plaintext passwords.
    let list_items: Vec<String> = array_items(&admin.cmd(&[b"ACL", b"LIST"]))
        .into_iter()
        .map(|it| bulk_text(&it).to_string())
        .collect();
    assert_eq!(list_items.len(), 4);
    let joined = list_items.join("\n");
    assert!(
        !joined.contains("passA"),
        "plaintext leak in ACL LIST: {joined}"
    );
    assert!(
        !joined.contains("passR"),
        "plaintext leak in ACL LIST: {joined}"
    );
    assert!(
        !joined.contains("passD"),
        "plaintext leak in ACL LIST: {joined}"
    );
    let expected_hash_a = format!("#{}", sha256_hex(b"passA"));
    assert!(
        joined.contains(&expected_hash_a),
        "expected sha256 hash in ACL LIST: {joined}"
    );

    // Verify ACL USERS.
    let users: Vec<String> = array_items(&admin.cmd(&[b"ACL", b"USERS"]))
        .into_iter()
        .map(|it| bulk_text(&it).to_string())
        .collect();
    assert_eq!(users, vec!["default", "disabled_u", "readonly", "tenant_a"]);

    // Verify ACL GETUSER.
    let getuser_raw = admin.cmd(&[b"ACL", b"GETUSER", b"tenant_a"]);
    let getuser_str = String::from_utf8_lossy(&getuser_raw);
    assert!(!getuser_str.contains("passA"));
    assert!(getuser_str.contains(&sha256_hex(b"passA")));
    assert!(getuser_str.contains("~tenant_a:*"));
    assert!(getuser_str.contains("-flushall"));
    assert_eq!(admin.cmd(&[b"ACL", b"GETUSER", b"nonexistent"]), b"$-1\r\n");

    // Verify ACL CAT.
    let cats: Vec<String> = array_items(&admin.cmd(&[b"ACL", b"CAT"]))
        .into_iter()
        .map(|it| bulk_text(&it).to_string())
        .collect();
    assert!(cats.contains(&"read".to_string()));
    assert!(cats.contains(&"write".to_string()));
    assert!(cats.contains(&"zset".to_string()));
    let string_cmds: Vec<String> = array_items(&admin.cmd(&[b"ACL", b"CAT", b"string"]))
        .into_iter()
        .map(|it| bulk_text(&it).to_string())
        .collect();
    assert!(string_cmds.contains(&"get".to_string()));
    assert!(string_cmds.contains(&"set".to_string()));
    assert!(
        admin
            .cmd(&[b"ACL", b"CAT", b"unknowncat"])
            .starts_with(b"-ERR Unknown category")
    );

    // Verify password rotation (<pass / >pass) and ACL DELUSER (blocking default).
    assert_eq!(
        admin.cmd(&[b"ACL", b"SETUSER", b"tenant_a", b"<passA", b">passA2"]),
        b"+OK\r\n"
    );
    let mut ca2 = srv.raw();
    assert_eq!(
        ca2.cmd(&[b"AUTH", b"tenant_a", b"passA"]),
        b"-WRONGPASS invalid username-password pair or user is disabled.\r\n"
    );
    assert_eq!(ca2.cmd(&[b"AUTH", b"tenant_a", b"passA2"]), b"+OK\r\n");

    assert_eq!(
        admin.cmd(&[b"ACL", b"DELUSER", b"default"]),
        b"-ERR The 'default' user cannot be removed\r\n"
    );
    assert_eq!(
        admin.cmd(&[b"ACL", b"DELUSER", b"disabled_u", b"missing_u"]),
        b":1\r\n"
    );
    assert_eq!(admin.cmd(&[b"ACL", b"DELUSER", b"disabled_u"]), b":0\r\n");
}

#[test]
fn multi_tenant_acl_with_prefix_quota_isolation() {
    let srv = TestServer::start(&[]);
    let mut admin = srv.raw();

    // Configure per-tenant ACLs and per-prefix memory quotas.
    assert_eq!(
        admin.cmd(&[
            b"ACL",
            b"SETUSER",
            b"tenant_a",
            b"on",
            b">passA",
            b"~tenant_a:*",
            b"+@read",
            b"+@write",
        ]),
        b"+OK\r\n"
    );
    assert_eq!(
        admin.cmd(&[
            b"ACL",
            b"SETUSER",
            b"tenant_b",
            b"on",
            b">passB",
            b"~tenant_b:*",
            b"+@read",
            b"+@write",
        ]),
        b"+OK\r\n"
    );
    assert_eq!(
        admin.cmd(&[
            b"PREFIX.CONFIG",
            b"SET",
            b"tenant_a:",
            b"maxmemory",
            b"8kb",
            b"policy",
            b"allkeys-lru",
        ]),
        b"+OK\r\n"
    );
    assert_eq!(
        admin.cmd(&[
            b"PREFIX.CONFIG",
            b"SET",
            b"tenant_b:",
            b"maxmemory",
            b"64kb",
            b"policy",
            b"noeviction",
        ]),
        b"+OK\r\n"
    );

    // tenant_b writes keys that must stay completely isolated from tenant_a's quota and ACL.
    let mut cb = srv.raw();
    assert_eq!(cb.cmd(&[b"AUTH", b"tenant_b", b"passB"]), b"+OK\r\n");
    for i in 0..10 {
        let key = format!("tenant_b:k{i}");
        assert_eq!(cb.cmd(&[b"SET", key.as_bytes(), b"keep_me"]), b"+OK\r\n");
    }

    // tenant_a writes > 8kb, triggering LRU eviction only within tenant_a:.
    let mut ca = srv.raw();
    assert_eq!(ca.cmd(&[b"AUTH", b"tenant_a", b"passA"]), b"+OK\r\n");
    let big_val = vec![b'x'; 1024];
    for i in 0..20 {
        let key = format!("tenant_a:k{i}");
        assert_eq!(ca.cmd(&[b"SET", key.as_bytes(), &big_val]), b"+OK\r\n");
    }

    // tenant_a cannot touch tenant_b:* or PREFIX.CONFIG.
    assert_noperm(&ca.cmd(&[b"GET", b"tenant_b:k0"]), "one of the keys");
    assert_noperm(
        &ca.cmd(&[b"PREFIX.CONFIG", b"GET", b"tenant_a:"]),
        "run the 'prefix.config' command",
    );

    // tenant_a prefix info shows eviction occurred under its 8kb quota, while tenant_b keys remain intact.
    let info_a = String::from_utf8_lossy(&admin.cmd(&[b"PREFIX.INFO", b"tenant_a:"])).into_owned();
    assert!(info_a.contains("maxmemory=8192"), "{info_a}");
    let evicted_a: u64 = info_a
        .split(',')
        .find_map(|p| p.strip_prefix("evicted="))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    assert!(evicted_a > 0, "expected tenant_a evictions, got: {info_a}");

    for i in 0..10 {
        let key = format!("tenant_b:k{i}");
        assert_eq!(bulk_text(&cb.cmd(&[b"GET", key.as_bytes()])), "keep_me");
    }
}

#[test]
fn keys_scan_randomkey_filter_by_acl_key_pattern() {
    let srv = TestServer::start(&[]);
    let mut admin = srv.raw();

    assert_eq!(admin.cmd(&[b"SET", b"pub:1", b"v1"]), b"+OK\r\n");
    assert_eq!(admin.cmd(&[b"SET", b"pub:2", b"v2"]), b"+OK\r\n");
    assert_eq!(admin.cmd(&[b"SET", b"secret:1", b"s1"]), b"+OK\r\n");
    assert_eq!(admin.cmd(&[b"SET", b"secret:2", b"s2"]), b"+OK\r\n");

    assert_eq!(
        admin.cmd(&[
            b"ACL",
            b"SETUSER",
            b"pub_reader",
            b"on",
            b">pubpass",
            b"~pub:*",
            b"+keys",
            b"+scan",
            b"+randomkey",
            b"+get",
        ]),
        b"+OK\r\n"
    );

    let mut cu = srv.raw();
    assert_eq!(cu.cmd(&[b"AUTH", b"pub_reader", b"pubpass"]), b"+OK\r\n");

    // KEYS * must only return pub:* keys.
    let mut keys_got: Vec<String> = array_items(&cu.cmd(&[b"KEYS", b"*"]))
        .into_iter()
        .map(|it| bulk_text(&it).to_string())
        .collect();
    keys_got.sort();
    assert_eq!(keys_got, vec!["pub:1", "pub:2"]);

    // SCAN 0 COUNT 100 must only return pub:* keys.
    let scan_resp =
        String::from_utf8_lossy(&cu.cmd(&[b"SCAN", b"0", b"COUNT", b"100"])).into_owned();
    assert!(
        scan_resp.contains("pub:1") && scan_resp.contains("pub:2"),
        "{scan_resp}"
    );
    assert!(!scan_resp.contains("secret:"), "{scan_resp}");

    // RANDOMKEY must never return secret:* keys.
    for _ in 0..20 {
        let rk = cu.cmd(&[b"RANDOMKEY"]);
        let rk_text = bulk_text(&rk);
        assert!(rk_text.starts_with("pub:"), "leaked key {rk_text:?}");
    }

    // User with no matching keys gets Null on RANDOMKEY.
    assert_eq!(
        admin.cmd(&[
            b"ACL",
            b"SETUSER",
            b"empty_reader",
            b"on",
            b">emptypass",
            b"~none:*",
            b"+randomkey",
        ]),
        b"+OK\r\n"
    );
    let mut ce = srv.raw();
    assert_eq!(
        ce.cmd(&[b"AUTH", b"empty_reader", b"emptypass"]),
        b"+OK\r\n"
    );
    assert_eq!(ce.cmd(&[b"RANDOMKEY"]), b"$-1\r\n");
}

#[test]
fn auth_failure_throttling_and_disconnect_after_ten_attempts() {
    let srv = TestServer::start(&["--requirepass", "topsecret"]);
    let mut c = srv.raw();

    // Verify progressive delay + WRONGPASS on repeated failures, and disconnect on 10th attempt.
    let start = std::time::Instant::now();
    for attempt in 1..=10 {
        let reply = c.cmd(&[b"AUTH", b"wrong"]);
        let text = String::from_utf8_lossy(&reply);
        assert!(
            text.starts_with("-WRONGPASS"),
            "attempt {attempt}: expected -WRONGPASS, got {text:?}"
        );
    }
    // Failures 1..=9 incur progressive delays before the next request: 50+100+150+200+250*5 = 1750ms.
    assert!(
        start.elapsed() >= std::time::Duration::from_millis(800),
        "expected progressive auth delay, elapsed {:?}",
        start.elapsed()
    );
    assert!(
        c.is_closed(),
        "server must close connection after 10 consecutive AUTH failures"
    );

    // Valid auth resets failure counter on a fresh connection.
    let mut c2 = srv.raw();
    for _ in 0..3 {
        let reply = c2.cmd(&[b"AUTH", b"wrong"]);
        assert!(reply.starts_with(b"-WRONGPASS"));
    }
    assert_eq!(c2.cmd(&[b"AUTH", b"topsecret"]), b"+OK\r\n");
    assert_eq!(c2.cmd(&[b"PING"]), b"+PONG\r\n");
}

#[test]
fn acl_deluser_disconnects_live_pubsub_subscriber() {
    let srv = TestServer::start(&["--requirepass", "root"]);
    let mut admin = srv.raw();
    assert_eq!(admin.cmd(&[b"AUTH", b"root"]), b"+OK\r\n");

    assert_eq!(
        admin.cmd(&[
            b"ACL",
            b"SETUSER",
            b"sub_u",
            b"on",
            b">subpass",
            b"&events:*",
            b"+subscribe",
            b"+psubscribe",
        ]),
        b"+OK\r\n"
    );

    let mut sub = srv.raw();
    assert_eq!(sub.cmd(&[b"AUTH", b"sub_u", b"subpass"]), b"+OK\r\n");
    let sub_ack = sub.cmd(&[b"SUBSCRIBE", b"events:news"]);
    assert!(sub_ack.starts_with(b"*3\r\n"), "{sub_ack:?}");

    assert_eq!(admin.cmd(&[b"ACL", b"DELUSER", b"sub_u"]), b":1\r\n");
    assert!(
        sub.is_closed(),
        "live pub/sub subscriber must be disconnected after ACL DELUSER"
    );
    assert_eq!(admin.cmd(&[b"PUBLISH", b"events:news", b"msg"]), b":0\r\n");
}
