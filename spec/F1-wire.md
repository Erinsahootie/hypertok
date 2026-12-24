# HyperTok F1 — Wire Framing, Canonical Values, Allocation Registries

Status: **FROZEN for M0** (2026-12-24). Lane A (allocator). Depends on
[F0](F0-terminology-threat.md). Tree/diff payloads: [F2](F2-tree-diffs.md).
Vectors: `../conformance/vectors_f1_f2.json` — golden bytes are the
prototype encoder's actual output, verified by running `hypertok.py`;
negative vectors name the error a conforming decoder MUST raise.

**Freeze decision, stated plainly:** wire version 1 is the framing the
prototype already emits. Plan A's redesigned header (flags + `req_id`),
numeric diff op codes, and coded ERROR payload are *not* v1; each changes
pinned bytes, so each is a v2 RFC (§10). What v1 adds over the prototype
is strictness: canonical decoding, hard limits, allocation registries,
error semantics, and unknown-tolerance — none of which change a single
golden byte.

## 1. Scope

F1 owns: frame layout, canonical primitive encodings (varint, string,
typed values), frame-type and error-code allocation, session state
machine for site connections, limits, and tolerance rules. F1 does not
own: tree/diff semantics (F2), markup (F3), handlers/state (F4),
registry/.xxx (F5), identity/capabilities (F6), rendering (F7), bridge
(F8). Payloads of allocated-but-unfrozen frame types are opaque to F1.

## 2. Frame layout

```
magic    2 bytes   "HT"  (0x48 0x54)
version  1 byte    1
type     1 byte    frame type (§4)
length   varint    payload length in bytes, canonical (§3.1), cap §7
payload  length bytes
```

- Every frame carries magic + version; there is no headerless mode.
- `version` MUST be 1. Any other value: `version_mismatch`, close.
  Version negotiation beyond this byte is a v2 RFC (§10); v1 peers that
  cannot speak 1 simply fail closed.
- Bad magic: `malformed`, close. The stream is not resynchronisable —
  never scan forward for the next "HT".
- A frame is read whole or not at all. EOF mid-frame is a truncated
  frame: close, discard partial state. EOF exactly at a frame boundary
  is a clean close.
- Payload bytes beyond what the payload grammar consumes are
  `malformed` (trailing bytes), for every frame type. Decoders MUST
  check exact consumption.
- Transport: TCP, TLS 1.3 in deployment (F0 §5). F1 bytes are identical
  inside TLS; plaintext loopback is a dev-only stand-in.

## 3. Canonical encoding

Canonical form is the *only* form. Encoders MUST emit it; decoders MUST
reject anything else with `malformed` (or `too_large` for §7 caps).
This is what makes hashing/signing (F5) and byte-exact vectors possible.

### 3.1 Varint

Unsigned LEB128, **minimal length** (no leading `0x80` padding groups),
value ≤ 2^64−1, at most 10 bytes, and a 10th byte MUST be `0x01`
(anything larger overflows u64). Non-minimal, overlong (>10 bytes), or
overflowing varints are `malformed`. The prototype decoder accepts
non-minimal/overflowing varints — known non-conformance (§9).

### 3.2 String

`varint byte-length ‖ UTF-8 bytes`. UTF-8 MUST be strict: overlong
forms, surrogates, and code points above U+10FFFF are `malformed`.
Length is in bytes, not characters. A length that overruns the
containing payload is `malformed`; a length over the §7 cap is
`too_large` and MUST be rejected *before* allocating/reading the body.
General string values MAY contain any valid UTF-8 including NUL.
Identifier strings (node id, prop key, handler name, unknown-tag name)
additionally MUST NOT contain NUL or C0 controls, and have tighter caps
(F2 §2).

### 3.3 Typed values

One tag byte, then payload:

| Tag | Type | Encoding |
|----:|------|----------|
| 0 | null | — |
| 1 | bool | 1 byte, MUST be `0x00` or `0x01` |
| 2 | int | zigzag varint; value range i64 [−2^63, 2^63−1] |
| 3 | float | 8 bytes, IEEE 754 binary64, big-endian |
| 4 | string | §3.2 |
| 5 | list | varint count ‖ that many typed values, recursively |
| 6 | bytes | **reserved** (allocated, not valid in v1) |
| 7 | map | **reserved** (allocated, not valid in v1) |
| 8–255 | — | reserved; MUST reject `malformed` |

Rules:

- **Bool** byte other than 0/1 is `malformed` (prototype accepts any
  non-zero byte — §9).
- **Int** zigzag: `encode(n) = (n << 1) ^ (n >> 63)` over i64;
  `decode(u) = (u >> 1) ^ −(u & 1)`. Encoders MUST reject values outside
  i64 rather than wrap (prototype wraps, e.g. 2^63 round-trips to
  −2^63−1 — §9). Decoders get i64 by construction from a u64 varint.
- **Float**: NaN and ±Inf are not encodable in v1 (`malformed` on
  decode; encoders MUST refuse). −0.0 is non-canonical: encoders emit
  +0.0, decoders reject the −0.0 bit pattern. All other binary64 values
  round-trip bit-exact. (Rationale: one value, one byte string, for
  hashing/signing; state that overflows to Inf is an F4 error, not a
  wire value.)
- **List** count is exact; nesting depth of values ≤ 64 (§7). Count
  overrunning the payload is `malformed`; count over cap is
  `too_large` before allocation.
- **Unknown/reserved value tag** (including 6/7 in v1): `malformed`,
  close. There is no length prefix to skip by, so tolerance is
  impossible; failing closed is the designed behaviour (F0 invariant 6).
  Adopting tags 6/7 later is additive for senders but old v1 receivers
  will error — that trade-off is an RFC decision (§10), not a surprise.
- Map-shaped data in v1 (props, EVENT inputs) is encoded as sorted
  key/value pairs by its own grammar (F2 §2, §6.4), not as a value tag.

### 3.4 Sorted-key rule

Wherever a grammar carries key/value pairs (node props, EVENT inputs),
keys MUST be strictly ascending by UTF-8 byte order, duplicates are
`malformed`. Encoders sort; decoders verify, never re-sort silently.
(The prototype sorts props but emits EVENT inputs in insertion order —
a multi-input EVENT from the prototype client can be non-canonical, §9.)

## 4. Frame-type registry (allocator: Lane A)

Ranges: 1–31 core session · 32–63 registry (F5) · 64–95 peer ·
96–127 reserved · 128–255 experimental (MUST ignore if unknown, §8).
Type 0 is invalid and MUST never be sent; receiving it is `malformed`.

| Type | Name | Direction | v1 status |
|-----:|------|-----------|-----------|
| 1 | HELLO | both | **valid**, §6.1 |
| 2 | RESOLVE | client→registry | allocated; payload F5 |
| 3 | RESOLVED | registry→client | allocated; payload F5 |
| 4 | GET | client→server | **valid**, §6.2 |
| 5 | TREE | server→client | **valid**, payload F2 |
| 6 | DIFF | server→client | **valid**, payload F2 |
| 7 | EVENT | client→server | **valid**, §6.4 |
| 8 | ERROR | either | **valid**, §5 |
| 9 | PING | either | **valid**, §6.5 |
| 10 | PONG | either | **valid**, §6.5 |
| 11 | MANIFEST | server→client | allocated; payload F5 |
| 12 | ASSET | server/peer→client | allocated; payload F5/later |
| 13 | AUTH | client→server | allocated; payload F5/F6 |
| 14 | CAP_REQUEST | server→client | allocated; payload F6 |
| 15 | CAP_GRANT | client→server | allocated; payload F6 |
| 16 | CLOSE | either | allocated; graceful-close payload TBD by RFC |
| 17–31 | — | — | core reserved |
| 32 | SNAPSHOT_REQ | client→registry/mirror | allocated; payload F5 |
| 33 | SNAPSHOT | registry/mirror→client | allocated; payload F5 |
| 34 | REGISTER | owner→registry | allocated; payload F5 |
| 35–63 | — | — | registry reserved |
| 64 | PEER_HELLO | peer↔peer | allocated; payload later |
| 65 | HAVE | peer→peer | allocated; payload later |
| 66 | WANT | peer→peer | allocated; payload later |
| 67 | CHUNK | peer→peer | allocated; payload later |
| 68–95 | — | — | peer reserved |
| 96–127 | — | — | reserved |
| 128–255 | — | — | experimental; ignore (§8) |

Allocations 11–16, 32–34, 64–67 adopt plan A's table unchanged so no
lane's references collide. An allocated type received on a connection
whose role/contract doesn't define it (e.g. SNAPSHOT on a site session,
or any allocated type before its F-document freezes) is
`unsupported_frame`. Whether the connection survives is §5.2. New types
are requested from Lane A with: name, direction, payload grammar or
owning F-document, and tolerance story for old receivers.

## 5. Error registry and ERROR frame

### 5.1 Codes (allocator: Lane A)

Numeric codes are the canonical ids for APIs, vectors, and a future
coded ERROR payload (v2 RFC, §10). Ranges: 0–63 core · 64–95
registry/identity (F5/F6 request allocations here) · 96–127
application/handler · 128–255 experimental/local, never sent.

| Code | Name | Meaning |
|-----:|------|---------|
| 0 | `ok` | not an error; never sent in ERROR |
| 1 | `version_mismatch` | version byte ≠ 1 |
| 2 | `unsupported_frame` | known/allocated type not valid here, or unknown type <128 |
| 3 | `malformed` | canonical/grammar violation, trailing bytes, bad magic |
| 4 | `too_large` | a §7 limit exceeded |
| 5 | `unknown_name` | name does not exist (F5) |
| 6 | `name_expired` | record expired (F5) |
| 7 | `name_revoked` | record revoked/suspended (F5) |
| 8 | `age_proof_required` | `.xxx` without valid age proof (F5/F6) |
| 9 | `age_proof_invalid` | proof present but invalid/expired/replayed |
| 10 | `bad_signature` | signed object failed verification |
| 11 | `tls_key_mismatch` | TLS key ≠ pinned site key |
| 12 | `capability_denied` | capability not declared/granted (F6) |
| 13 | `handler_unknown` | EVENT handler not declared in current tree |
| 14 | `rate_limited` | sender is over a rate/size budget |
| 15 | `internal` | peer bug; also the mapping for unparseable ERROR text |
| 16 | `unknown_node` | diff/event addresses a node id not in the tree |
| 17 | `diff_conflict` | diff cannot apply atomically to current tree (F2 §5) |
| 18 | `namespace_violation` | cross-namespace embed/alias/redirect attempt |
| 19 | `not_found` | resource id does not exist (future GET) |
| 20 | `timeout` | peer exceeded a §7 deadline |
| 21–63 | — | core reserved |
| 64–95 | — | registry/identity reserved (F5/F6) |
| 96–127 | — | application reserved |
| 128–255 | — | experimental/local only |

### 5.2 ERROR payload and connection fate

Payload is one canonical string (§3.2), at most 1 KiB, of the form
`"<name>: <detail>"` where `<name>` is a §5.1 name and `<detail>` is
short human-readable diagnostics (no C0 controls except none; plain
text). This matches the prototype's string payload while making the
code machine-readable. Receivers MUST parse a known `"<name>: "` prefix
as that code; anything else maps to `internal`. Senders MUST use the
prefix form. Clients MUST map codes to their own plain-language UI
text; `<detail>` is diagnostic only and MUST NOT be rendered as trusted
system UI (a rogue server must not phish through an error dialog).

Connection fate by error class:

- **Stream-fatal** (`version_mismatch`, `malformed`, `too_large`,
  `bad_signature`, `tls_key_mismatch`): sender MAY send one ERROR then
  MUST close; receiver MUST close. Byte-stream or trust state is
  unrecoverable; resync by reconnecting.
- **Semantic** (`handler_unknown`, `unknown_node`, `diff_conflict`,
  `capability_denied`, `rate_limited`, `not_found`,
  `unsupported_frame` for an allocated type on the wrong role):
  connection stays open, session state unchanged. In particular a
  failed EVENT leaves server state and client tree exactly as before.
- Unknown type in 17–127 (unallocated, non-experimental):
  `unsupported_frame` and close — a peer speaking core frames we don't
  know is version skew we must not guess through. Allocated type in
  the wrong role: semantic, stays open (above).

## 6. Site-session state machine

One connection, strict request/response. There is no `req_id` in v1, so
**at most one request is outstanding**: the client MUST NOT send a
second GET/EVENT until the first is answered (TREE/DIFF/ERROR). PING
may be sent at any time after HELLO and does not count as the
outstanding request; PONG answers it. Sequencing of DIFFs rests on
this rule plus TCP order (F2 §5).

### 6.1 HELLO (1)

First frame in each direction. Client sends HELLO first; server replies
HELLO; neither side sends anything else before the exchange completes.
Payload: one canonical string, ≤ 64 bytes, of the form `"hypertok/1"`,
or empty. Receivers MUST accept both empty and `"hypertok/1"` (the
prototype client sends empty, the prototype server sends the string —
both are golden). Senders SHOULD send `"hypertok/1"`. Any other payload
is `malformed`. HELLO carries **nothing else** — no user-agent, OS,
theme, viewport, language, or capability list. Fingerprinting surface
is a protocol decision; v1 sends the minimum. A second HELLO mid-session
is `malformed`.

### 6.2 GET (4)

Payload MUST be empty in v1 (one page per site; the prototype ignores
payload bytes — conforming servers reject non-empty with `malformed`).
Resource-addressed GET is a future allocation/RFC, not a silent
extension of this payload. Server answers with exactly one TREE, or
ERROR. A client MAY GET again later in the session (resync after
`diff_conflict` is exactly this); the new TREE replaces the old
wholesale.

### 6.3 TREE (5) and DIFF (6)

Payloads are F2 tree / F2 diff encodings, exactly consumed. TREE only
in answer to GET; DIFF only in answer to EVENT. Unsolicited TREE/DIFF
is `malformed` (stream-fatal): the client has no base to apply it to.
Server-push updates need an allocation + sequencing design (RFC, §10);
they are not smuggled in as unsolicited DIFFs.

### 6.4 EVENT (7)

Payload: `handler string ‖ input-count varint ‖ (key string ‖ typed
value)*`, keys strictly ascending (§3.4), count ≤ 64, handler ≤ 64
bytes identifier (§3.2). This is the prototype's payload, canonicalised.
EVENT carries no node id or event kind in v1; the binding from node to
handler lives in tree props (F3/F4). Adding node/kind is a v2 RFC (§10)
— agents and client-side scripting must work through declared handlers
until then. Server behaviour:

- Handler not declared in the current tree → `handler_unknown`,
  semantic, state unchanged. Servers MUST NOT run undeclared handlers
  by name, even if the script defines them.
- Handler runs (F4 semantics, fuel/state rules are F4's); on success
  the server answers exactly one DIFF (possibly zero ops, F2 §5). On
  handler failure it answers ERROR and state MUST be as before the
  EVENT (F4 owns transactional state; F1 owns the wire consequence).
- Input values are typed values (§3.3); input keys are identifiers.
  Inputs the handler doesn't declare are F4's to ignore or reject, but
  they are never ambient authority.

### 6.5 PING (9) / PONG (10)

Empty payload, exactly. PONG only in answer to PING. Either side may
PING after HELLO. Non-empty payload is `malformed`.

### 6.6 Roles

Site, registry, and peer connections share framing but not frame sets.
A site session accepts only §6 types; registry/peer types there are
`unsupported_frame` (semantic). Registry/peer session grammars freeze
in F5/later; until then those connections do not exist in v1.

## 7. Hard limits

Defaults a receiver enforces; a client MAY lower them, MUST NOT raise
them without explicit user action. Exceeding a limit is `too_large`
(stream-fatal), never truncation, and MUST be detected before
allocating the claimed size. Senders (server/bridge lanes) chunk or
split content to fit; these numbers are a contract, and vectors probe
the boundaries.

| Limit | v1 value |
|---|---|
| Frame payload | 1 MiB (1,048,576 B) |
| Varint | u64, ≤10 bytes, canonical (§3.1) |
| String / bytes value | 256 KiB |
| List count / value nesting depth | 10,000 / 64 |
| Tree nodes / tree depth | 10,000 / 64 (F2) |
| Props per node / children per node | 64 / 1,000 (F2) |
| Node id / prop key / handler / tag name | 128 / 64 / 64 / 64 bytes |
| EVENT inputs | 64 |
| Diff ops per DIFF | 10,000 (F2) |
| ERROR message | 1 KiB |
| HELLO payload string | 64 bytes |
| Outstanding GET/EVENT | 1 (§6) |
| HELLO deadline / idle deadline | 10 s / 120 s (PING keepalive) |
| Partial-frame stall deadline | 30 s from first byte of a frame |

A declared frame length over 1 MiB MUST be rejected from the header
alone, without reading the payload.

## 8. Unknown tolerance (summary)

| Unknown thing | Receiver behaviour |
|---|---|
| Frame type 128–255 | Ignore: skip payload by length, stay open, no reply |
| Frame type 17–127 unallocated | `unsupported_frame`, close |
| Allocated type, wrong role/unfrozen | `unsupported_frame`, stay open |
| Node tag id 12–254 | Decode structurally, preserve id, render placeholder (F2 §3) |
| Node tag name via 255 escape | Preserve name, render placeholder (F2 §3) |
| Prop key unknown to receiver | Preserve, ignore semantically, re-encode identically |
| Value tag 6/7/8–255 | `malformed`, close (cannot skip) |
| Diff op name unknown | Reject whole diff atomically, `diff_conflict`… see F2 §5.4 |
| ERROR prefix unknown | Map to `internal`, keep detail as diagnostics |
| HELLO string `"hypertok/1"` vs empty | Accept both (§6.1) |

Tolerance never means guessing: anything not listed is `malformed`.

## 9. Prototype non-conformance (known, enumerated)

`hypertok.py` at 12d1f78 is the golden encoder and a lax decoder. A
conforming implementation MUST NOT copy these behaviours; each has a
negative vector recording what the prototype actually does:

1. `dec_varint` accepts non-minimal and >u64 varints.
2. Bool byte: any non-zero decodes as `true`.
3. Int encoder wraps outside i64 instead of refusing.
4. NaN/±Inf/−0.0 floats encode and decode.
5. Props/EVENT inputs: decoder accepts unsorted and duplicate keys;
   client encoder emits EVENT inputs unsorted.
6. Node tag ids ≥12 (except via the 255 escape it emits) are misparsed
   as escape-tagged, usually crashing — F2 §3 freezes the tolerant
   reading instead.
7. Duplicate node ids, duplicate props, limit violations, trailing
   payload bytes, and non-string/null node text are accepted or crash
   rather than raising a named error.
8. `apply_ops` mutates incrementally and silently skips unknown ids —
   F2 §5 requires atomic apply.
9. GET payload and HELLO payload are ignored rather than validated;
   unknown frame types get a free-text ERROR with no code prefix.
10. No limits, deadlines, or outstanding-request enforcement.

Fixing the prototype decoder to F1/F2 is M1 harness work; until then,
vectors — not prototype acceptance — define conformance.

## 10. Open RFCs (v2 candidates, not v1)

Recorded so lanes don't reinvent or pre-empt them. Each needs byte
measurements and an old-client story before adoption:

- **R-F1-1 Header v2**: flags byte (chunking/compression) + `req_id`
  (concurrency, cancellation, server push). Plan A §3.1. Costs ~2 B/frame;
  counter DIFF would go 31 B → ~33 B, still under the 48 B budget.
- **R-F1-2 Coded ERROR**: `varint code ‖ string detail` payload,
  replacing the `"<name>: "` prefix. Needs R-F1-1's version bump or a
  new frame type; prefix form stays valid v1 either way.
- **R-F1-3 Value tags 6 (bytes) / 7 (map)**: allocation already reserved
  (§3.3); adoption breaks old receivers by design (`malformed`), so it
  rides a version bump or a capability negotiation that doesn't exist yet.
- **R-F1-4 EVENT node id + event kind**: plan A §3.3; needed by agents
  and client-side scripting to act without handler-name guessing.
- **R-F1-5 Resource GET**: resource-id string payload (plan A) or new
  frame type; `not_found` (19) pre-allocated for it.
- **R-F1-6 Version negotiation**: HELLO version list + capability bits
  (plan A §3.4), keeping the no-fingerprinting rule.
- **R-F1-7 Graceful CLOSE payload** for allocated type 16, and
  **R-F1-8 asset chunking** for ASSET (12) — both wait on F5/manifest.

## 11. Conformance checklist (F1)

Golden vectors byte-exact; every negative vector rejected with its named
error and §5.2 connection fate; limits probed at limit and limit+1;
unknown experimental frame ignored mid-session; one-outstanding rule
enforced; HELLO both forms accepted; fuzzed decoder: no panics, no OOM,
only ERROR+close. Byte budgets reported against F0 §3.1 reference points.
