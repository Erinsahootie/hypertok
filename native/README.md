# hypertok-core — HyperTok native core + server/client (M1 codec, M2 headless)

SPDX-License-Identifier: GPL-3.0-or-later
Copyright (C) 2026 Erin and contributors

Wire-v1 codec, .htok markup parser, Tok-subset script interpreter, and
headless server/CLI client in Rust: std-only, zero external dependencies.
M2 (2026-12-24): `src/markup.rs` (F3), `src/script.rs` (F4, fuel 100k,
atomic handlers), `src/session.rs` + `src/bin/hypertok-serve.rs` /
`hypertok-client.rs` (site-session state machine over plain TCP — no TLS,
loopback/trusted networks only; TLS honestly deferred, std has none and
this crate takes no external crates). Counter example interop verified
both directions vs the Python reference: native server + Python client
and Python server + native client both 511 wire bytes for hello+tree+
3 clicks+1 add; native serve RSS 2,568 KiB measured. Tests: 56 total
(40 unit + 15 integration/conformance + 1 doc), clippy clean.
Implements `../spec/F1-wire.md` (framing, canonical varint/zigzag/typed
values, frame + error registries, hard limits, unknown tolerance) and
`../spec/F2-tree-diffs.md` (component-tree encode/decode, diff
encode/decode, atomic validate-on-copy apply, diff generation with
equivalence self-check). Golden bytes match the Python prototype
(`../hypertok.py`); strictness follows the spec where the prototype
decoder is lax (F1 §9) — non-minimal/overflowing varints, bool bytes
other than 0/1, NaN/±Inf/−0.0 floats, unsorted/duplicate keys,
duplicate node ids, limit violations, invalid UTF-8, and trailing
bytes are all named errors. No decoder panics on malformed input.

Out of scope for this crate (other lanes): TLS transport, registry/trust
payloads (F5, lane 3 / Dr. Useful — allocated registry/peer frame types
are reported `unsupported_frame` on a site session, payloads opaque),
rendering (F7, Pluto M4).

## Layout

- `src/wire.rs` — canonical varint/zigzag, strings, identifiers, limits
  (1 MiB frame, 256 KiB string, 10k list/tree nodes, depth 64, 64 props,
  1000 children, 10k diff ops, …), bounds-checked reader.
- `src/value.rs` — typed values (tags 0–5; 6/7 reserved, rejected).
- `src/tree.rs` — `Node`/`Tag`; unknown tag ids 12–254, escape tag
  names, and unknown props preserved byte-exactly; props are a
  `BTreeMap` so canonical key order is structural.
- `src/diff.rs` — `Op` (`set_text`/`set_prop`/`replace_children`/
  `replace_root`), atomic `apply_diff` / `apply_diff_in_place`,
  `diff_trees` (smallest sufficient ops, `replace_root` fallback,
  self-checked so `apply(old, diff(old, new)) == new`).
- `src/frame.rs` — framing (`decode_frame` prefix + `decode_frame_exact`),
  `validate_site_frame` (HELLO both forms, GET/PING/PONG empty, TREE,
  DIFF, EVENT, ERROR, experimental 128–255 ignored), EVENT and ERROR
  payload codecs (unknown ERROR prefix maps to `internal`; detail is
  diagnostics, never trusted UI).
- `src/error.rs` — error registry (F1 §5.1): every error carries its
  numeric code, canonical name, and connection fate (close vs stay-open).
- `tests/conformance.rs` — runs **all 106 vectors** in
  `../conformance/vectors_f1_f2.json` (51 golden + 3 tolerance +
  52 negative), extracted with a std-only minimal parser (no JSON dep):
  golden/tolerance decode + re-encode byte-identically; negatives fail
  with the named error and connection fate; diff negatives leave the
  base tree unchanged.
- `tests/core.rs` — round-trips, limit boundaries (at limit and
  limit+1), atomicity, diff equivalence (incl. prop removal, tag/id
  change, node move, unaddressable-node change), and no-panic sweeps
  (every truncation, single-byte flips, pseudo-random garbage).

## Commands

Run these one at a time, in order (each is complete as written):

```
cd ~/workspace/hypertok/native
```

```
cargo test --offline
```

```
cargo clippy --offline --all-targets
```

```
cargo fmt --check
```

Expected: 16 tests pass (1 conformance test covering all 106 vectors,
14 core tests, 1 doc-test), clippy clean. No network needed; there are
no dependencies to fetch. (In the sandbox where this was built, cargo
lives at `~/.cargo/bin/cargo` and is not on `PATH`, so the exact
command run was
`~/.cargo/bin/cargo test --offline --manifest-path ~/workspace/hypertok/native/Cargo.toml`.)

## Decisions where the spec is silent (flagged, not hidden)

- Tag id > 255 on the wire: `malformed`. The tolerance table (F1 §8 /
  F2 §3) covers 12–254 and the 255 escape; anything else is not listed,
  and tolerance never means guessing.
- Empty prop key / EVENT input key: allowed. Only tag name (1–64 B) is
  explicitly non-empty; empty handler is `handler_unknown` per vector
  `f1-event-005`. If F3 wants non-empty keys, that is an RFC.
- Value nesting depth counts lists: 64 nested lists around a scalar is
  at the limit; the 65th list is `too_large` (vector `f1-value-031`).
  A `set_prop` value therefore nests at most 63 lists, because the
  `[key, value]` payload list itself counts as one level.
- Duplicate ids inside a diff subtree are `diff_conflict` at apply
  time (resulting-tree invariant, F2 §5.3 step 2), not `malformed` at
  decode time. The intermediate tree is validated after every op, so a
  diff that transiently duplicates an id and later removes it is
  rejected; `diff_trees` self-checks and falls back to `replace_root`
  for such moves.
- An ERROR payload prefixed `ok: ` maps to `internal` (code 0 is never
  sent in ERROR, F1 §5.1).

## Known spec/vector nits noticed while building

- Vector `f1-frame-008` (frame-event-inc) says "9 B on wire" but its
  hex is 10 bytes (2 magic + version + type + length + 5 payload);
  the hex is what this crate matches. Description fix owed by the
  spec lane.
- Open RFCs already recorded in F1 §10 / F2 §7 (header v2 + req_id,
  coded ERROR, value tags 6/7, EVENT node/kind, numeric op codes,
  `remove_prop`, …) are not implemented; v1 bytes only.
