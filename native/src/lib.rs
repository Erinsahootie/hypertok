// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//!
//! HyperTok native core (M1, lane A): the wire-v1 codec from
//! spec/F1-wire.md (framing, canonical values, limits, error registry,
//! unknown tolerance) and spec/F2-tree-diffs.md (component tree encoding,
//! atomic diffs). Std-only, no external dependencies, no I/O: transport,
//! session sequencing, registry/trust (F5, lane 3), markup (F3),
//! scripting (F4), and rendering (F7) live in other lanes.
//!
//! Golden bytes are the Python prototype's (`hypertok.py`); strictness
//! is the spec's. Where the prototype decoder is lax (F1 §9), this crate
//! rejects: non-minimal/overflowing varints, bool bytes other than 0/1,
//! NaN/Inf/-0.0 floats, unsorted/duplicate keys, duplicate node ids,
//! limit violations, and trailing bytes are all named errors, and no
//! decoder panics on malformed input.
//!
//! ```rust
//! use hypertok_core::{decode_frame_exact, validate_site_frame, SiteFrame};
//! // Counter click: EVENT "inc", no inputs (golden f1-frame-008).
//! let frame = decode_frame_exact(&[0x48, 0x54, 1, 7, 5, 3, b'i', b'n', b'c', 0]).unwrap();
//! match validate_site_frame(&frame).unwrap() {
//!     SiteFrame::Event(event) => assert_eq!(event.handler, "inc"),
//!     other => panic!("unexpected {other:?}"),
//! }
//! ```

pub mod diff;
pub mod error;
pub mod frame;
pub mod markup;
pub mod script;
pub mod session;
pub mod tree;
pub mod value;
pub mod wire;

pub use diff::{apply_diff, apply_diff_in_place, decode_diff, diff_trees, encode_diff, Op};
pub use error::{error_code, error_name, ConnectionFate, Error, Result};
pub use frame::{
    decode_event, decode_frame, decode_frame_exact, encode_error_payload, encode_event,
    encode_frame, error_payload_for, hello_payload, is_allocated_frame_type, parse_error_payload,
    validate_site_frame, ErrorInfo, Event, Frame, SiteFrame,
};
pub use tree::{validate_tree, Node, Tag, KNOWN_TAGS};
pub use value::Value;
pub use wire::{decode_varint, encode_varint, varint_bytes, zigzag_decode, zigzag_encode};
