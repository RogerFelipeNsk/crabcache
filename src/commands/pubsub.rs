//! PUB/SUB commands: PUBLISH, SUBSCRIBE, UNSUBSCRIBE, PSUBSCRIBE, PUNSUBSCRIBE, PUBSUB.

use super::Ctx;
use crate::protocol::{Args, reply};
use crate::util::eq_ic;

pub fn publish(c: &mut Ctx, args: &Args) {
    let delivered = c.shared.pubsub.publish(args.get(1), args.get(2));
    reply::int(c.out, delivered as i64);
}

pub fn subscribe(c: &mut Ctx, args: &Args) {
    let channels: Vec<&[u8]> = args.iter().skip(1).collect();
    let (handle, entries) = c.shared.pubsub.subscribe(c.session.id, &channels);
    if let Some(h) = handle {
        c.session.pending_pubsub = Some(h);
    }
    if let Some((_, total)) = entries.last() {
        c.session.sub_count = *total;
    }
    for (ch, total) in entries {
        reply::push(c.out, 3, c.session.resp3);
        reply::bulk(c.out, b"subscribe");
        reply::bulk(c.out, &ch);
        reply::int(c.out, total as i64);
    }
}

pub fn unsubscribe(c: &mut Ctx, args: &Args) {
    let channels: Vec<&[u8]> = args.iter().skip(1).collect();
    let entries = c.shared.pubsub.unsubscribe(c.session.id, &channels);
    if let Some((_, total)) = entries.last() {
        c.session.sub_count = *total;
    }
    for (ch_opt, total) in entries {
        reply::push(c.out, 3, c.session.resp3);
        reply::bulk(c.out, b"unsubscribe");
        match ch_opt {
            Some(ch) => reply::bulk(c.out, &ch),
            None => reply::null(c.out, c.session.resp3),
        }
        reply::int(c.out, total as i64);
    }
}

pub fn psubscribe(c: &mut Ctx, args: &Args) {
    let patterns: Vec<&[u8]> = args.iter().skip(1).collect();
    let (handle, entries) = c.shared.pubsub.psubscribe(c.session.id, &patterns);
    if let Some(h) = handle {
        c.session.pending_pubsub = Some(h);
    }
    if let Some((_, total)) = entries.last() {
        c.session.sub_count = *total;
    }
    for (pat, total) in entries {
        reply::push(c.out, 3, c.session.resp3);
        reply::bulk(c.out, b"psubscribe");
        reply::bulk(c.out, &pat);
        reply::int(c.out, total as i64);
    }
}

pub fn punsubscribe(c: &mut Ctx, args: &Args) {
    let patterns: Vec<&[u8]> = args.iter().skip(1).collect();
    let entries = c.shared.pubsub.punsubscribe(c.session.id, &patterns);
    if let Some((_, total)) = entries.last() {
        c.session.sub_count = *total;
    }
    for (pat_opt, total) in entries {
        reply::push(c.out, 3, c.session.resp3);
        reply::bulk(c.out, b"punsubscribe");
        match pat_opt {
            Some(pat) => reply::bulk(c.out, &pat),
            None => reply::null(c.out, c.session.resp3),
        }
        reply::int(c.out, total as i64);
    }
}

pub fn pubsub(c: &mut Ctx, args: &Args) {
    let sub = args.get(1);
    if eq_ic(sub, "CHANNELS") {
        if args.len() > 3 {
            return reply::error(
                c.out,
                "ERR unknown subcommand or wrong number of arguments for 'CHANNELS'. Try PUBSUB HELP.",
            );
        }
        let pattern = (args.len() == 3).then(|| args.get(2));
        let channels = c.shared.pubsub.channels(pattern);
        reply::array(c.out, channels.len());
        for ch in channels {
            reply::bulk(c.out, &ch);
        }
    } else if eq_ic(sub, "NUMSUB") {
        let channels: Vec<&[u8]> = args.iter().skip(2).collect();
        let counts = c.shared.pubsub.numsub(&channels);
        reply::array(c.out, counts.len() * 2);
        for (ch, count) in counts {
            reply::bulk(c.out, &ch);
            reply::int(c.out, count as i64);
        }
    } else if eq_ic(sub, "NUMPAT") {
        if args.len() != 2 {
            return reply::wrong_arity(c.out, "pubsub|numpat");
        }
        reply::int(c.out, c.shared.pubsub.numpat() as i64);
    } else {
        reply::error(
            c.out,
            &format!(
                "ERR unknown subcommand '{}'. Try PUBSUB HELP.",
                String::from_utf8_lossy(sub)
            ),
        );
    }
}
