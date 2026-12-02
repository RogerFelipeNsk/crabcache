//! Stale-While-Revalidate (`SW.SET` / `SW.GET`): atomic single-lease stampede protection.

use super::strings::{CORRUPT, commit, oom, reply_packed, reply_read_value, store};
use super::{Args, Ctx};
use crate::persistence::WalOp;
use crate::protocol::reply;
use crate::store::{Entry, SwrMeta, SwrState, entry::ENTRY_OVERHEAD};
use crate::util::{eq_ic, parse_i64};

const DEFAULT_LEASE_MS: i64 = 5000;

/// `SW.SET key value SOFT <soft_ms> HARD <hard_ms> [LEASE <lease_ms>]`
pub fn sw_set(c: &mut Ctx, args: &Args) {
    if !(args.len() == 7 || args.len() == 9) {
        return reply::wrong_arity(c.out, "sw.set");
    }

    let (mut soft_ms, mut hard_ms, mut lease_ms): (Option<i64>, Option<i64>, Option<i64>) =
        (None, None, None);
    let mut i = 3;
    while i < args.len() {
        let opt = args.get(i);
        let Some(val) = parse_i64(args.get(i + 1)) else {
            return reply::not_integer(c.out);
        };
        if eq_ic(opt, "SOFT") && soft_ms.is_none() {
            soft_ms = Some(val);
        } else if eq_ic(opt, "HARD") && hard_ms.is_none() {
            hard_ms = Some(val);
        } else if eq_ic(opt, "LEASE") && lease_ms.is_none() {
            lease_ms = Some(val);
        } else {
            return reply::syntax_error(c.out);
        }
        i += 2;
    }

    let (Some(soft), Some(hard)) = (soft_ms, hard_ms) else {
        return reply::syntax_error(c.out);
    };
    let lease = lease_ms.unwrap_or(DEFAULT_LEASE_MS);
    if soft <= 0 || hard < soft || lease < 0 {
        return reply::error(c.out, "ERR invalid SWR TTL or lease");
    }

    let key = args.get(1);
    let value = args.get(2);
    let soft_expire_at = c.clock.ms.saturating_add(soft as u64);
    let hard_expire_at = c.clock.ms.saturating_add(hard as u64);

    let e = Entry::new(key, value, hard_expire_at, 0);
    if let Err(err) = c.db.admit_prefix(key, e.mem_usage(), c.clock) {
        return oom(c.out, err);
    }
    let (mut g, h) = c.db.lock_key(key);
    if let Err(err) = g.admit(e.mem_usage(), c.clock) {
        return oom(c.out, err);
    }
    store(&mut g, h, e, false, c.clock);
    let meta = SwrMeta {
        soft_expire_at,
        lease_ms: lease as u64,
        refresh_lease_until: 0,
    };
    g.set_swr(key, meta);
    drop(g);

    commit(
        c,
        WalOp::SwSet {
            key: key.to_vec(),
            value: value.to_vec(),
            soft_expire_at,
            hard_expire_at,
            lease_ms: lease as u64,
        },
    );
    reply::ok(c.out);
}

/// `SW.GET key` -> `[value_or_nil, "fresh" | "refresh" | "stale" | "miss"]`
pub fn sw_get(c: &mut Ctx, args: &Args) {
    let key = args.get(1);
    let (mut g, h) = c.db.lock_key(key);
    if let Some(i) = g.lookup(h, key, c.clock.ms) {
        g.stats.hits += 1;
        g.record_prefix_hit(key);
        let p = g.policy();
        g.touch(i, p, c.clock);
        let state = g.check_swr_and_grant_lease(key, c.clock.ms);
        reply::array(c.out, 2);
        reply_read_value(c.db, c.out, g, i, c.clock);
        reply::bulk(c.out, state_label(state));
        return;
    }

    if g.has_spilled()
        && g.lookup_spilled(key, c.clock.ms)
        && let Some(loc) = g.spilled_loc(key).cloned()
    {
        let Ok(rec) = g.read_spilled_loc(&loc, key) else {
            return reply::error(c.out, CORRUPT);
        };
        g.stats.hits += 1;
        g.record_prefix_hit(key);
        let p = g.policy();
        g.touch_spilled(key, p, c.clock);
        let state = g.check_swr_and_grant_lease(key, c.clock.ms);
        reply::array(c.out, 2);
        let ok = if let Some(pk) = loc.packed {
            reply_packed(c.db, c.out, pk, &rec.stored)
        } else {
            reply::bulk(c.out, &rec.stored);
            true
        };
        if !ok {
            return;
        }
        reply::bulk(c.out, state_label(state));
        let est_mem = key.len() + rec.stored.len() + ENTRY_OVERHEAD + 20;
        if g.can_promote_spilled(key, est_mem) {
            g.promote_spilled(h, key, rec, c.clock);
        }
        return;
    }

    g.stats.misses += 1;
    g.record_prefix_miss(key);
    if g.lookup_object(h, key, c.clock.ms).is_some() {
        return reply::wrong_type(c.out);
    }
    reply::array(c.out, 2);
    reply::null(c.out, c.session.resp3);
    reply::bulk(c.out, b"miss");
}

fn state_label(state: SwrState) -> &'static [u8] {
    match state {
        SwrState::Fresh => b"fresh",
        SwrState::Refresh => b"refresh",
        SwrState::Stale => b"stale",
    }
}
