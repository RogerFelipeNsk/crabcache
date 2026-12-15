//! Integration tests for Phase 4B: PUB/SUB (RESP2 + RESP3) and optimistic WATCH/UNWATCH.

mod common;

use common::{Raw, TestServer, array_items, reply_len};
use std::collections::HashSet;
use std::thread;
use std::time::{Duration, Instant};

fn encode_cmd(args: &[&[u8]]) -> Vec<u8> {
    Raw::encode(args)
}

fn bulk(s: &[u8]) -> Vec<u8> {
    let mut out = format!("${}\r\n", s.len()).into_bytes();
    out.extend_from_slice(s);
    out.extend_from_slice(b"\r\n");
    out
}

fn parse_frame_items(frame: &[u8], expected_prefix: u8) -> Vec<Vec<u8>> {
    assert_eq!(
        frame[0],
        expected_prefix,
        "unexpected frame prefix {:?} in {}",
        frame[0] as char,
        String::from_utf8_lossy(frame)
    );
    let first = frame.windows(2).position(|w| w == b"\r\n").unwrap() + 2;
    let n: usize = std::str::from_utf8(&frame[1..first - 2])
        .unwrap()
        .parse()
        .unwrap();
    let mut items = Vec::with_capacity(n);
    let mut pos = first;
    for _ in 0..n {
        let len = reply_len(frame, pos).unwrap();
        items.push(frame[pos..pos + len].to_vec());
        pos += len;
    }
    items
}

fn parse_int_reply(reply: &[u8]) -> i64 {
    assert_eq!(
        reply[0],
        b':',
        "not int: {}",
        String::from_utf8_lossy(reply)
    );
    std::str::from_utf8(&reply[1..reply.len() - 2])
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn pubsub_multi_client_channels_patterns_and_introspection() {
    let srv = TestServer::start(&[]);
    let mut sub1 = srv.raw();
    let mut sub2 = srv.raw();
    let mut pubc = srv.raw();

    // sub1 subscribes to two channels at once.
    sub1.send(&encode_cmd(&[b"SUBSCRIBE", b"news", b"sports"]));
    let r1 = sub1.read_reply().unwrap();
    assert_eq!(
        parse_frame_items(&r1, b'*'),
        vec![bulk(b"subscribe"), bulk(b"news"), b":1\r\n".to_vec()]
    );
    let r2 = sub1.read_reply().unwrap();
    assert_eq!(
        parse_frame_items(&r2, b'*'),
        vec![bulk(b"subscribe"), bulk(b"sports"), b":2\r\n".to_vec()]
    );

    // sub2 subscribes to news + glob pattern events:*.
    assert_eq!(
        parse_frame_items(&sub2.cmd(&[b"SUBSCRIBE", b"news"]), b'*'),
        vec![bulk(b"subscribe"), bulk(b"news"), b":1\r\n".to_vec()]
    );
    assert_eq!(
        parse_frame_items(&sub2.cmd(&[b"PSUBSCRIBE", b"events:*"]), b'*'),
        vec![bulk(b"psubscribe"), bulk(b"events:*"), b":2\r\n".to_vec()]
    );

    // PUBSUB CHANNELS / NUMSUB / NUMPAT.
    let all_ch: HashSet<Vec<u8>> = array_items(&pubc.cmd(&[b"PUBSUB", b"CHANNELS"]))
        .into_iter()
        .collect();
    assert_eq!(all_ch, HashSet::from([bulk(b"news"), bulk(b"sports")]));
    assert_eq!(
        array_items(&pubc.cmd(&[b"PUBSUB", b"CHANNELS", b"sp*"])),
        vec![bulk(b"sports")]
    );
    assert_eq!(
        array_items(&pubc.cmd(&[b"PUBSUB", b"NUMSUB", b"news", b"sports", b"empty"])),
        vec![
            bulk(b"news"),
            b":2\r\n".to_vec(),
            bulk(b"sports"),
            b":1\r\n".to_vec(),
            bulk(b"empty"),
            b":0\r\n".to_vec(),
        ]
    );
    assert_eq!(parse_int_reply(&pubc.cmd(&[b"PUBSUB", b"NUMPAT"])), 1);

    // PUBLISH to exact channel with 2 subscribers.
    assert_eq!(
        parse_int_reply(&pubc.cmd(&[b"PUBLISH", b"news", b"hello"])),
        2
    );
    assert_eq!(
        parse_frame_items(&sub1.read_reply().unwrap(), b'*'),
        vec![bulk(b"message"), bulk(b"news"), bulk(b"hello")]
    );
    assert_eq!(
        parse_frame_items(&sub2.read_reply().unwrap(), b'*'),
        vec![bulk(b"message"), bulk(b"news"), bulk(b"hello")]
    );

    // PUBLISH matching pattern only.
    assert_eq!(
        parse_int_reply(&pubc.cmd(&[b"PUBLISH", b"events:login", b"u42"])),
        1
    );
    assert_eq!(
        parse_frame_items(&sub2.read_reply().unwrap(), b'*'),
        vec![
            bulk(b"pmessage"),
            bulk(b"events:*"),
            bulk(b"events:login"),
            bulk(b"u42"),
        ]
    );

    // Client subscribed to both exact channel and matching pattern receives both.
    assert_eq!(
        parse_frame_items(&sub2.cmd(&[b"SUBSCRIBE", b"events:login"]), b'*'),
        vec![
            bulk(b"subscribe"),
            bulk(b"events:login"),
            b":3\r\n".to_vec()
        ]
    );
    assert_eq!(
        parse_int_reply(&pubc.cmd(&[b"PUBLISH", b"events:login", b"both"])),
        2
    );
    let m1 = parse_frame_items(&sub2.read_reply().unwrap(), b'*');
    let m2 = parse_frame_items(&sub2.read_reply().unwrap(), b'*');
    assert_eq!(
        m1,
        vec![bulk(b"message"), bulk(b"events:login"), bulk(b"both")]
    );
    assert_eq!(
        m2,
        vec![
            bulk(b"pmessage"),
            bulk(b"events:*"),
            bulk(b"events:login"),
            bulk(b"both"),
        ]
    );

    // RESP2 subscribed-mode PING and command filtering.
    assert_eq!(
        parse_frame_items(&sub1.cmd(&[b"PING"]), b'*'),
        vec![bulk(b"pong"), bulk(b"")]
    );
    assert_eq!(
        parse_frame_items(&sub1.cmd(&[b"PING", b"hi"]), b'*'),
        vec![bulk(b"pong"), bulk(b"hi")]
    );
    let err = sub1.cmd(&[b"GET", b"k"]);
    assert!(
        err.starts_with(b"-ERR Can't execute 'get':"),
        "got {}",
        String::from_utf8_lossy(&err)
    );
    let err_multi = sub1.cmd(&[b"MULTI"]);
    assert!(err_multi.starts_with(b"-ERR Can't execute 'multi':"));
    let err_unk = sub1.cmd(&[b"BOGUSCMD"]);
    assert!(err_unk.starts_with(b"-ERR unknown command 'BOGUSCMD'"));

    // UNSUBSCRIBE and PUNSUBSCRIBE exit subscribed mode once count reaches 0.
    assert_eq!(
        parse_frame_items(&sub2.cmd(&[b"UNSUBSCRIBE", b"news", b"events:login"]), b'*'),
        vec![bulk(b"unsubscribe"), bulk(b"news"), b":2\r\n".to_vec()]
    );
    assert_eq!(
        parse_frame_items(&sub2.read_reply().unwrap(), b'*'),
        vec![
            bulk(b"unsubscribe"),
            bulk(b"events:login"),
            b":1\r\n".to_vec(),
        ]
    );
    // Empty UNSUBSCRIBE when only pattern remains returns nil channel.
    assert_eq!(
        parse_frame_items(&sub2.cmd(&[b"UNSUBSCRIBE"]), b'*'),
        vec![
            bulk(b"unsubscribe"),
            b"$-1\r\n".to_vec(),
            b":1\r\n".to_vec()
        ]
    );
    assert_eq!(
        parse_frame_items(&sub2.cmd(&[b"PUNSUBSCRIBE"]), b'*'),
        vec![bulk(b"punsubscribe"), bulk(b"events:*"), b":0\r\n".to_vec(),]
    );
    // Back in normal mode!
    assert_eq!(sub2.cmd(&[b"PING"]), b"+PONG\r\n");
    assert_eq!(sub2.cmd(&[b"SET", b"ok", b"1"]), b"+OK\r\n");
    assert_eq!(sub2.cmd(&[b"GET", b"ok"]), b"$1\r\n1\r\n");
    assert_eq!(parse_int_reply(&pubc.cmd(&[b"PUBSUB", b"NUMPAT"])), 0);

    // RESET from subscribed mode clears subscriptions and restores normal mode.
    assert_eq!(sub1.cmd(&[b"RESET"]), b"+RESET\r\n");
    assert_eq!(sub1.cmd(&[b"PING"]), b"+PONG\r\n");
    assert_eq!(
        array_items(&pubc.cmd(&[b"PUBSUB", b"NUMSUB", b"news", b"sports"])),
        vec![
            bulk(b"news"),
            b":0\r\n".to_vec(),
            bulk(b"sports"),
            b":0\r\n".to_vec(),
        ]
    );
}

#[test]
fn pubsub_resp3_push_frames_and_disconnect_cleanup() {
    let srv = TestServer::start(&[]);
    let mut pubc = srv.raw();

    {
        let mut r3 = srv.raw();
        assert_eq!(r3.cmd(&[b"HELLO", b"3"])[0], b'%');
        assert_eq!(
            parse_frame_items(&r3.cmd(&[b"SUBSCRIBE", b"r3ch"]), b'>'),
            vec![bulk(b"subscribe"), bulk(b"r3ch"), b":1\r\n".to_vec()]
        );
        // RESP3 allows normal commands while subscribed.
        assert_eq!(r3.cmd(&[b"PING"]), b"+PONG\r\n");
        assert_eq!(r3.cmd(&[b"SET", b"k", b"v"]), b"+OK\r\n");
        assert_eq!(r3.cmd(&[b"GET", b"k"]), b"$1\r\nv\r\n");

        assert_eq!(
            parse_int_reply(&pubc.cmd(&[b"PUBLISH", b"r3ch", b"payload"])),
            1
        );
        assert_eq!(
            parse_frame_items(&r3.read_reply().unwrap(), b'>'),
            vec![bulk(b"message"), bulk(b"r3ch"), bulk(b"payload")]
        );
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let numsub = array_items(&pubc.cmd(&[b"PUBSUB", b"NUMSUB", b"r3ch"]));
        if numsub == vec![bulk(b"r3ch"), b":0\r\n".to_vec()] {
            break;
        }
        assert!(Instant::now() < deadline, "disconnect cleanup timed out");
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        parse_int_reply(&pubc.cmd(&[b"PUBLISH", b"r3ch", b"late"])),
        0
    );
}

#[test]
fn pubsub_slow_consumer_is_evicted_without_blocking_publish() {
    let srv = TestServer::start(&[]);
    let mut slow = srv.raw();
    let mut fast = srv.raw();
    let mut pubc = srv.raw();

    assert_eq!(
        parse_frame_items(&slow.cmd(&[b"SUBSCRIBE", b"flood"]), b'*')[2],
        b":1\r\n"
    );
    assert_eq!(
        parse_frame_items(&fast.cmd(&[b"SUBSCRIBE", b"flood"]), b'*')[2],
        b":1\r\n"
    );

    // `slow` never reads from its TCP socket; once its TCP window + bounded 1024-msg queue fills,
    // PUBLISH evicts `slow` cleanly without blocking and `fast` keeps receiving.
    let payload = vec![b'x'; 8192];
    let mut saw_slow_drop = false;
    let start = Instant::now();
    for i in 0..4000 {
        let count = parse_int_reply(&pubc.cmd(&[b"PUBLISH", b"flood", &payload]));
        if count == 1 {
            saw_slow_drop = true;
            break;
        }
        if i % 64 == 63 {
            for _ in 0..64 {
                let _ = fast.read_reply().unwrap();
            }
        }
    }
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "PUBLISH must not block on slow consumer"
    );
    assert!(
        saw_slow_drop,
        "slow consumer must be evicted once queue fills"
    );
    assert_eq!(
        array_items(&pubc.cmd(&[b"PUBSUB", b"NUMSUB", b"flood"])),
        vec![bulk(b"flood"), b":1\r\n".to_vec()]
    );
    // Draining any bytes already in the kernel TCP buffer must reach EOF (server closed `slow`).
    let mut drained = 0;
    while slow.read_reply().is_some() {
        drained += 1;
        assert!(drained <= 2000, "slow consumer connection was not closed");
    }
    drop(slow);
}

#[test]
fn watch_unwatch_multi_exec_and_concurrent_mutations() {
    assert_eq!(std::mem::size_of::<crabcache::store::Entry>(), 16);

    let srv = TestServer::start(&[]);
    let mut c1 = srv.raw();
    let mut c2 = srv.raw();

    // 1. Happy path: WATCH without concurrent modification -> EXEC succeeds.
    assert_eq!(c1.cmd(&[b"SET", b"bal", b"100"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"WATCH", b"bal"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"INCRBY", b"bal", b"50"]), b"+QUEUED\r\n");
    assert_eq!(c1.cmd(&[b"GET", b"bal"]), b"+QUEUED\r\n");
    assert_eq!(
        array_items(&c1.cmd(&[b"EXEC"])),
        vec![b":150\r\n".to_vec(), b"$3\r\n150\r\n".to_vec()]
    );

    // 2. Concurrent modifications across types & commands -> EXEC returns nil & does not run queue.
    type MutationCase<'a> = (&'a str, &'a [u8], &'a [&'a [u8]]);
    let cases: &[MutationCase<'_>] = &[
        ("SET", b"k_str", &[b"SET", b"k_str", b"new"]),
        ("INCR", b"k_str", &[b"INCR", b"k_str"]),
        ("DEL", b"k_del", &[b"DEL", b"k_del"]),
        ("LPUSH", b"k_list", &[b"LPUSH", b"k_list", b"a"]),
        ("HSET", b"k_hash", &[b"HSET", b"k_hash", b"f", b"v"]),
        ("SADD", b"k_set", &[b"SADD", b"k_set", b"m"]),
        ("ZADD", b"k_zset", &[b"ZADD", b"k_zset", b"1", b"m"]),
        ("EXPIRE", b"k_exp", &[b"EXPIRE", b"k_exp", b"60"]),
        (
            "RENAME",
            b"k_ren_src",
            &[b"RENAME", b"k_ren_src", b"k_ren_dst"],
        ),
        ("PREFIX.DEL", b"ns:1", &[b"PREFIX.DEL", b"ns:"]),
        ("FLUSHDB", b"k_flush", &[b"FLUSHDB"]),
    ];

    for &(label, watch_key, mut_cmd) in cases {
        assert_eq!(c2.cmd(&[b"SET", b"k_str", b"10"]), b"+OK\r\n");
        assert_eq!(c2.cmd(&[b"SET", b"k_del", b"1"]), b"+OK\r\n");
        assert_eq!(c2.cmd(&[b"SET", b"k_exp", b"1"]), b"+OK\r\n");
        assert_eq!(c2.cmd(&[b"SET", b"k_ren_src", b"1"]), b"+OK\r\n");
        assert_eq!(c2.cmd(&[b"SET", b"ns:1", b"1"]), b"+OK\r\n");
        assert_eq!(c2.cmd(&[b"SET", b"sentinel", b"untouched"]), b"+OK\r\n");

        assert_eq!(c1.cmd(&[b"WATCH", watch_key]), b"+OK\r\n", "{label}");
        let mut_reply = c2.cmd(mut_cmd);
        assert_ne!(
            mut_reply[0],
            b'-',
            "{label}: unexpected error {}",
            String::from_utf8_lossy(&mut_reply)
        );

        assert_eq!(c1.cmd(&[b"MULTI"]), b"+OK\r\n");
        assert_eq!(
            c1.cmd(&[b"SET", b"sentinel", b"should_not_apply"]),
            b"+QUEUED\r\n"
        );
        assert_eq!(c1.cmd(&[b"EXEC"]), b"*-1\r\n", "{label}: EXEC must abort");
        let expected_sentinel = if label == "FLUSHDB" {
            b"$-1\r\n".as_slice()
        } else {
            b"$9\r\nuntouched\r\n".as_slice()
        };
        assert_eq!(
            c2.cmd(&[b"GET", b"sentinel"]),
            expected_sentinel,
            "{label}: aborted queue must not execute"
        );
    }

    // 3. Non-mutating operations must NOT abort WATCH.
    assert_eq!(c2.cmd(&[b"SET", b"ro", b"1"]), b"+OK\r\n");
    assert_eq!(c2.cmd(&[b"HSET", b"roh", b"f", b"1"]), b":1\r\n");
    assert_eq!(c2.cmd(&[b"SADD", b"ros", b"a"]), b":1\r\n");
    assert_eq!(c1.cmd(&[b"WATCH", b"ro", b"roh", b"ros"]), b"+OK\r\n");
    assert_eq!(c2.cmd(&[b"GET", b"ro"]), b"$1\r\n1\r\n");
    assert_eq!(c2.cmd(&[b"HGET", b"roh", b"f"]), b"$1\r\n1\r\n");
    assert_eq!(c2.cmd(&[b"HDEL", b"roh", b"missing"]), b":0\r\n");
    assert_eq!(c2.cmd(&[b"SADD", b"ros", b"a"]), b":0\r\n");
    assert_eq!(c1.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"SET", b"ro", b"2"]), b"+QUEUED\r\n");
    assert_eq!(c1.cmd(&[b"EXEC"]), b"*1\r\n+OK\r\n");

    // 4. UNWATCH and DISCARD clear watched keys.
    assert_eq!(c1.cmd(&[b"WATCH", b"ro"]), b"+OK\r\n");
    assert_eq!(c2.cmd(&[b"SET", b"ro", b"3"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"UNWATCH"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"SET", b"ro", b"4"]), b"+QUEUED\r\n");
    assert_eq!(c1.cmd(&[b"EXEC"]), b"*1\r\n+OK\r\n");

    assert_eq!(c1.cmd(&[b"WATCH", b"ro"]), b"+OK\r\n");
    assert_eq!(c2.cmd(&[b"SET", b"ro", b"5"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"DISCARD"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"SET", b"ro", b"6"]), b"+QUEUED\r\n");
    assert_eq!(c1.cmd(&[b"EXEC"]), b"*1\r\n+OK\r\n");

    // 5. WATCH inside MULTI returns error without marking transaction dirty.
    assert_eq!(c1.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(
        c1.cmd(&[b"WATCH", b"ro"]),
        b"-ERR WATCH inside MULTI is not allowed\r\n"
    );
    assert_eq!(c1.cmd(&[b"PING"]), b"+QUEUED\r\n");
    assert_eq!(c1.cmd(&[b"EXEC"]), b"*1\r\n+PONG\r\n");

    // 6. RESP3 aborted EXEC returns null (`_\r\n`).
    assert_eq!(c1.cmd(&[b"HELLO", b"3"])[0], b'%');
    assert_eq!(c1.cmd(&[b"WATCH", b"ro"]), b"+OK\r\n");
    assert_eq!(c2.cmd(&[b"SET", b"ro", b"7"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"SET", b"ro", b"8"]), b"+QUEUED\r\n");
    assert_eq!(c1.cmd(&[b"EXEC"]), b"_\r\n");
    assert_eq!(c2.cmd(&[b"GET", b"ro"]), b"$1\r\n7\r\n");

    // 7. Expiration of watched key aborts EXEC.
    assert_eq!(c2.cmd(&[b"SET", b"ttl_k", b"v", b"PX", b"60"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"WATCH", b"ttl_k"]), b"+OK\r\n");
    thread::sleep(Duration::from_millis(100));
    assert_eq!(c1.cmd(&[b"MULTI"]), b"+OK\r\n");
    assert_eq!(c1.cmd(&[b"PING"]), b"+QUEUED\r\n");
    assert_eq!(c1.cmd(&[b"EXEC"]), b"_\r\n");
}

#[test]
fn pubsub_numpat_filters_by_channel_acl() {
    let srv = TestServer::start(&["--requirepass", "root"]);
    let mut admin = srv.raw();
    assert_eq!(admin.cmd(&[b"AUTH", b"root"]), b"+OK\r\n");

    let mut sub1 = srv.raw();
    assert_eq!(sub1.cmd(&[b"AUTH", b"root"]), b"+OK\r\n");
    let _ = sub1.cmd(&[b"PSUBSCRIBE", b"events:*", b"secret:*"]);

    assert_eq!(
        admin.cmd(&[
            b"ACL",
            b"SETUSER",
            b"ev_user",
            b"on",
            b">evpass",
            b"&events:*",
            b"+pubsub",
        ]),
        b"+OK\r\n"
    );

    // Admin sees both active patterns; restricted user only sees events:*.
    assert_eq!(admin.cmd(&[b"PUBSUB", b"NUMPAT"]), b":2\r\n");
    let mut restricted = srv.raw();
    assert_eq!(
        restricted.cmd(&[b"AUTH", b"ev_user", b"evpass"]),
        b"+OK\r\n"
    );
    assert_eq!(restricted.cmd(&[b"PUBSUB", b"NUMPAT"]), b":1\r\n");
}
