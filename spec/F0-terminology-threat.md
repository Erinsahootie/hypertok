# HyperTok F0 — Terminology, Threat Model, Freeze Rules

Status: **FROZEN for M0** (2026-12-24). Lane A. Companion contracts:
[F1 wire](F1-wire.md), [F2 tree/diffs](F2-tree-diffs.md). Golden/negative
vectors: `../conformance/vectors_f1_f2.json`. Licence GPL-3.0-or-later.

F0 freezes words and trust assumptions so lanes B–E, the native core, the
registry lane (Dr Useful, lane 3), and the Pluto client argue about the same
things. It does **not** design registry, identity, markup, scripting,
rendering, or bridge internals; those are F3–F8. Where F0/F1/F2 depend on
them, the dependency is written as an explicit *interface assumption* (§6),
never as a design.

## 1. Conformance language

MUST / MUST NOT / SHOULD / MAY are RFC 2119 keywords. A claim of HyperTok
v1 conformance requires: F1 + F2 in full, the vectors in
`conformance/vectors_f1_f2.json` (golden accepted byte-exact, negative
rejected with the named error), and no private extensions on the wire.
Where prose and a golden vector disagree, that is a spec bug: file an RFC
(§7); do not pick the reading you prefer silently.

Two honesty labels are used throughout F0–F2:

- **Prototype** = `hypertok.py` as pushed (12d1f78). Its *encoder* output is
  the golden-vector source. Its *decoder* is known-lax in enumerated places
  (F1 §9); lax acceptance is non-conformance, not a second dialect.
- **Allocated** = a number/name reserved by the Lane A allocator (F1 §4–§5)
  whose payload contract belongs to a later F-document. Allocated ≠ valid
  on a v1 site session. Sending one before its contract freezes gets
  `unsupported_frame`.

## 2. Terminology

| Term | Meaning (frozen) |
|---|---|
| **Name** | `<label>.tok` or `<label>.xxx`, grammar owned by F5. Compared byte-exact; never "helpfully" normalised on the wire. |
| **Namespace** | The `.tok` / `.xxx` suffix. A policy tag with protocol force: `.xxx` is adult and age-gated at resolution *and* by the client, with zero network traffic from an ungated client (F5 owns mechanism; F0 owns the invariant). |
| **Registry** | The signing authority + mirrors that publish name→endpoint/key records. Internals: F5. F1 assumes only §6 outputs. |
| **Record** | One signed registry statement about a name. Opaque to F1/F2. |
| **Site / origin** | The authoritative server for a name. Only the origin runs handlers and issues DIFFs for a session. |
| **Peer / mirror** | Anyone serving *signed static bytes* (manifests, assets, snapshots). Never authoritative for session state; never trusted — bytes verify or are discarded. Payload contracts: F5/later. |
| **Session** | One TCP connection (TLS-wrapped in deployment, §5) between one client and one site, from HELLO to close. Session state is server-side per connection in v1; there is no resume token, cookie, or cross-session identifier on the wire. |
| **Tree** | The component tree: nested **nodes** `{tag, id, props, text, children}` (F2). The tree is the page. There is no DOM, cascade, or layout language on the wire. |
| **Node id** | Optional string key, unique within a tree when non-empty. The address diffs and events use. Empty id = unaddressable. |
| **Tag** | Component kind (`page`, `button`, …), append-only id table (F2 §3). Unknown tags are tolerated structurally, never fatal. |
| **Prop** | Named typed value on a node. Sites name intent; the user's theme owns pixels (F7). Unknown props are preserved and ignored, never fatal. |
| **Handler** | A named state-mutating function declared by the site (F4). EVENT names a handler; a handler not declared in the current tree MUST NOT run. |
| **Diff** | An ordered, atomic list of patch ops transforming the client's current tree into the server's new tree (F2 §5). |
| **Capability** | A named, grantable power (identity, storage, …). No capability = no mechanism. Enum and grant flow: F6; frame types pre-allocated in F1 §4. |
| **Age proof** | An opaque credential presentation attesting "18+" and nothing else (F5/F6). F1 carries no age material in v1 site frames. |
| **Canonical encoding** | The single byte representation of a value (F1 §3). Signing, hashing, and vectors are defined over canonical bytes only. |
| **Allocator** | Lane A. The single authority that assigns frame types, error codes, value tags, tag ids, and diff op names. Lanes request allocations; nobody squats a number. |

## 3. Design invariants (all lanes)

1. **Lean with a budget.** Every field justifies its bytes. Reference
   points, measured on the prototype: initial counter tree 257 B, one
   counter-click DIFF frame 31 B, whole demo session 511 B. A change that
   grows the click path past 48 B needs an RFC with measurements.
2. **Safe by structure.** Age gating, capabilities, and no-tracking are
   namespace/protocol properties, not filters, blocklists, or policy text
   a site can ignore. If a safety property needs a site to cooperate, it
   is not yet designed.
3. **Trust is separated from availability.** Signed bytes can be served by
   anyone. Whoever serves bytes is never trusted; whoever signs is the
   only trust decision, and it is pinned, logged, and revocable (F5).
4. **Fail closed.** Bad signature, expired/revoked record, wrong pinned
   key, missing age proof, non-canonical bytes, limit exceeded → refuse
   with a named error (F1 §5). Never fall back silently to plaintext,
   unsigned, ungated, or "best effort" parsing.
5. **No ambient authority, no ambient identity.** No cookies, no
   cross-site identifier, no third-party loads, no identity key unless
   the user grants that exact thing to that exact site. HELLO carries no
   fingerprinting surface (F1 §6.1).
6. **Unknown tolerance, bounded.** Additive change must not break old
   clients *where the encoding lets an old client skip or preserve the
   new thing* (unknown tags/props/experimental frames: F1 §8, F2 §3).
   Where skipping is impossible (unknown value tag, unknown diff op),
   old clients fail closed with a named error — never misparse.
7. **AI-friendly by construction.** The tree is semantic, node ids are
   stable addresses, handlers are labelled actions. An agent acts under a
   scoped grant (F6), never as the human, and never with age proof unless
   the human explicitly included it.

## 4. Threat model

In scope for v1 — each row names the owning contract:

| Threat | Defence | Owner |
|---|---|---|
| Tampered record pointing a name at an attacker | Signed records, pinned root, fail closed | F5 |
| MITM / rogue server impersonating a site | TLS 1.3 + site key pinned in signed record; mismatch = `tls_key_mismatch`, close | F5/F6, F1 §2 |
| Adult content dodging the gate (mislabel, redirect, embed) | Namespace integrity rules; cross-namespace alias/embed is a client error (`namespace_violation`) | F5, client |
| Ungated client resolving/prefetching `.xxx` | Client refuses locally; **zero traffic** — no resolve, connect, prefetch, thumbnail, or peer lookup | F5, client |
| Age issuer + site colluding to identify a visitor | Unlinkable credential; interim token, if any, labelled linkable, never sold as private | F5/F6 |
| Cross-site tracking / fingerprinting | Per-site pseudonyms, no cookies, no third-party loads, minimal HELLO | F1 §6, F6 |
| Peer serving poisoned/stale/rolled-back bytes | Content hashes + signed manifest + monotonic serial; unverified bytes never render | F5 |
| Registry silently reassigning a name | Transparency log + owner-key transfer rules | F5 |
| Malformed frames crashing/OOMing a lean client | Canonical decoding, hard limits, atomic diffs, fuzzing | F1 §3/§7, F2 §5 |
| Handler invoked that the page never declared | Server runs only handlers bound in the current tree; else `handler_unknown`, state unchanged | F4, F1 §6.4 |
| Diff desync corrupting client state | Atomic apply, strict sequencing, fail-closed resync (F2 §5) | F2 |
| Squatting / name disputes | Policy layer; protocol only makes ownership provable | governance |

Explicitly **not** solved by protocol, and user-facing text must say so:
an adult lending an unlocked verified device to a child; a `.tok` site
lying about its content until reported and reclassified; jurisdiction
law; IP-level metadata visible to a network observer (TLS hides content,
not the fact of a connection; Tor-style routing is not v1); a site
remembering what a user voluntarily typed into it.

## 5. Transport and deployment assumptions

- TCP/IP, routers, Wi-Fi untouched. HyperTok is everything above TCP.
- **Deployment = TLS 1.3 only**, site key pinned from the signed record
  (no WebPKI/CA). Plaintext is loopback-development only, behind an
  explicit dev flag, loudly logged — never a silent fallback. The
  prototype's plain TCP + HMAC registry are stand-ins and MUST NOT be
  exposed as-is.
- QUIC and compression are roadmap, not v1 (replay risk for EVENT;
  decompression-bomb surface). Frame format is transport-agnostic so
  either can arrive additively later.
- One connection per site session. Registry and peer connections reuse
  F1 framing under different roles/ALPN; frames from the wrong role on a
  connection are `unsupported_frame` (F1 §6.6).

## 6. Interface assumptions on F5/F6 (registry, .xxx, identity)

F1/F2 assume exactly these outputs from the registry/identity lanes and
nothing about their internals:

1. Resolution of a `.tok` name yields: endpoint(s), the site's pinned
   public-key fingerprint, expiry, and status — or a named error from
   F1 §5 (`unknown_name`, `name_expired`, `name_revoked`, …). The client
   verifies signature + pin + expiry before connecting; any failure is
   fail-closed, no connection attempted.
2. Resolution of a `.xxx` name additionally requires a valid age proof
   checked **client-side before any network use of the record**; an
   ungated client generates zero traffic toward the name, its endpoints,
   or any peer cache. The site re-verifies "18+" itself after TLS
   (defence in depth) via a contract F5/F6 will freeze; F1 pre-allocates
   AUTH (13) for it.
3. Records, snapshots, manifests, and proofs are canonical-encoded
   (F1 §3) so signing/hashing is well-defined; domain-separation strings
   and algorithms are F5's to freeze (plan A proposes Ed25519 + BLAKE3).
4. Capability declarations travel in record/manifest (F5/F6); F1
   pre-allocates CAP_REQUEST/CAP_GRANT (14/15). A site cannot request an
   undeclared capability.
5. Name grammar, reserved labels, snapshot/delta format, transparency
   log, age-credential scheme, identity derivation, and registration
   policy are **entirely F5/F6**. Lane A allocates their frame types and
   error codes on request; it does not design them here.

## 7. Versioning and RFC process

- Wire version byte is `1` (F1 §2). Additive change = new allocated frame
  type / tag id / prop / op name / error code + unknown-tolerance rules.
  Anything that changes the meaning or layout of existing bytes bumps the
  version byte and requires Erin/Joel sign-off via RFC.
- Interface change = RFC issue in the `hypertok` repo: problem, byte-level
  proposal, vector changes, migration story for old clients. No lane
  invents a private format, reuses a number, or ships an unallocated
  extension — experimental frame types 128–255 exist for experiments and
  MUST be ignored by receivers (F1 §8), never depended on.
- Plan-A proposals **not** adopted into v1 (flags byte, `req_id`,
  numeric diff op codes, value tags 6/7 as valid, EVENT node-id/kind,
  coded ERROR payload) are recorded as open RFCs in F1 §10. They are v2
  material because each changes bytes the prototype already emits and
  the vectors pin. Nothing deployed depends on v1 yet, so v2 can still
  be cheap — but it must be a deliberate, measured decision, not drift.

## 8. Non-goals for v1

Replacing TCP/IP or routing; emulating HTTP/HTML/CSS/JS; a general DHT;
payments; a social graph; anonymity against a network observer;
client-side script execution on the wire contract (F4 may add it without
wire change); peer-served dynamic/session traffic.
