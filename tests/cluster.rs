//! Phase 7 Cluster Mode tests:
//! 1. CRC16 & `{hash_tag}` routing and `-CROSSSLOT`.
//! 2. 3-Primary cluster (`CLUSTER MEET` + `ADDSLOTSRANGE` + gossip convergence + `-MOVED` + all types).
//! 3. Online slot migration (`MIGRATING` / `IMPORTING` / `MIGRATE` / `ASKING` / `SETSLOT NODE`).
//! 4. Manual (`CLUSTER FAILOVER`) & automatic failover (`--cluster-node-timeout 500`) with replica.

mod common;

use common::{TestServer, session_json, wait_for_packed};
use redis::{Commands, RedisError, Value};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(pred(), "condition not satisfied within {:?}", timeout);
}

fn cluster_info(con: &mut redis::Connection) -> String {
    redis::cmd("CLUSTER").arg("INFO").query(con).unwrap()
}

fn field_str<'a>(info: &'a str, name: &str) -> &'a str {
    info.lines()
        .find_map(|l| l.strip_prefix(&format!("{name}:")))
        .unwrap_or_else(|| panic!("missing {name} in:\n{info}"))
        .trim()
}

fn field_u64(info: &str, name: &str) -> u64 {
    field_str(info, name).parse().unwrap()
}

fn cluster_myid(con: &mut redis::Connection) -> String {
    redis::cmd("CLUSTER").arg("MYID").query(con).unwrap()
}

fn cluster_bus_port(con: &mut redis::Connection) -> u16 {
    let cfg: HashMap<String, String> = redis::cmd("CONFIG")
        .arg("GET")
        .arg("cluster-bus-port")
        .query(con)
        .unwrap();
    cfg["cluster-bus-port"].parse().unwrap()
}

fn meet_node(a: &mut redis::Connection, b_srv: &TestServer, b_con: &mut redis::Connection) {
    let bus_port = cluster_bus_port(b_con);
    let res: String = redis::cmd("CLUSTER")
        .arg("MEET")
        .arg(b_srv.addr.ip().to_string())
        .arg(b_srv.addr.port())
        .arg(bus_port)
        .query(a)
        .unwrap();
    assert_eq!(res, "OK");
}

/// Minimal cluster-aware client that follows `-MOVED` and `-ASK` (with `ASKING`) across nodes.
struct ClusterRouter {
    addrs: Vec<String>,
    conns: HashMap<String, redis::Connection>,
}

impl ClusterRouter {
    fn new(servers: &[&TestServer]) -> Self {
        let mut addrs = Vec::new();
        let mut conns = HashMap::new();
        for s in servers {
            let addr = s.addr.to_string();
            let con = s.client();
            addrs.push(addr.clone());
            conns.insert(addr, con);
        }
        Self { addrs, conns }
    }

    fn conn_mut(&mut self, addr: &str) -> &mut redis::Connection {
        if !self.conns.contains_key(addr) {
            let con = redis::Client::open(format!("redis://{addr}/"))
                .unwrap()
                .get_connection()
                .unwrap();
            self.conns.insert(addr.to_string(), con);
        }
        self.conns.get_mut(addr).unwrap()
    }

    fn exec<T: redis::FromRedisValue>(&mut self, cmd: &redis::Cmd) -> Result<T, RedisError> {
        let mut target = self.addrs[0].clone();
        let mut send_asking = false;
        for _ in 0..16 {
            let con = self.conn_mut(&target);
            if send_asking {
                let ok: String = redis::cmd("ASKING").query(con)?;
                assert_eq!(ok, "OK");
                send_asking = false;
            }
            match cmd.query::<T>(con) {
                Ok(v) => return Ok(v),
                Err(e) => {
                    let msg = e.to_string();
                    if let Some(redirect) = parse_redirect(&msg, "MOVED") {
                        target = redirect;
                        continue;
                    }
                    if let Some(redirect) = parse_redirect(&msg, "ASK") {
                        target = redirect;
                        send_asking = true;
                        continue;
                    }
                    return Err(e);
                }
            }
        }
        panic!("too many cluster redirects for command");
    }
}

fn parse_redirect(err_msg: &str, kind: &str) -> Option<String> {
    let upper = err_msg.to_ascii_uppercase();
    let needle_plain = format!("{kind} ");
    let needle_colon = format!("{kind}: ");
    let after = if let Some(idx) = upper.find(&needle_colon) {
        &err_msg[idx + needle_colon.len()..]
    } else {
        let idx = upper.find(&needle_plain)?;
        &err_msg[idx + needle_plain.len()..]
    };
    let mut parts = after.split_whitespace();
    let _slot = parts.next()?;
    let addr = parts.next()?;
    Some(
        addr.trim_end_matches(|c: char| !c.is_ascii_graphic())
            .to_string(),
    )
}

#[test]
fn crc16_hash_tags_and_crossslot() {
    let srv = TestServer::start(&[
        "--cluster-enabled",
        "true",
        "--cluster-secret",
        "test-cluster-secret",
    ]);
    let mut con = srv.client();

    let foo_slot: u16 = redis::cmd("CLUSTER")
        .arg("KEYSLOT")
        .arg("foo")
        .query(&mut con)
        .unwrap();
    assert_eq!(foo_slot, 12182);

    let s1: u16 = redis::cmd("CLUSTER")
        .arg("KEYSLOT")
        .arg("{user1000}.following")
        .query(&mut con)
        .unwrap();
    let s2: u16 = redis::cmd("CLUSTER")
        .arg("KEYSLOT")
        .arg("{user1000}.followers")
        .query(&mut con)
        .unwrap();
    assert_eq!(s1, s2);

    // Assign all slots to this single node so routing checks CROSSSLOT and local execution.
    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(0)
        .arg(16383)
        .query(&mut con)
        .unwrap();

    // Distinct slots -> -CROSSSLOT.
    let err = redis::cmd("MGET")
        .arg("alpha")
        .arg("beta")
        .query::<Vec<Option<String>>>(&mut con)
        .unwrap_err();
    assert_eq!(err.code(), Some("CROSSSLOT"), "got {err}");

    // Same hash tag -> succeeds!
    let _: String = con.set("{user1000}.following", "alice").unwrap();
    let _: String = con.set("{user1000}.followers", "bob").unwrap();
    let vals: Vec<Option<String>> = redis::cmd("MGET")
        .arg("{user1000}.following")
        .arg("{user1000}.followers")
        .query(&mut con)
        .unwrap();
    assert_eq!(vals, vec![Some("alice".into()), Some("bob".into())]);

    // Lua EVAL across distinct slots -> -CROSSSLOT, same tag -> OK.
    let eval_err = redis::cmd("EVAL")
        .arg("return {redis.call('GET', KEYS[1]), redis.call('GET', KEYS[2])}")
        .arg(2)
        .arg("alpha")
        .arg("beta")
        .query::<Value>(&mut con)
        .unwrap_err();
    assert_eq!(eval_err.code(), Some("CROSSSLOT"), "got {eval_err}");

    let eval_ok: Vec<String> = redis::cmd("EVAL")
        .arg("return {redis.call('GET', KEYS[1]), redis.call('GET', KEYS[2])}")
        .arg(2)
        .arg("{user1000}.following")
        .arg("{user1000}.followers")
        .query(&mut con)
        .unwrap();
    assert_eq!(eval_ok, vec!["alice", "bob"]);
}

#[test]
fn three_primaries_gossip_moved_and_distributed_types() {
    let n1 = TestServer::start(&[
        "--cluster-enabled",
        "true",
        "--cluster-secret",
        "test-cluster-secret",
    ]);
    let n2 = TestServer::start(&[
        "--cluster-enabled",
        "true",
        "--cluster-secret",
        "test-cluster-secret",
    ]);
    let n3 = TestServer::start(&[
        "--cluster-enabled",
        "true",
        "--cluster-secret",
        "test-cluster-secret",
    ]);

    let mut c1 = n1.client();
    let mut c2 = n2.client();
    let mut c3 = n3.client();

    // Before slots are assigned, cluster_state is fail and requests return CLUSTERDOWN.
    assert_eq!(field_str(&cluster_info(&mut c1), "cluster_state"), "fail");
    let down_err = c1.get::<_, Option<String>>("foo").unwrap_err();
    assert_eq!(down_err.code(), Some("CLUSTERDOWN"), "got {down_err}");

    meet_node(&mut c1, &n2, &mut c2);
    meet_node(&mut c1, &n3, &mut c3);

    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(0)
        .arg(5460)
        .query(&mut c1)
        .unwrap();
    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(5461)
        .arg(10922)
        .query(&mut c2)
        .unwrap();
    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(10923)
        .arg(16383)
        .query(&mut c3)
        .unwrap();

    // Wait for gossip convergence across all 3 nodes.
    for con in [&mut c1, &mut c2, &mut c3] {
        wait_until(Duration::from_secs(5), || {
            let info = cluster_info(con);
            field_str(&info, "cluster_state") == "ok"
                && field_u64(&info, "cluster_known_nodes") == 3
                && field_u64(&info, "cluster_size") == 3
                && field_u64(&info, "cluster_slots_assigned") == 16384
                && field_u64(&info, "cluster_slots_ok") == 16384
        });
    }

    // Check CLUSTER NODES / CLUSTER SLOTS / CLUSTER SHARDS formats.
    let nodes_txt: String = redis::cmd("CLUSTER").arg("NODES").query(&mut c1).unwrap();
    assert_eq!(nodes_txt.lines().count(), 3);
    assert!(nodes_txt.contains("myself,master"));

    let slots_val: Value = redis::cmd("CLUSTER").arg("SLOTS").query(&mut c1).unwrap();
    if let Value::Array(ranges) = slots_val {
        assert_eq!(ranges.len(), 3);
    } else {
        panic!("expected array from CLUSTER SLOTS");
    }

    let shards_val: Value = redis::cmd("CLUSTER").arg("SHARDS").query(&mut c1).unwrap();
    if let Value::Array(shards) = shards_val {
        assert_eq!(shards.len(), 3);
    } else {
        panic!("expected array from CLUSTER SHARDS");
    }

    // Key "foo" hashes to slot 12182 (owned by n3); asking n1 must return -MOVED 12182 <n3>.
    let moved_err = c1.set::<_, _, String>("foo", "bar").unwrap_err();
    assert_eq!(moved_err.code(), Some("MOVED"), "got {moved_err}");
    assert_eq!(
        parse_redirect(&moved_err.to_string(), "MOVED").as_deref(),
        Some(n3.addr.to_string().as_str())
    );

    // Distribute keys across all 3 primaries via ClusterRouter (following MOVED).
    let mut router = ClusterRouter::new(&[&n1, &n2, &n3]);
    for i in 0..60 {
        let k = format!("str:{i}");
        let v = format!("val:{i}");
        let ok: String = router.exec(redis::cmd("SET").arg(&k).arg(&v)).unwrap();
        assert_eq!(ok, "OK");
    }
    for i in 0..60 {
        let k = format!("str:{i}");
        let got: String = router.exec(redis::cmd("GET").arg(&k)).unwrap();
        assert_eq!(got, format!("val:{i}"));
    }

    // Verify keys actually spread across all 3 nodes.
    let db1: usize = redis::cmd("DBSIZE").query(&mut c1).unwrap();
    let db2: usize = redis::cmd("DBSIZE").query(&mut c2).unwrap();
    let db3: usize = redis::cmd("DBSIZE").query(&mut c3).unwrap();
    assert_eq!(db1 + db2 + db3, 60);
    assert!(
        db1 > 0 && db2 > 0 && db3 > 0,
        "expected spread: {db1}/{db2}/{db3}"
    );

    // Test Hash, List, ZSet, Stream across slots via ClusterRouter.
    for tag in ["alpha", "beta", "gamma", "delta"] {
        let hk = format!("hash:{{{tag}}}");
        let _: i64 = router
            .exec(
                redis::cmd("HSET")
                    .arg(&hk)
                    .arg("f1")
                    .arg("v1")
                    .arg("f2")
                    .arg("v2"),
            )
            .unwrap();
        let hmap: BTreeMap<String, String> = router.exec(redis::cmd("HGETALL").arg(&hk)).unwrap();
        assert_eq!(
            hmap,
            BTreeMap::from([("f1".into(), "v1".into()), ("f2".into(), "v2".into())])
        );

        let lk = format!("list:{{{tag}}}");
        let _: i64 = router
            .exec(redis::cmd("LPUSH").arg(&lk).arg("a").arg("b"))
            .unwrap();
        let lvals: Vec<String> = router
            .exec(redis::cmd("LRANGE").arg(&lk).arg(0).arg(-1))
            .unwrap();
        assert_eq!(lvals, vec!["b", "a"]);

        let zk = format!("zset:{{{tag}}}");
        let _: i64 = router
            .exec(
                redis::cmd("ZADD")
                    .arg(&zk)
                    .arg(10.5)
                    .arg("m1")
                    .arg(20.0)
                    .arg("m2"),
            )
            .unwrap();
        let zvals: Vec<(String, f64)> = router
            .exec(
                redis::cmd("ZRANGE")
                    .arg(&zk)
                    .arg(0)
                    .arg(-1)
                    .arg("WITHSCORES"),
            )
            .unwrap();
        assert_eq!(zvals, vec![("m1".into(), 10.5), ("m2".into(), 20.0)]);

        let xk = format!("stream:{{{tag}}}");
        let xid: String = router
            .exec(redis::cmd("XADD").arg(&xk).arg("*").arg("evt").arg("ok"))
            .unwrap();
        assert!(!xid.is_empty());
        let xlen: i64 = router.exec(redis::cmd("XLEN").arg(&xk)).unwrap();
        assert_eq!(xlen, 1);
    }
}

#[test]
fn online_slot_migration_with_ask_asking_and_migrate() {
    let n1 = TestServer::start(&[
        "--cluster-enabled",
        "true",
        "--cluster-secret",
        "test-cluster-secret",
    ]);
    let n2 = TestServer::start(&[
        "--cluster-enabled",
        "true",
        "--cluster-secret",
        "test-cluster-secret",
    ]);
    let n3 = TestServer::start(&[
        "--cluster-enabled",
        "true",
        "--cluster-secret",
        "test-cluster-secret",
    ]);

    let mut c1 = n1.client();
    let mut c2 = n2.client();
    let mut c3 = n3.client();

    meet_node(&mut c1, &n2, &mut c2);
    meet_node(&mut c1, &n3, &mut c3);

    let id1 = cluster_myid(&mut c1);
    let id2 = cluster_myid(&mut c2);

    // Find a hash tag whose slot is in 0..=5460 (owned by n1).
    let slot = {
        let s: u16 = redis::cmd("CLUSTER")
            .arg("KEYSLOT")
            .arg("{mig1}")
            .query(&mut c1)
            .unwrap();
        assert!(s <= 5460, "pick a tag in n1's range; got {s}");
        s
    };

    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(0)
        .arg(5460)
        .query(&mut c1)
        .unwrap();
    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(5461)
        .arg(10922)
        .query(&mut c2)
        .unwrap();
    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(10923)
        .arg(16383)
        .query(&mut c3)
        .unwrap();

    // Wait for gossip on every node. MIGRATE's target RESTORE is slot-routed; if
    // n2 still has cluster_state=fail, ASKING+RESTORE used to return CLUSTERDOWN.
    for con in [&mut c1, &mut c2, &mut c3] {
        wait_until(Duration::from_secs(8), || {
            let info = cluster_info(con);
            field_str(&info, "cluster_state") == "ok"
                && field_u64(&info, "cluster_known_nodes") == 3
                && field_u64(&info, "cluster_slots_assigned") == 16384
        });
    }

    // Populate keys in `slot` on n1: String with TTL, plain String, Hash, ZSet, List, Set, Stream.
    let _: String = redis::cmd("SETEX")
        .arg("{mig1}:ttl")
        .arg(120)
        .arg("ephemeral")
        .query(&mut c1)
        .unwrap();
    let _: String = c1.set("{mig1}:stay", "still_on_n1").unwrap();
    let _: i64 = redis::cmd("HSET")
        .arg("{mig1}:hash")
        .arg("k1")
        .arg("v1")
        .arg("k2")
        .arg("v2")
        .query(&mut c1)
        .unwrap();
    let _: i64 = redis::cmd("ZADD")
        .arg("{mig1}:zset")
        .arg(3.5)
        .arg("alice")
        .query(&mut c1)
        .unwrap();
    let _: i64 = redis::cmd("RPUSH")
        .arg("{mig1}:list")
        .arg("x")
        .arg("y")
        .query(&mut c1)
        .unwrap();
    let _: i64 = redis::cmd("SADD")
        .arg("{mig1}:set")
        .arg("s1")
        .arg("s2")
        .query(&mut c1)
        .unwrap();
    let _: String = redis::cmd("XADD")
        .arg("{mig1}:stream")
        .arg("100-1")
        .arg("f")
        .arg("v")
        .query(&mut c1)
        .unwrap();

    let count_before: i64 = redis::cmd("CLUSTER")
        .arg("COUNTKEYSINSLOT")
        .arg(slot)
        .query(&mut c1)
        .unwrap();
    assert_eq!(count_before, 7);

    // Begin slot migration n1 -> n2.
    let _: String = redis::cmd("CLUSTER")
        .arg("SETSLOT")
        .arg(slot)
        .arg("IMPORTING")
        .arg(&id1)
        .query(&mut c2)
        .unwrap();
    let _: String = redis::cmd("CLUSTER")
        .arg("SETSLOT")
        .arg(slot)
        .arg("MIGRATING")
        .arg(&id2)
        .query(&mut c1)
        .unwrap();

    // Migrate {mig1}:ttl and {mig1}:hash first, leaving {mig1}:stay on n1.
    let _: String = redis::cmd("MIGRATE")
        .arg(n2.addr.ip().to_string())
        .arg(n2.addr.port())
        .arg("")
        .arg(0)
        .arg(5000)
        .arg("KEYS")
        .arg("{mig1}:ttl")
        .arg("{mig1}:hash")
        .query(&mut c1)
        .unwrap();

    // {mig1}:stay still exists on n1 and is readable locally.
    let stay: String = c1.get("{mig1}:stay").unwrap();
    assert_eq!(stay, "still_on_n1");

    // {mig1}:ttl was removed from n1 -> n1 must return -ASK <slot> <n2>.
    let ask_err = c1.get::<_, Option<String>>("{mig1}:ttl").unwrap_err();
    assert_eq!(ask_err.code(), Some("ASK"), "got {ask_err}");
    assert_eq!(
        parse_redirect(&ask_err.to_string(), "ASK").as_deref(),
        Some(n2.addr.to_string().as_str())
    );

    // Accessing a non-existent key in IMPORTING slot on n2 without ASKING returns -MOVED to n1.
    let moved_err = c2.get::<_, Option<String>>("{mig1}:missing").unwrap_err();
    assert_eq!(moved_err.code(), Some("MOVED"), "got {moved_err}");
    assert_eq!(
        parse_redirect(&moved_err.to_string(), "MOVED").as_deref(),
        Some(n1.addr.to_string().as_str())
    );

    // ASKING + SET new key on n2 works, and ASKING flag is cleared immediately after.
    let _: String = redis::cmd("ASKING").query(&mut c2).unwrap();
    let _: String = c2.set("{mig1}:new_on_n2", "created").unwrap();
    let after_err = c2.get::<_, Option<String>>("{mig1}:missing").unwrap_err();
    assert_eq!(after_err.code(), Some("MOVED"), "got {after_err}");

    // Read migrated keys on n2 via ASKING + GET / HGETALL / TTL.
    let _: String = redis::cmd("ASKING").query(&mut c2).unwrap();
    let ttl_val: String = c2.get("{mig1}:ttl").unwrap();
    assert_eq!(ttl_val, "ephemeral");
    let ttl_left: i64 = c2.ttl("{mig1}:ttl").unwrap();
    assert!(ttl_left > 0 && ttl_left <= 120, "unexpected ttl {ttl_left}");

    let h: BTreeMap<String, String> = c2.hgetall("{mig1}:hash").unwrap();
    assert_eq!(
        h,
        BTreeMap::from([("k1".into(), "v1".into()), ("k2".into(), "v2".into())])
    );

    // Migrate the remaining keys from n1 -> n2 using GETKEYSINSLOT.
    let rem_keys: Vec<String> = redis::cmd("CLUSTER")
        .arg("GETKEYSINSLOT")
        .arg(slot)
        .arg(100)
        .query(&mut c1)
        .unwrap();
    assert_eq!(rem_keys.len(), 5);
    let mut mig = redis::cmd("MIGRATE");
    mig.arg(n2.addr.ip().to_string())
        .arg(n2.addr.port())
        .arg("")
        .arg(0)
        .arg(5000)
        .arg("KEYS");
    for k in &rem_keys {
        mig.arg(k);
    }
    let _: String = mig.query(&mut c1).unwrap();

    let count_after_n1: i64 = redis::cmd("CLUSTER")
        .arg("COUNTKEYSINSLOT")
        .arg(slot)
        .query(&mut c1)
        .unwrap();
    assert_eq!(count_after_n1, 0);

    // Populate CrabPack-compressed keys on a compression-enabled node and migrate them cleanly.
    let n_comp = TestServer::start(&[
        "--cluster-enabled",
        "true",
        "--cluster-secret",
        "test-cluster-secret",
        "--compression",
        "--compression-algorithm",
        "lz4",
        "--compression-min-idle",
        "0",
        "--compression-max-bytes-per-tick",
        "2mb",
        "--compression-time-budget-ms",
        "20",
    ]);
    let mut c_comp = n_comp.client();
    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(0)
        .arg(16383)
        .query(&mut c_comp)
        .unwrap();
    let sample_payload = session_json(42).repeat(4);
    let _: String = c_comp
        .set("{mig1}:packed", sample_payload.as_slice())
        .unwrap();
    let mut raw_comp = n_comp.raw();
    let packed = wait_for_packed(&mut raw_comp, 1, Duration::from_secs(5));
    assert!(packed >= 1, "expected CrabPack key to be compressed");
    // MIGRATE COPY to n2 (with ASKING) preserves key on n_comp and restores plain payload on n2.
    let _: String = redis::cmd("MIGRATE")
        .arg(n2.addr.ip().to_string())
        .arg(n2.addr.port())
        .arg("{mig1}:packed")
        .arg(0)
        .arg(5000)
        .arg("COPY")
        .arg("REPLACE")
        .query(&mut c_comp)
        .unwrap();
    let still_here: Vec<u8> = c_comp.get("{mig1}:packed").unwrap();
    assert_eq!(still_here, sample_payload);
    let _: String = redis::cmd("ASKING").query(&mut c2).unwrap();
    let migrated_packed: Vec<u8> = c2.get("{mig1}:packed").unwrap();
    assert_eq!(migrated_packed, sample_payload);

    // Finalize slot ownership on n2, n1, n3.
    for con in [&mut c2, &mut c1, &mut c3] {
        let _: String = redis::cmd("CLUSTER")
            .arg("SETSLOT")
            .arg(slot)
            .arg("NODE")
            .arg(&id2)
            .query(con)
            .unwrap();
    }

    // Verify all 8 keys (7 migrated + 1 created during migration) exist on n2 and n1/n3 redirect to n2.
    let mut router = ClusterRouter::new(&[&n1, &n2, &n3]);
    assert_eq!(
        router
            .exec::<String>(redis::cmd("GET").arg("{mig1}:ttl"))
            .unwrap(),
        "ephemeral"
    );
    assert_eq!(
        router
            .exec::<String>(redis::cmd("GET").arg("{mig1}:stay"))
            .unwrap(),
        "still_on_n1"
    );
    assert_eq!(
        router
            .exec::<String>(redis::cmd("GET").arg("{mig1}:new_on_n2"))
            .unwrap(),
        "created"
    );
    let z: Vec<(String, f64)> = router
        .exec(
            redis::cmd("ZRANGE")
                .arg("{mig1}:zset")
                .arg(0)
                .arg(-1)
                .arg("WITHSCORES"),
        )
        .unwrap();
    assert_eq!(z, vec![("alice".into(), 3.5)]);
    let l: Vec<String> = router
        .exec(redis::cmd("LRANGE").arg("{mig1}:list").arg(0).arg(-1))
        .unwrap();
    assert_eq!(l, vec!["x", "y"]);
    let mut s: Vec<String> = router
        .exec(redis::cmd("SMEMBERS").arg("{mig1}:set"))
        .unwrap();
    s.sort();
    assert_eq!(s, vec!["s1", "s2"]);
    let xlen: i64 = router
        .exec(redis::cmd("XLEN").arg("{mig1}:stream"))
        .unwrap();
    assert_eq!(xlen, 1);

    let count_n2: i64 = redis::cmd("CLUSTER")
        .arg("COUNTKEYSINSLOT")
        .arg(slot)
        .query(&mut c2)
        .unwrap();
    assert_eq!(count_n2, 9);

    // Verify BUMPEPOCH, DELSLOTS, and ADDSLOTS.
    let bump: String = redis::cmd("CLUSTER")
        .arg("BUMPEPOCH")
        .query(&mut c3)
        .unwrap();
    assert!(bump.starts_with("BUMPED "), "unexpected BUMPEPOCH: {bump}");
    let _: String = redis::cmd("CLUSTER")
        .arg("DELSLOTS")
        .arg(16383)
        .query(&mut c3)
        .unwrap();
    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTS")
        .arg(16383)
        .query(&mut c3)
        .unwrap();
}

#[test]
fn manual_and_automatic_failover_with_replica() {
    let p1 = TestServer::start(&[
        "--cluster-enabled",
        "true",
        "--cluster-secret",
        "test-cluster-secret",
        "--cluster-node-timeout",
        "500",
    ]);
    let p2 = TestServer::start(&[
        "--cluster-enabled",
        "true",
        "--cluster-secret",
        "test-cluster-secret",
        "--cluster-node-timeout",
        "500",
    ]);
    let p3 = TestServer::start(&[
        "--cluster-enabled",
        "true",
        "--cluster-secret",
        "test-cluster-secret",
        "--cluster-node-timeout",
        "500",
    ]);
    let r1 = TestServer::start(&[
        "--cluster-enabled",
        "true",
        "--cluster-secret",
        "test-cluster-secret",
        "--cluster-node-timeout",
        "500",
    ]);

    let mut cp1 = p1.client();
    let mut cp2 = p2.client();
    let mut cp3 = p3.client();
    let mut cr1 = r1.client();

    let id_p1 = cluster_myid(&mut cp1);
    let id_r1 = cluster_myid(&mut cr1);

    meet_node(&mut cp1, &p2, &mut cp2);
    meet_node(&mut cp1, &p3, &mut cp3);
    meet_node(&mut cp1, &r1, &mut cr1);

    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(0)
        .arg(5460)
        .query(&mut cp1)
        .unwrap();
    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(5461)
        .arg(10922)
        .query(&mut cp2)
        .unwrap();
    let _: String = redis::cmd("CLUSTER")
        .arg("ADDSLOTSRANGE")
        .arg(10923)
        .arg(16383)
        .query(&mut cp3)
        .unwrap();

    wait_until(Duration::from_secs(5), || {
        let i1 = cluster_info(&mut cp1);
        let ir = cluster_info(&mut cr1);
        field_str(&i1, "cluster_state") == "ok"
            && field_u64(&i1, "cluster_known_nodes") == 4
            && field_str(&ir, "cluster_state") == "ok"
            && field_u64(&ir, "cluster_known_nodes") == 4
    });

    // Attach r1 as replica of p1.
    let _: String = redis::cmd("CLUSTER")
        .arg("REPLICATE")
        .arg(&id_p1)
        .query(&mut cr1)
        .unwrap();

    wait_until(Duration::from_secs(5), || {
        let repl: String = redis::cmd("INFO")
            .arg("replication")
            .query(&mut cr1)
            .unwrap();
        repl.contains("role:slave") && repl.contains("master_link_status:up")
    });

    // Pick a hash tag in p1's slot range (`0..=5460`).
    let tag = (0..1000)
        .map(|i| format!("p1t{i}"))
        .find(|t| {
            let s: u16 = redis::cmd("CLUSTER")
                .arg("KEYSLOT")
                .arg(format!("{{{t}}}"))
                .query(&mut cp1)
                .unwrap();
            s <= 5460
        })
        .expect("find tag in 0..=5460");

    for i in 0..20 {
        let k = format!("{{{tag}}}:k{i}");
        let _: String = cp1.set(&k, format!("v{i}")).unwrap();
    }

    // Confirm replication onto r1 using READONLY.
    let _: String = redis::cmd("READONLY").query(&mut cr1).unwrap();
    let check_k19 = format!("{{{tag}}}:k19");
    wait_until(Duration::from_secs(5), || {
        cr1.get::<_, Option<String>>(&check_k19)
            .ok()
            .flatten()
            .as_deref()
            == Some("v19")
    });

    // 1. Manual Failover: CLUSTER FAILOVER on r1.
    let _: String = redis::cmd("CLUSTER")
        .arg("FAILOVER")
        .query(&mut cr1)
        .unwrap();

    // Wait until r1 becomes Primary owning p1_slot and p2/p3 converge.
    let check_k0 = format!("{{{tag}}}:k0");
    wait_until(Duration::from_secs(5), || {
        let repl_r1: String = redis::cmd("INFO")
            .arg("replication")
            .query(&mut cr1)
            .unwrap();
        let repl_p1: String = redis::cmd("INFO")
            .arg("replication")
            .query(&mut cp1)
            .unwrap();
        let err_p2 = cp2.get::<_, Option<String>>(&check_k0).unwrap_err();
        repl_r1.contains("role:master")
            && repl_p1.contains("role:slave")
            && err_p2.to_string().contains(&r1.addr.to_string())
    });

    // Write 10 more keys to the new primary r1.
    for i in 20..30 {
        let k = format!("{{{tag}}}:k{i}");
        let _: String = cr1.set(&k, format!("v{i}")).unwrap();
    }

    // Ensure p1 (now replica of r1) has caught up on all 30 keys before crashing r1.
    let _: String = redis::cmd("READONLY").query(&mut cp1).unwrap();
    let check_k29 = format!("{{{tag}}}:k29");
    wait_until(Duration::from_secs(5), || {
        let repl_p1: String = redis::cmd("INFO")
            .arg("replication")
            .query(&mut cp1)
            .unwrap();
        repl_p1.contains("master_link_status:up")
            && cp1
                .get::<_, Option<String>>(&check_k29)
                .ok()
                .flatten()
                .as_deref()
                == Some("v29")
    });
    let _: String = redis::cmd("READWRITE").query(&mut cp1).unwrap();

    // Verify slot owner IDs on p2 before automatic failover.
    let nodes_before: String = redis::cmd("CLUSTER").arg("NODES").query(&mut cp2).unwrap();
    assert!(nodes_before.contains(&id_r1));

    // 2. Automatic Failover: crash the current primary r1!
    drop(cr1);
    drop(r1);

    // Wait for p2 & p3 to detect FAIL (node_timeout = 500ms) and elect p1 back as Primary.
    wait_until(Duration::from_secs(8), || {
        let repl_p1: String = redis::cmd("INFO")
            .arg("replication")
            .query(&mut cp1)
            .unwrap();
        let info_p2 = cluster_info(&mut cp2);
        let info_p3 = cluster_info(&mut cp3);
        let moved_p2 = cp2
            .get::<_, Option<String>>(&check_k0)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        repl_p1.contains("role:master")
            && field_str(&info_p2, "cluster_state") == "ok"
            && field_str(&info_p3, "cluster_state") == "ok"
            && moved_p2.contains(&p1.addr.to_string())
    });

    // Verify all 30 keys are intact and accessible via ClusterRouter across surviving nodes!
    let mut router = ClusterRouter::new(&[&p1, &p2, &p3]);
    for i in 0..30 {
        let k = format!("{{{tag}}}:k{i}");
        let got: String = router.exec(redis::cmd("GET").arg(&k)).unwrap();
        assert_eq!(got, format!("v{i}"), "lost or mismatched key {k}");
    }
}

#[test]
fn restore_enforces_maxmemory_noeviction_without_deleting_existing_on_replace() {
    let srv = TestServer::start(&["--maxmemory", "4kb", "--maxmemory-policy", "noeviction"]);
    let mut con = srv.client();

    // Generate a valid ~3.4 KB DUMP payload, then delete the temporary key to free space.
    let big_val = vec![b'B'; 3400];
    let _: () = con.set("tmp:big", &big_val).unwrap();
    let big_dump: Vec<u8> = redis::cmd("DUMP").arg("tmp:big").query(&mut con).unwrap();
    let _: i64 = con.del("tmp:big").unwrap();

    // Occupy 1200 bytes so adding 3400 bytes exceeds maxmemory=4096 under NoEviction.
    let _: () = con.set("keep:k1", "A".repeat(1200)).unwrap();

    // RESTORE of a new key over maxmemory fails with OOM.
    let err = redis::cmd("RESTORE")
        .arg("new:k2")
        .arg(0)
        .arg(&big_dump)
        .query::<String>(&mut con)
        .unwrap_err();
    assert!(err.to_string().contains("OOM"), "{err}");

    // RESTORE ... REPLACE onto existing keep:k1 fails with OOM AND preserves keep:k1!
    let err = redis::cmd("RESTORE")
        .arg("keep:k1")
        .arg(0)
        .arg(&big_dump)
        .arg("REPLACE")
        .query::<String>(&mut con)
        .unwrap_err();
    assert!(err.to_string().contains("OOM"), "{err}");
    let got: String = con.get("keep:k1").unwrap();
    assert_eq!(got.len(), 1200);
    assert!(got.bytes().all(|b| b == b'A'));
}

#[test]
fn cluster_bus_hmac_secret_isolates_nodes_and_meet_rejects_dns() {
    use clap::Parser;

    // Server::bind must fail closed when --cluster-enabled is set without --cluster-secret.
    let no_secret_cfg = crabcache::config::Config::parse_from([
        "crabcache",
        "--cluster-enabled",
        "true",
        "--port",
        "0",
    ]);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let bind_err = rt
        .block_on(crabcache::server::Server::bind(no_secret_cfg))
        .err()
        .expect("cluster without secret must fail closed");
    assert!(
        bind_err.to_string().contains("--cluster-secret"),
        "{bind_err}"
    );

    let n1 = TestServer::start(&["--cluster-enabled", "true", "--cluster-secret", "sec-alpha"]);
    let n2 = TestServer::start(&["--cluster-enabled", "true", "--cluster-secret", "sec-alpha"]);
    let rogue = TestServer::start(&["--cluster-enabled", "true", "--cluster-secret", "sec-wrong"]);

    let mut c1 = n1.client();
    let mut c2 = n2.client();
    let mut cr = rogue.client();

    // CLUSTER MEET rejects DNS hostnames (anti-SSRF).
    let err = redis::cmd("CLUSTER")
        .arg("MEET")
        .arg("internal.metadata.local")
        .arg(6379)
        .query::<String>(&mut c1)
        .unwrap_err();
    assert!(err.to_string().contains("Invalid node address"), "{err}");

    // Matching-secret peers converge cleanly.
    meet_node(&mut c1, &n2, &mut c2);
    let id2 = cluster_myid(&mut c2);
    wait_until(Duration::from_secs(5), || {
        let nodes: String = redis::cmd("CLUSTER").arg("NODES").query(&mut c1).unwrap();
        nodes.contains(&id2) && nodes.lines().count() == 2
    });

    // Wrong-secret node attempting MEET onto n1 must be rejected.
    let id_rogue = cluster_myid(&mut cr);
    meet_node(&mut cr, &n1, &mut c1);
    std::thread::sleep(Duration::from_millis(300));

    let nodes_n1: String = redis::cmd("CLUSTER").arg("NODES").query(&mut c1).unwrap();
    assert!(
        !nodes_n1.contains(&id_rogue),
        "rogue node joined:\n{nodes_n1}"
    );
    assert_eq!(nodes_n1.lines().count(), 2, "{nodes_n1}");
}

#[test]
fn single_large_restore_under_noeviction_is_rejected_at_zero_usage() {
    let srv = TestServer::start(&["--maxmemory", "2kb", "--maxmemory-policy", "noeviction"]);
    let mut con = srv.client();

    let big_val = vec![b'X'; 1500];
    let _: () = con.set("tmp:fit", &big_val).unwrap();
    let fit_dump: Vec<u8> = redis::cmd("DUMP").arg("tmp:fit").query(&mut con).unwrap();
    let _: i64 = con.del("tmp:fit").unwrap();

    // Even when used_memory == 0, a single write > maxmemory (via CONFIG SET maxmemory 1kb) must fail OOM.
    let _: () = redis::cmd("CONFIG")
        .arg("SET")
        .arg("maxmemory")
        .arg("1kb")
        .query(&mut con)
        .unwrap();

    let err_set = con
        .set::<_, _, ()>("big:set", "Z".repeat(1500))
        .unwrap_err()
        .to_string();
    assert!(err_set.contains("OOM"), "{err_set}");

    let err_restore = redis::cmd("RESTORE")
        .arg("big:restore")
        .arg(0)
        .arg(&fit_dump)
        .query::<String>(&mut con)
        .unwrap_err()
        .to_string();
    assert!(err_restore.contains("OOM"), "{err_restore}");
}
