// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//
// Behaviour beyond the conformance vectors: round-trips, boundary
// limits (at limit and limit+1), atomic diff apply, diff equivalence,
// and no-panic sweeps over truncated/flipped/random input.

use std::collections::BTreeMap;

use hypertok_core::wire::*;
use hypertok_core::{
    apply_diff, apply_diff_in_place, decode_diff, decode_event, decode_frame, decode_frame_exact,
    decode_varint, diff_trees, encode_diff, encode_error_payload, encode_event, encode_frame,
    error_payload_for, parse_error_payload, validate_site_frame, varint_bytes, zigzag_decode,
    zigzag_encode, ConnectionFate, Error, Event, Node, Op, SiteFrame, Tag, Value,
};

fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn err_name<T: std::fmt::Debug>(r: Result<T, Error>) -> &'static str {
    r.expect_err("expected an error").name()
}

// ------------------------------------------------------------ varint/value

#[test]
fn varint_and_zigzag_boundaries() {
    for n in [0, 1, 63, 127, 128, 300, 16_384, 1 << 32, u64::MAX] {
        let bytes = varint_bytes(n);
        assert_eq!(decode_varint(&bytes).unwrap(), (n, bytes.len()));
    }
    for n in [0, -1, 1, -64, 63, i64::MIN, i64::MAX] {
        assert_eq!(zigzag_decode(zigzag_encode(n)), n);
    }
    assert_eq!(err_name(decode_varint(&[])), "malformed");
    assert_eq!(err_name(decode_varint(&[0x80])), "malformed"); // truncated
    assert_eq!(err_name(decode_varint(&[0x80, 0x00])), "malformed"); // non-minimal
    assert_eq!(err_name(decode_varint(&[0xff; 10])), "malformed"); // overflow
}

#[test]
fn value_roundtrips_and_encode_refusals() {
    let values = [
        Value::Null,
        Value::Bool(true),
        Value::Int(i64::MIN),
        Value::Int(i64::MAX),
        Value::Float(3.25),
        Value::Float(-0.5),
        Value::Str("héllo\0world".into()), // general strings may contain NUL
        Value::List(vec![Value::Int(1), Value::List(vec![Value::Null])]),
    ];
    for v in &values {
        assert_eq!(&Value::decode_exact(&v.encode().unwrap()).unwrap(), v);
    }
    // -0.0 encodes as +0.0; NaN/Inf are refused, never wrapped.
    assert_eq!(
        Value::Float(-0.0).encode().unwrap(),
        Value::Float(0.0).encode().unwrap()
    );
    assert_eq!(err_name(Value::Float(f64::NAN).encode()), "malformed");
    assert_eq!(err_name(Value::Float(f64::INFINITY).encode()), "malformed");
    assert_eq!(
        err_name(Value::Float(f64::NEG_INFINITY).encode()),
        "malformed"
    );
    // Trailing bytes and reserved tags fail closed.
    assert_eq!(err_name(Value::decode_exact(&[0, 0])), "malformed");
    assert_eq!(err_name(Value::decode_exact(&[6, 0])), "malformed");
}

#[test]
fn value_depth_and_size_boundaries() {
    // 64 nested lists around null: at the limit, accepted both ways.
    let mut deep = Value::Null;
    for _ in 0..MAX_VALUE_DEPTH {
        deep = Value::List(vec![deep]);
    }
    let bytes = deep.encode().unwrap();
    assert_eq!(Value::decode_exact(&bytes).unwrap(), deep);
    // 65: too_large on encode and on decode.
    let too_deep = Value::List(vec![deep]);
    assert_eq!(err_name(too_deep.encode()), "too_large");
    let mut raw = Vec::new();
    for _ in 0..65 {
        raw.extend_from_slice(&[5, 1]);
    }
    raw.push(0);
    assert_eq!(err_name(Value::decode_exact(&raw)), "too_large");
    // String at cap accepted, cap+1 refused before reading a body.
    let at_cap = Value::Str("a".repeat(MAX_STRING_BYTES));
    assert!(at_cap.encode().is_ok());
    let over = Value::Str("a".repeat(MAX_STRING_BYTES + 1));
    assert_eq!(err_name(over.encode()), "too_large");
    // List count cap.
    let big = Value::List(vec![Value::Null; MAX_LIST_COUNT + 1]);
    assert_eq!(err_name(big.encode()), "too_large");
}

// ------------------------------------------------------------------- frames

#[test]
fn frame_stream_prefix_and_tolerance() {
    let ping = encode_frame(9, &[]).unwrap();
    let pong = encode_frame(10, &[]).unwrap();
    let stream = [ping.clone(), pong].concat();
    let (frame, consumed) = decode_frame(&stream).unwrap();
    assert_eq!(consumed, ping.len());
    assert_eq!(validate_site_frame(&frame).unwrap(), SiteFrame::Ping);
    let (frame2, _) = decode_frame(&stream[consumed..]).unwrap();
    assert_eq!(validate_site_frame(&frame2).unwrap(), SiteFrame::Pong);
    // Exact decode rejects the second frame as trailing bytes.
    assert_eq!(err_name(decode_frame_exact(&stream)), "malformed");

    // Experimental type: ignored, stay open. Allocated wrong role:
    // unsupported, stay open. Unallocated 17..=127: unsupported, close.
    let exp = decode_frame_exact(&encode_frame(200, &[1, 2]).unwrap()).unwrap();
    assert_eq!(
        validate_site_frame(&exp).unwrap(),
        SiteFrame::Ignored { frame_type: 200 }
    );
    for (t, fate) in [
        (33u8, ConnectionFate::StayOpen), // SNAPSHOT on a site session
        (2, ConnectionFate::StayOpen),    // RESOLVE
        (17, ConnectionFate::Close),
        (96, ConnectionFate::Close),
        (127, ConnectionFate::Close),
    ] {
        let f = decode_frame_exact(&encode_frame(t, &[]).unwrap()).unwrap();
        let e = validate_site_frame(&f).expect_err("must reject");
        assert_eq!(e.name(), "unsupported_frame", "type {t}");
        assert_eq!(e.connection_fate(), fate, "type {t}");
    }
    assert_eq!(err_name(encode_frame(0, &[])), "malformed");
}

#[test]
fn frame_payload_limit_boundary() {
    let at_cap = encode_frame(200, &vec![0u8; MAX_FRAME_PAYLOAD]).unwrap();
    let frame = decode_frame_exact(&at_cap).unwrap();
    assert_eq!(frame.payload.len(), MAX_FRAME_PAYLOAD);
    assert_eq!(
        err_name(encode_frame(200, &vec![0u8; MAX_FRAME_PAYLOAD + 1])),
        "too_large"
    );
    // Declared over-cap length is rejected from the header alone.
    let mut header = vec![b'H', b'T', 1, 5];
    header.extend_from_slice(&varint_bytes(MAX_FRAME_PAYLOAD as u64 + 1));
    assert_eq!(err_name(decode_frame(&header)), "too_large");
}

#[test]
fn error_payload_roundtrip_and_sanitising() {
    let payload = encode_error_payload(13, "no handler 'nope'").unwrap();
    let info = parse_error_payload(&payload).unwrap();
    assert_eq!(info.code, 13);
    assert_eq!(info.name, "handler_unknown");
    assert_eq!(info.detail, "no handler 'nope'");
    assert_eq!(err_name(encode_error_payload(0, "ok")), "malformed");
    assert_eq!(err_name(encode_error_payload(99, "x")), "malformed");
    assert_eq!(err_name(encode_error_payload(3, "bad\nline")), "malformed");
    // Peer-controlled detail (unknown op name with a newline) is
    // sanitised and truncated so the ERROR frame itself stays legal.
    let err = Error::DiffConflict(format!("unknown diff op 'a\nb{}'", "x".repeat(5000)));
    let payload = error_payload_for(&err);
    let info = parse_error_payload(&payload).unwrap();
    assert_eq!(info.code, 17);
    assert!(!info.raw.contains('\n'));
    assert!(info.raw.len() <= MAX_ERROR_BYTES);
}

// -------------------------------------------------------------------- event

#[test]
fn event_encode_sorts_and_validates() {
    let mut inputs = BTreeMap::new();
    inputs.insert("qty".to_owned(), Value::Int(2));
    inputs.insert("new_item".to_owned(), Value::Str("ship it".into()));
    let event = Event {
        handler: "add".into(),
        inputs,
    };
    // Golden f1-event-002, keys ascending regardless of insertion order.
    assert_eq!(
        encode_event(&event).unwrap(),
        unhex("0361646402086e65775f6974656d040773686970206974037174790204")
    );
    assert_eq!(decode_event(&encode_event(&event).unwrap()).unwrap(), event);
    let empty = Event {
        handler: String::new(),
        inputs: BTreeMap::new(),
    };
    assert_eq!(err_name(encode_event(&empty)), "handler_unknown");
}

// --------------------------------------------------------------------- tree

#[test]
fn tree_constructed_golden_and_unknown_preservation() {
    // Golden f2-node-004 built by hand must match byte-exactly.
    let button = Node::new(Tag::from_name("button"), "inc")
        .with_prop("on_click", Value::Str("inc".into()))
        .with_prop("gap", Value::Int(8))
        .with_text("+1");
    assert_eq!(
        button.encode().unwrap(),
        unhex("0503696e6302036761700210086f6e5f636c69636b0403696e6304022b3100")
    );
    // Unknown tag id, escape tag, unknown prop: preserved identically.
    let weird = Node::new(Tag::Id(200), "x")
        .with_prop("future_prop", Value::List(vec![Value::Int(1)]))
        .with_child(Node::new(Tag::Named("carousel".into()), "").with_text("one"));
    let bytes = weird.encode().unwrap();
    assert_eq!(Node::decode_exact(&bytes).unwrap(), weird);
    // Empty-string text and null text are distinct.
    let empty = Node::new(Tag::from_name("text"), "t").with_text("");
    let null = Node::new(Tag::from_name("text"), "t");
    assert_ne!(empty.encode().unwrap(), null.encode().unwrap());
    assert_eq!(
        Node::decode_exact(&empty.encode().unwrap()).unwrap().text,
        Some(String::new())
    );
    assert_eq!(
        Node::decode_exact(&null.encode().unwrap()).unwrap().text,
        None
    );
    // Encode-side refusals mirror decode-side ones.
    let dup = Node::new(Tag::from_name("column"), "")
        .with_child(Node::new(Tag::from_name("text"), "a"))
        .with_child(Node::new(Tag::from_name("text"), "a"));
    assert_eq!(err_name(dup.encode()), "malformed");
    let escape_known = Node::new(Tag::Named("button".into()), "b");
    assert_eq!(err_name(escape_known.encode()), "malformed");
    let bad_id = Node::new(Tag::from_name("text"), "a\0b");
    assert_eq!(err_name(bad_id.encode()), "malformed");
}

#[test]
fn tree_limit_boundaries() {
    // Depth 64 accepted, 65 refused (encode and decode via vectors).
    let mut node = Node::new(Tag::from_name("text"), "").with_text("leaf");
    for _ in 1..MAX_TREE_DEPTH {
        node = Node::new(Tag::from_name("column"), "").with_child(node);
    }
    let bytes = node.encode().unwrap();
    assert_eq!(Node::decode_exact(&bytes).unwrap(), node);
    let too_deep = Node::new(Tag::from_name("column"), "").with_child(node);
    assert_eq!(err_name(too_deep.encode()), "too_large");

    // Props 64 / children 1000 at the limit.
    let mut wide = Node::new(Tag::from_name("column"), "root");
    for i in 0..MAX_PROPS_PER_NODE {
        wide.props.insert(format!("p{i:02}"), Value::Int(i as i64));
    }
    for _ in 0..MAX_CHILDREN_PER_NODE {
        wide.children.push(Node::new(Tag::from_name("spacer"), ""));
    }
    assert_eq!(Node::decode_exact(&wide.encode().unwrap()).unwrap(), wide);
    wide.props.insert("p64".into(), Value::Null);
    assert_eq!(err_name(wide.encode()), "too_large");

    // Exactly 10,000 nodes: root + 99 groups of 100 leaves.
    let mut root = Node::new(Tag::from_name("page"), "");
    for _ in 0..99 {
        let mut group = Node::new(Tag::from_name("column"), "");
        for _ in 0..100 {
            group.children.push(Node::new(Tag::from_name("spacer"), ""));
        }
        root.children.push(group);
    }
    assert_eq!(root.node_count(), MAX_TREE_NODES);
    assert_eq!(Node::decode_exact(&root.encode().unwrap()).unwrap(), root);
}

// --------------------------------------------------------------------- diff

fn counter_tree() -> Node {
    // Golden f2-node-001 (257 B).
    Node::decode_exact(&unhex(
        "000001057469746c650407436f756e7465720001010001036761700218000603000004104879706572546f6b20636f756e746572000405636f756e74000408436f756e743a20300002000103676170021000030503696e6301086f6e5f636c69636b0403696e6304022b3100050364656301086f6e5f636c69636b040364656304022d31000505726573657401086f6e5f636c69636b04057265736574040552657365740006086e65775f6974656d010b706c616365686f6c64657204084e6577206974656d0000050361646401086f6e5f636c69636b04036164640408416464206974656d0007056974656d73000001080000040a6669727374206974656d00",
    ))
    .unwrap()
}

#[test]
fn counter_click_diff_is_31_bytes() {
    let tree = counter_tree();
    assert_eq!(
        tree.find("count").unwrap().text.as_deref(),
        Some("Count: 0")
    );
    let ops = vec![Op::SetText {
        id: "count".into(),
        text: Some("Count: 1".into()),
    }];
    let frame = encode_frame(6, &encode_diff(&ops).unwrap()).unwrap();
    // Golden f1-frame-009.
    assert_eq!(
        frame,
        unhex("485401061a01087365745f7465787405636f756e740408436f756e743a2031")
    );
    assert_eq!(frame.len(), 31);
    let next = apply_diff(&tree, &ops).unwrap();
    assert_eq!(
        next.find("count").unwrap().text.as_deref(),
        Some("Count: 1")
    );
    // Original untouched (validate-on-copy).
    assert_eq!(
        tree.find("count").unwrap().text.as_deref(),
        Some("Count: 0")
    );
}

#[test]
fn diff_ops_roundtrip() {
    let ops = vec![
        Op::SetText {
            id: "a".into(),
            text: None,
        },
        Op::SetProp {
            id: "b".into(),
            key: "disabled".into(),
            value: Value::Null,
        },
        Op::ReplaceChildren {
            id: "items".into(),
            children: vec![Node::new(Tag::from_name("item"), "i1").with_text("x")],
        },
        Op::SetText {
            id: "i1".into(),
            text: Some("y".into()),
        },
        Op::ReplaceRoot {
            node: Node::new(Tag::from_name("page"), ""),
        },
    ];
    assert_eq!(decode_diff(&encode_diff(&ops).unwrap()).unwrap(), ops);
    assert_eq!(decode_diff(&encode_diff(&[]).unwrap()).unwrap(), vec![]);
    // Encode-side shape refusals.
    let bad = vec![Op::SetText {
        id: String::new(),
        text: None,
    }];
    assert_eq!(err_name(encode_diff(&bad)), "malformed");
}

#[test]
fn diff_apply_is_atomic() {
    let mut tree = counter_tree();
    let before = tree.clone();
    // First op valid, second targets a missing node: nothing applies.
    let ops = vec![
        Op::SetText {
            id: "count".into(),
            text: Some("Count: 99".into()),
        },
        Op::SetText {
            id: "missing".into(),
            text: Some("x".into()),
        },
    ];
    let e = apply_diff_in_place(&mut tree, &ops).expect_err("must fail");
    assert_eq!(e.name(), "unknown_node");
    assert_eq!(e.connection_fate(), ConnectionFate::StayOpen);
    assert_eq!(tree, before, "failed diff must leave the tree identical");

    // set_prop creating a 65th prop: resulting tree violates limits.
    let mut node = Node::new(Tag::from_name("text"), "t");
    for i in 0..MAX_PROPS_PER_NODE {
        node.props.insert(format!("p{i:02}"), Value::Null);
    }
    let ops = vec![Op::SetProp {
        id: "t".into(),
        key: "one_more".into(),
        value: Value::Null,
    }];
    assert_eq!(err_name(apply_diff(&node, &ops)), "diff_conflict");
    // ...but overwriting an existing prop at the cap is fine.
    let ops = vec![Op::SetProp {
        id: "t".into(),
        key: "p00".into(),
        value: Value::Int(1),
    }];
    assert!(apply_diff(&node, &ops).is_ok());

    // replace_children pushing depth past 64: diff_conflict.
    let mut deep = Node::new(Tag::from_name("text"), "").with_text("leaf");
    for _ in 1..MAX_TREE_DEPTH {
        deep = Node::new(Tag::from_name("column"), "").with_child(deep);
    }
    let host = Node::new(Tag::from_name("page"), "")
        .with_child(Node::new(Tag::from_name("column"), "slot"));
    let ops = vec![Op::ReplaceChildren {
        id: "slot".into(),
        children: vec![deep],
    }];
    assert_eq!(err_name(apply_diff(&host, &ops)), "diff_conflict");
}

#[test]
fn diff_equivalence() {
    let base = counter_tree();
    let mut cases: Vec<Node> = Vec::new();
    // Text change.
    let mut n = base.clone();
    n.find_mut("count").unwrap().text = Some("Count: 7".into());
    cases.push(n);
    // Prop added + changed.
    let mut n = base.clone();
    n.find_mut("inc")
        .unwrap()
        .props
        .insert("disabled".into(), Value::Bool(true));
    cases.push(n);
    // Prop removed (no remove_prop op: must fall back, still equivalent).
    let mut n = base.clone();
    n.find_mut("inc").unwrap().props.remove("on_click");
    cases.push(n);
    // Child added to addressed list.
    let mut n = base.clone();
    n.find_mut("items")
        .unwrap()
        .children
        .push(Node::new(Tag::from_name("item"), "").with_text("ship it"));
    cases.push(n);
    // Tag change deep in the tree.
    let mut n = base.clone();
    n.find_mut("count").unwrap().tag = Tag::from_name("heading");
    cases.push(n);
    // Node moved between parents (transient duplicate id if done naively).
    let mut n = base.clone();
    let moved = n.find_mut("items").unwrap().children.remove(0);
    n.children[0].children.push(moved);
    cases.push(n);
    // Unaddressable (empty-id) text change.
    let mut n = base.clone();
    n.children[0].children[0].text = Some("New title".into());
    cases.push(n);
    // Whole new tree.
    cases.push(Node::new(Tag::from_name("page"), "").with_text("elsewhere"));
    // No change: zero ops.
    assert_eq!(diff_trees(&base, &base), vec![]);

    for new in &cases {
        let ops = diff_trees(&base, new);
        // Ops survive the wire and apply to exactly the new tree.
        let ops = decode_diff(&encode_diff(&ops).unwrap()).unwrap();
        assert_eq!(&apply_diff(&base, &ops).unwrap(), new);
    }
    // The counter text change stays a single small op.
    let ops = diff_trees(&base, &cases[0]);
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Op::SetText { .. }));
}

// --------------------------------------------------------------- no panics

#[test]
fn truncations_and_flips_never_panic() {
    let tree_bytes = counter_tree().encode().unwrap();
    let diff_bytes = encode_diff(&[Op::SetText {
        id: "count".into(),
        text: Some("Count: 1".into()),
    }])
    .unwrap();
    let frame_bytes = encode_frame(5, &tree_bytes).unwrap();
    let event_bytes = encode_event(&Event {
        handler: "add".into(),
        inputs: BTreeMap::from([("qty".to_owned(), Value::Int(2))]),
    })
    .unwrap();

    // Every proper truncation of a canonical payload is an error.
    for n in 0..tree_bytes.len() {
        assert!(
            Node::decode_exact(&tree_bytes[..n]).is_err(),
            "tree trunc {n}"
        );
    }
    for n in 0..diff_bytes.len() {
        assert!(decode_diff(&diff_bytes[..n]).is_err(), "diff trunc {n}");
    }
    for n in 0..event_bytes.len() {
        assert!(decode_event(&event_bytes[..n]).is_err(), "event trunc {n}");
    }
    for n in 0..frame_bytes.len() {
        assert!(
            decode_frame_exact(&frame_bytes[..n]).is_err(),
            "frame trunc {n}"
        );
    }
    // Single-byte flips: result may be Ok or Err, never a panic.
    for i in 0..tree_bytes.len() {
        let mut mutated = tree_bytes.clone();
        mutated[i] ^= 0xff;
        let _ = Node::decode_exact(&mutated);
        let _ = decode_diff(&mutated);
        let _ = Value::decode_exact(&mutated);
    }
    // Deterministic pseudo-random garbage into every entry point.
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..2000 {
        let len = (next() % 64) as usize;
        let buf: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        let _ = Node::decode_exact(&buf);
        let _ = decode_diff(&buf);
        let _ = decode_event(&buf);
        let _ = Value::decode_exact(&buf);
        if let Ok(frame) = decode_frame_exact(&buf) {
            let _ = validate_site_frame(&frame);
        }
    }
}
