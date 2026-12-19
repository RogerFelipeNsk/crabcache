//! Entry points for the cargo-fuzz targets in `fuzz/`. Compiled only with the `fuzzing` feature.
//!
//! Each function takes arbitrary bytes and must return normally: invalid input has to surface as an
//! `Err`, never as a panic, an unbounded allocation or a hang. The snapshot and WAL formats end in a
//! CRC32C, so a mutation-based fuzzer would almost always die at the checksum. The wrappers below
//! therefore repair the checksum for most inputs (selected by the first byte) so the structural
//! parsers behind it get exercised too.

use crate::persistence::crc::crc32c;
use crate::persistence::{snapshot, wal};
use crate::protocol::parser::{Limits, Parsed, Parser};
use crate::store::{Db, Policy};

/// Feeds `data` to the RESP request parser in chunks, the way a socket would deliver it, and checks the
/// invariants the connection loop relies on. The first two bytes pick the limits and the chunk size.
pub fn parse_resp(data: &[u8]) {
    let [cfg, chunk_cfg, rest @ ..] = data else {
        return;
    };
    let lim = if cfg & 1 == 0 {
        Limits::default()
    } else {
        Limits {
            max_bulk_len: 1 << (cfg >> 4),
            max_multibulk_len: 1 + (*cfg as usize & 0x0e),
            max_inline_len: 8 << (cfg >> 5),
        }
    };
    let chunk = 1 + (*chunk_cfg as usize % 64);
    let mut parser = Parser::new();
    let mut buf: Vec<u8> = Vec::new();
    for piece in rest.chunks(chunk) {
        buf.extend_from_slice(piece);
        // A pipelined buffer may hold several commands; drain them like the connection loop does.
        loop {
            match parser.parse(&buf, &lim) {
                Ok(Parsed::Command { consumed, inline }) => {
                    assert!(consumed <= buf.len(), "consumed past the buffer");
                    let limit = if inline {
                        parser.scratch.len()
                    } else {
                        buf.len()
                    };
                    for &(start, end) in &parser.args {
                        assert!(start <= end && end <= limit, "argument range out of bounds");
                    }
                    buf.drain(..consumed);
                }
                Ok(Parsed::Empty { consumed }) => {
                    assert!(
                        consumed > 0 && consumed <= buf.len(),
                        "bad empty consumption"
                    );
                    buf.drain(..consumed);
                }
                Ok(Parsed::Incomplete) => break,
                Err(_) => {
                    // The connection is closed on a protocol error; start over like a new connection.
                    parser = Parser::new();
                    buf.clear();
                    break;
                }
            }
        }
    }
}

/// Loads `data` as a `.crab` snapshot into a fresh database. With the low bit of the first byte clear,
/// the trailing checksum is recomputed so the body parser is reached.
pub fn load_snapshot(data: &[u8]) {
    let Some((&mode, body)) = data.split_first() else {
        return;
    };
    let db = Db::new(4, 0, Policy::NoEviction, 5);
    if mode & 1 == 0 {
        let mut fixed = body.to_vec();
        let crc = crc32c(&fixed);
        fixed.extend_from_slice(&crc.to_le_bytes());
        let _ = snapshot::load_snapshot_bytes(&db, &fixed);
    } else {
        let _ = snapshot::load_snapshot_bytes(&db, body);
    }
}

/// Replays `data` as a WAL segment. Mode 0 replays the bytes as they are. Mode 1 wraps the body in one
/// well-formed frame (valid length and checksum). Mode 2 does the same and appends the rest of the input
/// unframed, which models a torn tail after a crash.
pub fn replay_wal(data: &[u8]) {
    let Some((&mode, body)) = data.split_first() else {
        return;
    };
    let mut bytes = Vec::new();
    match mode % 3 {
        0 => bytes.extend_from_slice(body),
        1 => push_frame(&mut bytes, body),
        _ => {
            let (framed, tail) = body.split_at(body.len() / 2);
            push_frame(&mut bytes, framed);
            bytes.extend_from_slice(tail);
        }
    }
    let path = std::env::temp_dir().join(format!("crabcache-fuzz-wal-{}", std::process::id()));
    if std::fs::write(&path, &bytes).is_err() {
        return;
    }
    let db = Db::new(4, 0, Policy::NoEviction, 5);
    let _ = wal::replay(&path, &db, 0);
    let _ = std::fs::remove_file(&path);
}

fn push_frame(out: &mut Vec<u8>, body: &[u8]) {
    // `len` counts every byte after itself: body (epoch | op | payload) plus the 4-byte checksum.
    out.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
    out.extend_from_slice(body);
    out.extend_from_slice(&crc32c(body).to_le_bytes());
}

/// Decompresses `data` as a CrabPack value. Layout: `mode | original_len:u32 | dict_len:u8 | dict | stored`.
/// An even mode uses LZ4; an odd mode installs `dict` as zstd dictionary 1 and uses it.
pub fn decompress_packed(data: &[u8]) {
    use crate::store::compress::{Codec, StoredDict};
    use crate::store::entry::{LZ4_DICT_ID, Packed};

    let [mode, l0, l1, l2, l3, dict_len, rest @ ..] = data else {
        return;
    };
    let original_len = u32::from_le_bytes([*l0, *l1, *l2, *l3]);
    let codec = Codec::new(true, 0, 64);
    let (dict_id, stored) = if mode & 1 == 0 {
        (LZ4_DICT_ID, rest)
    } else {
        let n = (*dict_len as usize).min(rest.len());
        let (raw, stored) = rest.split_at(n);
        let image = StoredDict {
            id: 1,
            version: 1,
            level: 3,
            retired: false,
            trained_ratio: 0.0,
            prefix: Vec::new(),
            raw: raw.to_vec(),
        };
        if codec.restore_dicts(vec![image]).is_err() {
            return;
        }
        (1, stored)
    };
    let packed = Packed {
        dict: dict_id,
        original_len,
    };
    let mut out = Vec::new();
    let _ = codec.append_packed(packed, stored, &mut out);
    let _ = codec.with_packed_value(packed, stored, |v| v.len());
}
