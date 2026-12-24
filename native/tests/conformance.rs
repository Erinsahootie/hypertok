// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//
// Runs every vector in ../../conformance/vectors_f1_f2.json (51 golden,
// 3 tolerance, 52 negative = 106) against this crate. Std-only: the
// JSON is mined with a minimal extractor (id / hex / expected_error /
// base_tree_hex / connection fields), no JSON dependency. Golden and
// tolerance vectors must decode and re-encode byte-identically;
// negative vectors must fail with the named error and connection fate,
// and diff negatives must leave the base tree unchanged.

use hypertok_core::{
    apply_diff, decode_diff, decode_event, decode_frame_exact, decode_varint, encode_diff,
    encode_event, validate_site_frame, varint_bytes, ConnectionFate, Node, SiteFrame, Tag, Value,
};

struct Vector {
    id: String,
    hex: String,
    expected_error: Option<String>,
    base_tree_hex: Option<String>,
    connection: Option<String>,
}

fn field(segment: &str, name: &str) -> Option<String> {
    let needle = format!("\"{name}\": \"");
    let start = segment.find(&needle)? + needle.len();
    let end = segment[start..].find('"')? + start;
    Some(segment[start..end].to_owned())
}

fn load_vectors() -> Vec<Vector> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../conformance/vectors_f1_f2.json"
    );
    let text = std::fs::read_to_string(path).expect("read vectors_f1_f2.json");
    let mut starts = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find("\"id\": \"") {
        // Vector ids look like f1-.../f2-...; decoded payloads also
        // contain "id" fields (diff targets), which are not vectors.
        let value_start = from + i + "\"id\": \"".len();
        if text[value_start..].starts_with("f1-") || text[value_start..].starts_with("f2-") {
            starts.push(from + i);
        }
        from += i + 1;
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, &start)| {
            let end = starts.get(i + 1).copied().unwrap_or(text.len());
            let segment = &text[start..end];
            Vector {
                id: field(segment, "id").expect("vector id"),
                hex: field(segment, "hex").expect("vector hex"),
                expected_error: field(segment, "expected_error"),
                base_tree_hex: field(segment, "base_tree_hex"),
                connection: field(segment, "connection"),
            }
        })
        .collect()
}

fn unhex(hex: &str) -> Vec<u8> {
    assert_eq!(hex.len() % 2, 0, "odd hex length");
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex byte"))
        .collect()
}

fn check_fate(v: &Vector, fate: ConnectionFate) {
    if let Some(connection) = &v.connection {
        let want = match connection.as_str() {
            "close" => ConnectionFate::Close,
            "stay-open" => ConnectionFate::StayOpen,
            other => panic!("{}: unknown connection fate {other}", v.id),
        };
        assert_eq!(fate, want, "{}: connection fate", v.id);
    }
}

/// Run one vector; on success returns Ok, on rejection the error.
fn run(v: &Vector) -> Result<(), hypertok_core::Error> {
    let bytes = unhex(&v.hex);
    if v.id.contains("-varint-") {
        let (value, consumed) = decode_varint(&bytes)?;
        assert_eq!(consumed, bytes.len(), "{}: varint consumption", v.id);
        assert_eq!(varint_bytes(value), bytes, "{}: varint re-encode", v.id);
    } else if v.id.contains("-value-") {
        let value = Value::decode_exact(&bytes)?;
        assert_eq!(value.encode()?, bytes, "{}: value re-encode", v.id);
    } else if v.id.contains("-frame-") {
        let frame = decode_frame_exact(&bytes)?;
        let site = validate_site_frame(&frame)?;
        assert_eq!(frame.encode()?, bytes, "{}: frame re-encode", v.id);
        // Spot-check tolerance semantics beyond byte identity.
        match v.id.as_str() {
            "f1-frame-010" => assert_eq!(
                site,
                SiteFrame::Ignored { frame_type: 200 },
                "experimental frame must be ignored"
            ),
            "f1-frame-006" => match site {
                SiteFrame::Error(info) => {
                    assert_eq!(info.code, 13);
                    assert_eq!(info.name, "handler_unknown");
                }
                other => panic!("f1-frame-006: expected ERROR, got {other:?}"),
            },
            "f1-frame-011" => match site {
                SiteFrame::Error(info) => {
                    assert_eq!(info.code, 15, "unknown ERROR prefix maps to internal");
                    assert_eq!(info.name, "internal");
                }
                other => panic!("f1-frame-011: expected ERROR, got {other:?}"),
            },
            _ => {}
        }
    } else if v.id.contains("-event-") {
        let event = decode_event(&bytes)?;
        assert_eq!(encode_event(&event)?, bytes, "{}: event re-encode", v.id);
    } else if v.id.contains("-node-") {
        let node = Node::decode_exact(&bytes)?;
        assert_eq!(node.encode()?, bytes, "{}: node re-encode", v.id);
        if v.id == "f2-node-008" {
            assert_eq!(node.tag, Tag::Id(12), "future tag id preserved");
            assert!(!node.tag.is_known());
        }
    } else if v.id.contains("-diff-") {
        let ops = decode_diff(&bytes)?;
        if let Some(base_hex) = &v.base_tree_hex {
            let base = Node::decode_exact(&unhex(base_hex))?;
            let before = base.encode()?;
            let result = apply_diff(&base, &ops);
            // Atomicity: base is untouched whatever happens.
            assert_eq!(base.encode()?, before, "{}: base tree mutated", v.id);
            result?;
        } else {
            assert_eq!(encode_diff(&ops)?, bytes, "{}: diff re-encode", v.id);
        }
    } else {
        panic!("{}: no decoder dispatched for this vector id", v.id);
    }
    Ok(())
}

#[test]
fn all_f1_f2_vectors() {
    let vectors = load_vectors();
    assert_eq!(
        vectors.len(),
        106,
        "expected 51 golden + 3 tolerance + 52 negative"
    );
    let (mut accepted, mut rejected) = (0, 0);
    for v in &vectors {
        match (&v.expected_error, run(v)) {
            (None, Ok(())) => accepted += 1,
            (None, Err(e)) => panic!("{}: golden/tolerance vector rejected: {e}", v.id),
            (Some(want), Err(e)) => {
                assert_eq!(e.name(), want.as_str(), "{}: wrong error", v.id);
                check_fate(v, e.connection_fate());
                rejected += 1;
            }
            (Some(want), Ok(())) => {
                panic!("{}: negative vector accepted, wanted {want}", v.id)
            }
        }
    }
    assert_eq!(accepted, 54, "51 golden + 3 tolerance");
    assert_eq!(rejected, 52, "negative vectors");
}
