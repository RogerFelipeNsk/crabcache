//! Concurrent soak of a real server. Duration is `CRABCACHE_SOAK_SECS` (default 5), so
//! `cargo test` stays short and a longer run is `CRABCACHE_SOAK_SECS=300 cargo test --test soak`.

mod common;

use common::TestServer;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const CLIENTS: usize = 4;
const WINDOW: u64 = 80;

struct Report {
    ops: u64,
    sets: u64,
    gets: u64,
    dels: u64,
    expires: u64,
    mismatches: Vec<String>,
}

#[test]
fn concurrent_clients_keep_last_write_and_memory_accounting() {
    let secs = std::env::var("CRABCACHE_SOAK_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(5);
    let srv = TestServer::start(&[
        "--compression",
        "--compression-algorithm",
        "auto",
        "--compression-min-idle",
        "0",
        "--compression-max-bytes-per-tick",
        "2mb",
        "--compression-time-budget-ms",
        "20",
        "--maxmemory",
        "16mb",
        "--maxmemory-policy",
        "allkeys-lfu",
    ]);

    let started = Instant::now();
    let deadline = started + Duration::from_secs(secs);
    let mut handles = Vec::with_capacity(CLIENTS);
    for id in 0..CLIENTS {
        let url = srv.url();
        handles.push(std::thread::spawn(move || {
            client(id, url, started, deadline)
        }));
    }
    let mut total = Report {
        ops: 0,
        sets: 0,
        gets: 0,
        dels: 0,
        expires: 0,
        mismatches: Vec::new(),
    };
    for handle in handles {
        let report = handle.join().expect("soak client panicked");
        total.ops += report.ops;
        total.sets += report.sets;
        total.gets += report.gets;
        total.dels += report.dels;
        total.expires += report.expires;
        total.mismatches.extend(report.mismatches);
    }
    assert!(
        total.mismatches.is_empty(),
        "value mismatches: {:?}",
        total.mismatches
    );

    let mut con = srv.client();
    let pong: String = redis::cmd("PING").query(&mut con).unwrap();
    assert_eq!(pong, "PONG");

    let memory = info_section(&mut con, "memory");
    let rss = field_u64(&memory, "used_memory_rss");
    assert!(rss > 0, "used_memory_rss {rss}\n{memory}");
    assert!(
        field(&memory, "used_memory_rss_human").ends_with(['B', 'K', 'M', 'G', 'T']),
        "{memory}"
    );

    let compression = info_section(&mut con, "compression");
    let drifts = field_u64(&compression, "compression_dict_drifts");
    let retrained = field_u64(&compression, "compression_dicts_retrained");
    let reclaimed = field_u64(&compression, "compression_dicts_reclaimed");

    let _: () = redis::cmd("FLUSHALL").query(&mut con).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    let _: () = redis::cmd("FLUSHALL").query(&mut con).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    let memory_after = info_section(&mut con, "memory");
    let used_after = field_u64(&memory_after, "used_memory");
    let dbsize: usize = redis::cmd("DBSIZE").query(&mut con).unwrap();
    assert_eq!(dbsize, 0, "keys left after FLUSHALL");
    assert_eq!(
        used_after, 0,
        "used_memory leaked after FLUSHALL: {used_after}"
    );

    eprintln!(
        "soak secs={secs} clients={CLIENTS} ops={} sets={} gets={} dels={} expires={} mismatches=0 rss={rss} used_after_flush={used_after} dict_drifts={drifts} dicts_retrained={retrained} dicts_reclaimed={reclaimed}",
        total.ops, total.sets, total.gets, total.dels, total.expires
    );
}

fn client(id: usize, url: String, started: Instant, deadline: Instant) -> Report {
    let client = redis::Client::open(url).unwrap();
    let mut con = client.get_connection().unwrap();
    con.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    con.set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();

    let mut expected: HashMap<String, Vec<u8>> = HashMap::new();
    let mut report = Report {
        ops: 0,
        sets: 0,
        gets: 0,
        dels: 0,
        expires: 0,
        mismatches: Vec::new(),
    };
    let mut rng = 0xA5A5_F00D_u64 ^ ((id as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    while Instant::now() < deadline {
        rng = xorshift(rng);
        let total_ms = duration_ms(deadline, started);
        let elapsed_ms = started.elapsed().as_millis();
        // Drift starts early enough that a 5s run can retrain, then overwrite the
        // original generation so a retired dictionary can be reclaimed.
        let drift = elapsed_ms >= total_ms * 3 / 10;
        let reclaim = elapsed_ms >= total_ms * 13 / 20;
        let prefix = match rng % 10 {
            0..=5 => "session:",
            6 | 7 => "blob:",
            _ => "order:",
        };
        let idx = rng % WINDOW;
        let key = session_key(prefix, id, idx, drift, reclaim);
        match rng % 10 {
            0..=5 => {
                let value = payload(prefix, id as u64, idx, drift, rng);
                report.sets += 1;
                match redis::cmd("SET")
                    .arg(&key)
                    .arg(&value)
                    .query::<()>(&mut con)
                {
                    Ok(()) => {
                        expected.insert(key.clone(), value.clone());
                        check_get(&mut con, &key, Some(&value), &mut report);
                    }
                    Err(e) if is_oom(&e) => {}
                    Err(e) => push_mismatch(&mut report, format!("SET {key}: {e}")),
                }
            }
            6 | 7 => {
                report.gets += 1;
                if let Some((key, value)) =
                    expected.iter().next().map(|(k, v)| (k.clone(), v.clone()))
                {
                    check_get(&mut con, &key, Some(&value), &mut report);
                }
            }
            8 => {
                report.dels += 1;
                match redis::cmd("DEL").arg(&key).query::<i64>(&mut con) {
                    Ok(_) => {
                        expected.remove(&key);
                    }
                    Err(e) if is_oom(&e) => {}
                    Err(e) => push_mismatch(&mut report, format!("DEL {key}: {e}")),
                }
            }
            _ => {
                report.expires += 1;
                match redis::cmd("EXPIRE").arg(&key).arg(1).query::<i64>(&mut con) {
                    Ok(_) => {}
                    Err(e) if is_oom(&e) => {}
                    Err(e) => push_mismatch(&mut report, format!("EXPIRE {key}: {e}")),
                }
            }
        }
        report.ops += 1;
    }
    for (key, value) in &expected {
        check_get(&mut con, key, Some(value), &mut report);
    }
    report
}

fn session_key(prefix: &str, id: usize, idx: u64, drift: bool, reclaim: bool) -> String {
    if prefix == "session:" && drift && !reclaim {
        // New keys on the drifted schema, leaving the original generation in place.
        format!("{prefix}{id}:v2:{idx}")
    } else {
        format!("{prefix}{id}:{idx}")
    }
}

fn payload(prefix: &str, id: u64, idx: u64, drift: bool, rng: u64) -> Vec<u8> {
    if rng.is_multiple_of(7) {
        let mut out = Vec::with_capacity(256);
        let mut s = rng | 1;
        for _ in 0..256 {
            s = xorshift(s);
            out.push(s as u8);
        }
        return out;
    }
    let n = id * WINDOW + idx;
    if prefix == "session:" && drift {
        format!(
            r#"<session schema="2" id="{n}" origin_facility="GRU-NORTH" carrier_mode="EXPRESS-AIR" customs_status="CLEARED-DOMESTIC" token="{:016x}" notes="{}"/>"#,
            n,
            "PALLET-CLEARANCE ".repeat(220)
        )
        .into_bytes()
    } else if prefix == "blob:" {
        format!(
            r#"{{"kind":"blob","id":{n},"mime":"application/json","body":"{}"}}"#,
            r#"{"sku":"item","qty":1,"warehouse":"VCP-CENTRAL"}"#.repeat(16)
        )
        .into_bytes()
    } else if prefix == "order:" {
        format!(
            r#"{{"v":1,"order_id":{n},"user_id":{},"sku":"item-{}","qty":{},"status":"packed","locale":"pt-BR"}}"#,
            n % 10_000,
            n % 50,
            1 + n % 4
        )
        .into_bytes()
    } else {
        format!(
            r#"{{"v":1,"user_id":{n},"name":"Ana Silva","email":"user{n}@example.com","roles":["user","reader"],"locale":"pt-BR","theme":"dark","notes":"{}"}}"#,
            "session-profile ".repeat(240)
        )
        .into_bytes()
    }
}

fn check_get(con: &mut redis::Connection, key: &str, expected: Option<&[u8]>, report: &mut Report) {
    match redis::cmd("GET").arg(key).query::<Option<Vec<u8>>>(con) {
        Ok(Some(got)) => {
            if let Some(want) = expected.filter(|v| *v != got.as_slice()) {
                push_mismatch(
                    report,
                    format!("GET {key}: stored {} bytes, got {}", want.len(), got.len()),
                );
            }
        }
        Ok(None) => {}
        Err(e) => push_mismatch(report, format!("GET {key}: {e}")),
    }
}

fn push_mismatch(report: &mut Report, msg: String) {
    if report.mismatches.len() < 8 {
        report.mismatches.push(msg);
    }
}

fn is_oom(err: &redis::RedisError) -> bool {
    err.to_string().contains("OOM")
}

fn info_section(con: &mut redis::Connection, section: &str) -> String {
    redis::cmd("INFO").arg(section).query(con).unwrap()
}

fn field<'a>(info: &'a str, name: &str) -> &'a str {
    let prefix = format!("{name}:");
    info.lines()
        .find_map(|l| l.strip_prefix(&prefix))
        .unwrap_or_else(|| panic!("INFO missing {name}\n{info}"))
        .trim()
}

fn field_u64(info: &str, name: &str) -> u64 {
    field(info, name).parse().unwrap()
}

fn duration_ms(deadline: Instant, started: Instant) -> u128 {
    deadline.saturating_duration_since(started).as_millis()
}

fn xorshift(mut s: u64) -> u64 {
    s ^= s << 13;
    s ^= s >> 7;
    s ^= s << 17;
    s
}
