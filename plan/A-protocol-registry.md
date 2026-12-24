# HyperTok Lane A — Protocol, Registry, Identity (plan)

Status: planning only, no code. Written 2026-12-24 against `SPEC.md` v0 and
`README.md` (prototype: 512-line Python reference, 511 B whole session,
HMAC + plain TCP as explicit stand-ins). This lane owns the parts every other
lane must agree on before building: wire format, TLS, signing, registry,
names, age-token privacy, peer cache, and the contracts between lanes.

Erin's vision, as constraints on every choice below: internet2 with our own
protocol/markup/script; `.xxx` age gate by namespace; our own registry;
ZeroNet-style hybrid peer cache without its UX/speed problems; no tracking,
no ads; AI-friendly; lean (cheap CPU/RAM/bandwidth first).

Licence: GPL-3.0-or-later, like everything else.

---

## 1. Principles and non-goals

1. **Lean is a feature with a budget.** Every frame type, field, and handshake
   step must justify its bytes. Reference points from v0: counter diff < 40 B,
   initial tree 257 B binary vs 1,042 B JSON. v1 additions (TLS, signatures,
   request ids) will cost bytes; they must not cost *round trips* on the
   common path.
2. **Safe by structure, not by filter.** Age gating, capabilities, and
   no-tracking are properties of the namespace/protocol, not blocklists,
   honour-system gates, or policy text sites can ignore.
3. **Trust is separated from availability.** Anything signed can be served by
   anyone (mirror, peer, cache, USB stick). Whoever serves bytes never needs
   to be trusted; whoever *signs* is the only trust decision, and it is
   pinned, logged, and revocable.
4. **Fail closed.** Bad signature, expired record, wrong TLS key, missing age
   proof, unknown critical field → refuse, with a plain-language error. Never
   silently fall back to plaintext, unsigned, or ungated.
5. **No ambient authority, no ambient identity.** A site gets no cookies, no
   cross-site identifier, no third-party requests, and no identity key unless
   the user grants that exact thing to that exact site.
6. **AI-friendly by construction.** The component tree is already semantic.
   Lane A adds: stable node ids, machine-readable site manifest, labelled
   actions, text alternatives, and an agent capability grant distinct from
   the human's identity (see §9).

Non-goals for v1: replacing TCP/IP, routers, or Wi-Fi (untouched, per SPEC);
emulating HTTP/HTML; a general DHT; payments; a social graph; anonymity
against a network observer (TLS hides content and names-in-snapshot mode,
§5.4, but IP-level metadata is out of scope — Tor-style routing is not v1).

### Threat model (what v1 must actually stop)

| Threat | Defence |
|---|---|
| Tampered registry record pointing `bank.tok` at attacker | Signed records, pinned root key, fail closed |
| MITM / rogue server impersonating a site | TLS 1.3 + site key pinned in signed record |
| Adult site dodging the gate (mislabel, redirect, embed) | Namespace rule + link/embed rules (§4.3), registry reclassification |
| Child / ungated client resolving `.xxx` | Client refuses without age proof; no prefetch, no previews (§7.4) |
| Age issuer + site colluding to identify a visitor | Unlinkable anonymous credential (§7.2), not a named token |
| Tracker correlating user across sites | Per-site pseudonyms, no cookies, no third-party loads, minimal HELLO |
| Peer serving poisoned / stale / rolled-back content | Content hashes + signed manifest + monotonic serial (§8) |
| Registry operator silently reassigning a name | Transparency log + owner-key transfer rules (§5.5) |
| Malformed frames crashing / OOMing a lean client | Hard caps, canonical encoding, fuzzing (§3.5, §11) |
| Squatting / name disputes | Policy layer (§5.6) — protocol only makes ownership provable |

Explicitly *not* solved by protocol: an adult lending a verified device to a
child; a site lying about content inside `.tok` until reported; jurisdiction
law. Say so plainly in user-facing text; don't oversell the gate.

---

## 2. Names

### 2.1 Grammar (v1)

```
name  = label "." namespace
label = 1–63 chars of [a-z0-9-], not starting/ending with "-",
        no consecutive "--" (reserved, future encoding escape)
namespace = "tok" | "xxx"
```

- ASCII only in v1. Unicode labels are roadmap and need confusable/homograph
  rules before they ship, not after. `--` reservation keeps an escape hatch
  (punycode-style) without breaking v1 names.
- One label only in v1 (`shop.tok`, not `eu.shop.tok`). Paths inside a site
  (`shop.tok/catalog`) are site-internal resource ids (§3.3), not names.
  Sub-labels are roadmap; the record format (§5.2) must not preclude them.
- Names are compared byte-exact after lower-casing; clients must reject, not
  "helpfully fix", names with uppercase/whitespace/control characters in
  links and manifests (display may lowercase what the user typed).
- Reserved labels (never registrable): `registry`, `root`, `www`, `mail`,
  `admin`, `support`, `hypertok`, `pluto`, `tok`, `xxx`, single characters
  (held for governance decision, §12), and anything the registry publishes in
  its reserved list inside the signed snapshot.

### 2.2 Namespaces

- `.tok` — general. Default assumption: safe to resolve for anyone.
- `.xxx` — adult. Resolves only with a valid age proof (§7). No exceptions,
  no site opt-out, no "soft" mode.
- New namespaces are a governance act, not a feature flag. v1 ships exactly
  two; adding one later must reuse the same record/gate machinery (a
  namespace is a policy tag on a record, not new protocol).

### 2.3 Namespace integrity rules

The gate is only as good as the labelling. Rules other lanes must implement:

1. A `.tok` site must not embed, inline, or auto-load `.xxx` content.
   Linking *to* a `.xxx` name is allowed; the client renders a gated
   placeholder (name only — no title, thumbnail, or prefetch) and resolves
   only after age proof.
2. Redirects/aliases cannot cross namespaces. A record alias (§5.2) must stay
   in-namespace; a `.tok` → `.xxx` hop is a client error, not a navigation.
3. Peer cache and bridge converter inherit the namespace of the origin name;
   converted old-web adult content must be published under `.xxx` or not at
   all (bridge lane contract, §10).
4. Mislabelled `.tok` sites: user report → registry review → reclassify to
   `.xxx` or delist. The protocol contribution is that reclassification is a
   signed record change clients pick up via snapshot delta, effective
   everywhere at once — no per-client blocklist lag. Who reviews, and appeal
   process, is policy (§12), but the mechanism must exist before launch.

---

## 3. Wire protocol v1

Same framing family as v0, hardened. One TCP connection per site session;
registry and peer traffic reuse the framing with different roles (§3.6).

### 3.1 Frame header

```
magic    2 bytes   "HT"
version  1 byte    1
type     1 byte    frame type (§3.2)
flags    1 byte    bit0: more-chunks-follow; bit1: compressed (roadmap,
                   must be 0 in v1, reject if set); rest reserved = 0
req_id   varint    request/response correlation; 0 = unsolicited push
length   varint    payload length, hard cap §3.5
payload  length bytes
```

Changes from v0 and why: `flags` (chunking large assets without new frame
types per chunk), `req_id` (concurrent GETs/events on one connection without
head-of-line ordering assumptions; also lets a client cancel). Cost: ~2 bytes
per frame — acceptable, and the counter-diff budget stays < 48 B.

All integers unsigned LEB128 varint unless noted. **Canonical encoding is
mandatory**: minimal-length varints only, sorted map/prop keys, no trailing
bytes. Decoders reject non-canonical input. This is what makes signing and
hashing (§6) well-defined across implementations and languages.

### 3.2 Frame types

v0 types 1–10 keep their numbers. Ranges: 1–31 core session, 32–63 registry,
64–95 peer, 96–127 reserved, 128–255 experimental (must be ignored if
unknown, never fatal — same tolerance rule as unknown tags/props).

| Type | Name | Direction | Payload |
|-----:|------|-----------|---------|
| 1 | HELLO | both | role, protocol versions offered, capability bits (§3.4) |
| 2 | RESOLVE | client→registry | name (+ age proof only in online mode, §5.4) |
| 3 | RESOLVED | registry→client | signed record (§5.2), verbatim bytes |
| 4 | GET | client→server | resource id (string; `""` = home page), optional manifest serial client already has |
| 5 | TREE | server→client | encoded component tree (v0 encoding, §3.3) |
| 6 | DIFF | server→client | encoded patch ops (v0 ops, §3.3) |
| 7 | EVENT | client→server | node id, event kind, handler name, input map |
| 8 | ERROR | either | error code (varint, §3.7), human message string |
| 9 | PING | either | empty |
| 10 | PONG | either | empty |
| 11 | MANIFEST | server→client | signed site manifest (§8.2) |
| 12 | ASSET | server/peer→client | content hash + chunk bytes (flags bit0 = more) |
| 13 | AUTH | client→server | age proof and/or per-site pseudonym proof, if granted |
| 14 | CAP_REQUEST | server→client | capability ids the site asks for (§9) |
| 15 | CAP_GRANT | client→server | granted subset, signed by per-site key if identity granted |
| 16 | CLOSE | either | reason code; graceful end, no resume token by default |
| 32 | SNAPSHOT_REQ | client→registry/mirror | last snapshot serial held |
| 33 | SNAPSHOT | registry/mirror→client | signed snapshot or delta (§5.4) |
| 34 | REGISTER | owner→registry | registration/renewal/transfer request, owner-signed |
| 64 | PEER_HELLO | peer↔peer | peer id (rotating), protocol versions, cache offer |
| 65 | HAVE | peer→peer | manifest serials / chunk hashes held |
| 66 | WANT | peer→peer | chunk hashes wanted |
| 67 | CHUNK | peer→peer | chunk hash + bytes (same body as ASSET) |

Unknown type in 128–255: ignore. Unknown type below 128: ERROR
`unsupported_frame` and close — a v1 peer sending core frames we don't know
is a version skew we must not guess through.

### 3.3 Payloads carried over from v0 (freeze these)

- **Typed values**: v0 tags 0–5 (`null bool int(zigzag) float64 string
  list`) plus two additions other lanes need: `6` bytes (varint length +
  raw), `7` map (varint count + sorted key/value pairs; this is the EVENT
  input map encoding v0 left unspecified). No other types in v1; dates/ids
  are strings or ints by convention, documented per-field.
- **Component tree**: v0 node encoding unchanged (tag id varint, 255 +
  string for unknown tags, id string, sorted props, text, children). Tag
  table v0 (`page column row heading text button input list item image link
  spacer`) is append-only forever; ids are never reused or reordered.
- **Diffs**: v0 ops (`set_text`, `set_prop`, `replace_children`,
  `replace_root`) get fixed op codes 1–4 in that order; new ops append.
  Ops remain keyed by node id; ids must be unique within a tree (server
  contract — client rejects duplicates rather than diffing ambiguously).
- **EVENT**: node id + event kind (`click`, `input`, `submit`, … as small
  enum, append-only) + handler name + input map. v0 sent handler + inputs;
  node id/kind are what client-side scripting and AI agents need to act
  without guessing. Server must ignore events for handlers not declared in
  the current tree (no invoking unlisted handlers by name).

### 3.4 HELLO and negotiation

HELLO payload: role (`client` / `server` / `registry` / `peer`), list of
protocol versions offered, capability bitfield (diffs, assets, peer-cache,
client-side script, compression-roadmap), and *nothing else*. No user agent
string, no OS, no theme, no viewport, no language list — fingerprinting
surface is a protocol decision, and v1 sends the minimum. (Language/theme
are client-side rendering concerns; sites name intent, user's theme decides
pixels, per SPEC.)

Negotiation: each side picks the highest common version; if none, ERROR
`version_mismatch` + CLOSE. Version byte in every frame must equal the
negotiated version after HELLO. Breaking changes bump version; additive
changes use new frame types/tags/props and unknown-tolerance.

### 3.5 Hard limits (lean-client protection)

Defaults; a client may lower, never raise, without user action:

| Limit | v1 value |
|---|---|
| Frame payload | 1 MiB (assets chunk below this) |
| Tree nodes / depth | 10,000 / 64 |
| String / bytes value | 256 KiB |
| Props per node / children per node | 64 / 1,000 |
| Varint | ≤ 64-bit, canonical, else reject |
| HELLO timeout / idle timeout | 10 s / 120 s (PING keepalive) |
| Concurrent req_ids per connection | 32 |

Exceeding any limit = ERROR + CLOSE, not truncation. These numbers are a
contract: server/bridge lanes must chunk or split content to fit, and tests
(§11) probe each boundary.

### 3.6 One framing, three roles

Site session, registry, and peer connections share framing/codec but are
separated by TLS ALPN (`hypertok/1`, `hypertok-reg/1`, `hypertok-peer/1`)
and HELLO role. A server must reject registry/peer frames on a site
connection and vice versa. This keeps one codec to implement and fuzz, with
no confused-deputy surface.

### 3.7 Error codes

Fixed registry, append-only, shared by all lanes. v1 set:
`ok, version_mismatch, unsupported_frame, malformed, too_large,
unknown_name, name_expired, name_revoked, age_proof_required,
age_proof_invalid, bad_signature, tls_key_mismatch, capability_denied,
handler_unknown, rate_limited, internal`. ERROR payload always carries the
code + a short human message; clients map codes to their own plain-language
text (server message is diagnostic, never trusted UI — no phishing text from
a rogue server in a system dialog).

### 3.8 Transport decision

**TCP + TLS 1.3 in v1.** QUIC is roadmap: it would help latency and
multiplexing, but 0-RTT replay is dangerous for EVENT (a replayed click is a
real action), implementations are heavier, and lean/simple wins v1.
Head-of-line blocking is mitigated by req_id concurrency being logical, not
physical — acceptable at HyperTok payload sizes. Revisit if asset-heavy
sites hurt in practice; frame format is transport-agnostic on purpose.

No compression in v1 (payloads already small; a decompression bomb surface
is not worth it yet). Flags bit1 reserved so adding it later is additive.

---

## 4. TLS and site identity

1. **TLS 1.3 only.** No 1.2 fallback, no plaintext mode outside loopback
   development (and loopback must be an explicit dev flag, loudly logged —
   same honesty rule as Erin's GPU-fallback rule: never silent).
2. **No WebPKI, no CA.** A site's TLS key *is* its identity key (Ed25519,
   §6). The signed registry record pins the key fingerprint; the client
   verifies the TLS handshake key matches the pin. A self-signed cert
   carrying that key is fine — trust comes from the registry signature +
   transparency log, not from a certificate authority or DNS. This is what
   "our own registry" buys: no ICANN, no CA cartel, no domain-validation
   theatre.
3. **Client certificates optional and pseudonymous.** If the user grants a
   site an identity (§7.3), the client may present the per-site key as a TLS
   client cert or prove possession in AUTH. Default: no client cert, site
   sees an anonymous connection.
4. **Session resumption** allowed within a site; resumption tickets must not
   be usable as cross-site or long-term tracking ids (rotate, short life).
   No cookies exist to fall back on — session state is server-side per
   connection (v0 model) or in client-side script state, never a tracking
   token. A resume-after-drop token, if added, is single-use, hashed at
   rest server-side, and user-visible in site permissions.
5. Registry and peer connections are TLS too, with keys pinned the same way
   (registry root/intermediate in client; peer keys are ephemeral and only
   authenticate the channel, content trust comes from signatures).

---

## 5. Registry service

### 5.1 Shape: one authority, many mirrors

The registry is a *signing authority*, not a server everyone must query.
It publishes signed records; anyone can mirror them; clients verify
signatures locally. Availability can be crowdsourced (mirrors, peer cache,
even the bridge) without diluting trust. The authority itself can be a
small, mostly-offline operation: root key offline, intermediate signing key
online, every issuance appended to a transparency log (§5.5).

### 5.2 Record format (signed object)

Canonical-encoded (§3.1) fields, then Ed25519 signature (§6) over
`"hypertok-record-v1" ‖ canonical bytes`:

| Field | Notes |
|---|---|
| `name` | full name incl. namespace |
| `serial` | monotonic per name; clients reject rollback |
| `owner_key` | Ed25519 public key of the name owner |
| `site_key_fingerprint` | hash of site TLS/identity key (§4) |
| `endpoints` | list of (host, port); host may be IP literal or old-web hostname as *transport hint only* — identity is the pinned key, never the hostname |
| `manifest_hash` | current signed site manifest (§8.2), if any |
| `capabilities_declared` | capability ids the site may request (§9) |
| `created`, `expires` | unix seconds; expiry enforced by client |
| `status` | `active / suspended / revoked / transferred` |
| `alias_of` | optional, same-namespace only (§2.3) |
| `log_index` | position in transparency log (§5.5) |

Registration, renewal, transfer, and endpoint changes are owner-signed
requests (REGISTER) countersigned into a new record serial. Transfer
requires old owner key signature (or governance recovery process, §12) —
the registry cannot silently reassign a name, and the log proves it.

### 5.3 Key hierarchy

- **Root key**: offline, pinned in every client, signs intermediates only.
  Rotation = client update + log entry; plan for it before launch, test it.
- **Intermediate signing key(s)**: online, short-lived (≤ 90 days), sign
  records/snapshots. Compromise = revoke intermediate, root signs a new
  one, clients reject the old via log-published revocation.
- **Owner/site keys**: held by site operators; loss = recovery policy (§12),
  not a protocol backdoor.

### 5.4 Resolution: snapshot-first (privacy + lean)

v0's RESOLVE(name, age token) has a privacy flaw: the registry learns every
name you visit and sees your age token. v1 fixes it:

1. **Snapshot mode (default).** Client periodically fetches a signed
   snapshot of the whole registry (or delta since last serial) from any
   mirror, verifies it, and resolves locally. The registry/mirror learns
   nothing about which names you visit. While the registry is small this
   is also the leanest option: one small download, zero per-visit queries,
   works offline for cached names. Delta format: changed records + tombstones
   + new snapshot serial + signature; client applies only monotonic serials.
2. **Online mode (fallback).** RESOLVE over TLS to a mirror for names newer
   than the snapshot. Response is the signed record verbatim (mirror can't
   forge). For `.xxx`, the client must already hold a valid age credential
   and sends an *unlinkable proof* (§7.2) only if the mirror demands one —
   never a raw identity token, never a name+identity pair. Prefer snapshot
   mode for `.xxx` so the question rarely arises.
3. **Client-side gate regardless of mode.** Even with a snapshot containing
   `.xxx` records, an ungated client refuses to use them (§7.4). The gate
   does not depend on registry cooperation.
4. Caching: respect `expires`; stale-if-offline allowed for `.tok` with a
   visible "may be out of date" state, never for revoked names or `.xxx`
   age decisions. Negative results cached briefly to blunt probing.

Scale note, honestly: full snapshots stop being lean at some registry size
(millions of names). The escape hatch is bucketed snapshots (fetch by name
hash prefix — mirror learns a bucket, not a name) and is roadmap; the
snapshot/delta format must carry a bucket id field from day one so this is
additive.

### 5.5 Transparency log

Append-only Merkle log of every record issuance/transfer/revocation and
intermediate-key change. Clients (or their mirrors) can verify inclusion
proofs; snapshot carries the log root hash + size, signed. Purpose: a
compromised or coerced registry cannot quietly reassign `bank.tok` —
the reassignment is either in the public log (visible, attributable) or
clients reject the record for missing/invalid inclusion. Log witnessing /
gossip between mirrors is roadmap; v1 is log + inclusion proofs + root in
snapshot.

### 5.6 Registration policy hooks (protocol side)

Protocol provides: proof of owner-key possession, first-come registration
request, renewal before expiry, grace period then release, reserved list
(§2.1). Policy decides (Erin/governance, §12): fees or free, anti-squatting
rules, dispute/takedown process, `.xxx` registration requirements (e.g.
operator must themselves be age-verified), name recovery. Lane A must not
hard-code policy answers into wire format; status codes and log entries are
the only policy surface clients depend on.

---

## 6. Signing and hashing (one suite for v1)

- **Signatures: Ed25519** everywhere — registry records, snapshots,
  manifests, capability grants, owner requests. One algorithm = one
  implementation to audit in Rust/Tok, small keys/signatures (32/64 B),
  fast verify on lean hardware.
- **Hash: BLAKE3-256** for content addressing, manifest hashes, key
  fingerprints. Fast on the AIO-class hardware this runs on; one hash
  everywhere keeps canonical-encoding rules simple.
- **Domain separation**: every signed object signs
  `"hypertok-<object>-v1" ‖ canonical bytes`. A record signature can never
  be replayed as a manifest signature.
- **Canonical bytes only**: sign the canonical encoding (§3.1), never a
  re-serialisation. Test vectors (§11) pin this down byte-for-byte.
- **Key ids**: fingerprint = BLAKE3(public key), shown to users as short
  grouped hex/base32 for out-of-band comparison.
- **Rotation**: owner/site key rotation = new record serial signed by old
  key (or recovery process); manifest serial monotonic per site; clients
  pin highest serial seen and reject rollback.
- **Revocation**: record `status=revoked` in snapshot delta + log entry;
  intermediate revocation via root-signed log entry. Revocation latency =
  snapshot refresh interval — state it honestly in UX, don't promise
  instant.
- No home-grown crypto beyond composition: TLS, Ed25519, BLAKE3, and the
  age credential (§7.2) all come from reviewed libraries/standards. Tok
  implementations wrap the same algorithms; they do not re-invent them.

---

## 7. Identity and age tokens

### 7.1 Identity model

- A user identity is a **master keypair generated on-device**, never sent
  anywhere. No account, no email, no password server.
- Sites see, at most, a **per-site pseudonymous key** derived from the
  master (HKDF over master secret + site name) and only if the user grants
  identity to that site. Different sites get unlinkable keys; resetting a
  site's identity is one tap and breaks linkability with its past visits.
- Default visit = anonymous. Identity grant is per-site, revocable, and
  listed in one user-visible permissions screen (client lane contract).
- Recovery/multi-device: seed-phrase export and/or device-to-device
  transfer, designed with the client lane; **no server-side recovery**
  (a server that can recover your key can impersonate you). Open decision
  for Erin (§12) — this is the hardest UX in the whole stack.

### 7.2 Age credential: unlinkable by design

Requirements (the contract; scheme choice is a research spike, §12):

1. **Attests only "18+"** (plus issuer id, expiry, assurance level class).
   No name, no date of birth, no document number ever reaches a site or
   the registry.
2. **Unlinkable issuance vs presentation**: the issuer who checked ID cannot
   recognise the credential when presented; two presentations at different
   sites cannot be correlated by sites, registry, or issuer colluding.
   (Anonymous-credential / blind-signature family — e.g. BBS-style or
   Privacy-Pass-style tokens. Pick a reviewed standard; do not invent one.)
3. **Bound presentation**: proof is bound to site name + server nonce +
   epoch, so a captured proof can't be replayed at another site or later.
   A per-site-per-epoch nullifier lets a site rate-limit credential reuse
   without learning who or correlating across sites.
4. **Short expiry + revocation without tracking**: credentials expire
   (suggest ≤ 90 days, renewable); revocation via epoch/accumulator-style
   mechanism that doesn't phone home per presentation.
5. **Device-bound**: credential lives with the master key; presentation
   requires local unlock (PIN/biometric where available). Honest limit:
   this raises the bar, it does not stop a determined adult handing over
   an unlocked device.

Interim step (label it interim everywhere): issuer-signed short-lived token
with random serial, presented only to the client-side gate and, in online
mode, to the mirror. This stops children and casual access but is linkable
if issuer and site collude. It must not ship as "private" — the anonymous
credential is the launch bar for claiming privacy, and the AUTH/RESOLVE
payloads are shaped so swapping schemes changes no frame types.

Issuance (ID check, card check, government e-ID, in-person, etc.) is a
policy/issuer layer above the protocol, per SPEC. Multiple issuers can
exist; clients carry a list of trusted issuer keys (user-editable), and
`.xxx` sites/registry accept proofs from any trusted issuer. Who the
default issuers are is a governance decision (§12), and the answer must
not be "only us, forever" or the gate becomes a monopoly.

### 7.3 What a site learns

| Visit type | Site learns |
|---|---|
| Anonymous `.tok` | IP address, timing, that *a* HyperTok client connected. No id. |
| Identity granted | Per-site pseudonym key (stable for that site until reset). |
| `.xxx` with age proof | "18+, issuer class, epoch" + optional per-site pseudonym. Not who. |
| Agent acting for user (§9) | Agent grant scope, per-site pseudonym if granted. |

### 7.4 Client gate behaviour (contract for client/Pluto lane)

- Fresh client, no credential: `.xxx` names do not resolve, do not appear
  in history/suggestions/search results, links render as gated placeholders
  (name only), **nothing is prefetched** — no DNS-equivalent, no TLS, no
  asset or thumbnail fetch, no peer-cache lookup that would leak interest.
- With credential: gate check happens locally before any network use of the
  record; proof presented via AUTH after TLS to the site (site verifies
  "18+" itself — defence in depth, not registry-only).
- Search/index/bridge surfaces exclude `.xxx` for ungated clients entirely;
  there is no "safe search" toggle to get wrong, the namespace is the toggle.

---

## 8. Peer cache (ZeroNet hybrid, minus the pain)

### 8.1 What peers may serve

Only **signed static content**: site manifests, static tree snapshots, and
assets — all content-addressed by BLAKE3 hash. Dynamic session traffic
(EVENT/DIFF, per-user state) is never peer-served; the origin (or its
chosen server) remains authoritative for interaction. This split is the
"hybrid": origin for state, peers for bytes. It avoids ZeroNet's
everyone-runs-a-server-for-everything weight while keeping its good idea —
signed content any peer can serve and clients still verify.

### 8.2 Site manifest (signed object)

Signed by site key over `"hypertok-manifest-v1" ‖ canonical bytes`:

| Field | Notes |
|---|---|
| `name`, `serial` (monotonic), `prev_hash` | rollback protection |
| `tree_hash` | hash of static/home tree snapshot, if peer-cacheable |
| `assets` | list of (hash, size, kind) — kind is a small enum (image, audio, …), not a MIME free-for-all |
| `capabilities_declared` | must match registry record |
| `created`, `expires` | stale manifests rejected |
| `peer_cache` | `allow / deny` — site opt-out honoured by honest peers/clients |
| `namespace` | copied from name; drives §8.4 rules |

Chunking: assets split into ≤ 256 KiB chunks, each hash-addressed, Merkle
root in manifest for large assets so a client can verify chunks as they
arrive from different peers. Chunk hash mismatch = discard chunk + drop
that peer for the session; never render unverified bytes.

### 8.3 Discovery and transport (phased, honest about NAT)

- **Phase 1 (v1): mirrors and seed boxes.** Registry record/manifest may
  list mirror endpoints; volunteers run seed boxes (a server that caches
  signed content for many sites). Clients fetch from origin or mirror,
  verify hashes. No NAT traversal, no DHT, works on day one, already
  removes origin bandwidth as the bottleneck.
- **Phase 2: true peer exchange.** PEER_HELLO/HAVE/WANT/CHUNK (§3.2) over
  TLS with rotating ephemeral peer ids. Discovery via registry rendezvous
  (signed, expiring peer lists per manifest) first; DHT only if rendezvous
  becomes the bottleneck. NAT traversal (hole-punching/relay) is its own
  design spike — do not promise browser-peer magic in v1. In Pluto, peer
  participation is **opt-in**, with storage/bandwidth caps the user sets,
  and a visible indicator. Nobody's machine becomes a server by surprise.
- Privacy: a peer learns your IP and which chunk hashes you want. Mitigations:
  rotating peer ids, fetch from mirrors for sensitive content, never send
  identity/age material to peers except §8.4's proof where unavoidable.
  State this plainly; peer cache is a bandwidth feature, not anonymity.

### 8.4 `.xxx` and peer cache (gate must not leak)

- Ungated clients never request, store, or serve `.xxx` content (§7.4).
- Gated clients: peer caching of `.xxx` is **off by default**, explicit
  opt-in per user, because hosting adult content carries legal/practical
  risk the user must choose knowingly.
- `.xxx` bundles are encrypted at rest/in peer transit with a content key
  released by origin/registry only against a valid age proof; peers store
  and serve ciphertext blind. A peer therefore cannot be used to bypass the
  gate, and a seized cache is not a plaintext adult library.
- Takedown/revocation: manifest serial bump + record status change;
  honest peers drop revoked hashes on next snapshot; clients reject
  revoked/expired manifests regardless of peer claims.

### 8.5 Incentives and abuse

No token, no coin, no ads. Phase-1 mirrors are altruism/infrastructure
(like the registry mirrors). Abuse controls: per-peer rate limits, chunk
verification before re-serving, storage caps, allowlist mode for seed boxes.
If free-riding kills phase 2, revisit with evidence, not speculation.

---

## 9. Capabilities, no-tracking, AI-friendliness (Lane A surface)

Capability *semantics* belong to markup/script/client lanes; Lane A owns
the wire/registry surface they travel on:

- Capability ids are a fixed, append-only enum shared by all lanes.
  v1 candidates: `identity`, `storage`, `cross_site_fetch`, `timers`,
  `media_capture`, `notifications`, `agent_actions`. Each is declared in
  registry record + manifest (site cannot ask for undeclared powers),
  requested via CAP_REQUEST, granted/denied per site by the user via
  CAP_GRANT, revocable, and listed in one permissions screen.
- No capability = no mechanism: no third-party subresources, no silent
  phone-home, no fingerprinting fields in HELLO (§3.4), no referrer beyond
  (optionally, with grant) the linking site's *name* — never a full path
  or user id. Ads/tracking aren't banned by policy text; there's simply
  no channel to do them through. A site that wants analytics gets, at
  most, aggregate counts it computes server-side from anonymous visits.
- **AI agents**: an agent acts under a scoped, expiring, user-signed grant
  (sites allowed, capability subset, rate limit), presented in AUTH as an
  agent grant — never as the human's master identity, and never with age
  proof unless the human explicitly includes it (an agent must not become
  an age-gate bypass). Semantic tree + stable ids + labelled handlers are
  the agent API; no scraping, no CAPTCHA-by-default (rate-limit by
  per-site pseudonym/nullifier instead of tracking).

---

## 10. Interfaces and contracts other lanes depend on

Freeze order matters: lanes B/C/D should not build against unfrozen shapes.

| # | Contract | Producer → Consumer | Freeze point |
|---|---|---|---|
| C1 | Frame header, type table, limits, error codes (§3) | A → client, server, peer, bridge | Before any native code |
| C2 | Canonical encoding + typed values + tree/diff encoding (§3.1/3.3) | A → markup/script, client, server | With C1; pinned by test vectors |
| C3 | Golden test vectors: frames, records, manifests, proofs (valid + invalid) | A → every implementation (Python ref, Rust, Tok) | With C1; vectors are the spec where prose is ambiguous |
| C4 | Registry record + snapshot/delta format (§5.2/5.4) | A → registry service, client, mirrors | Before registry service build |
| C5 | Site manifest + chunk format (§8.2) | A → server, peer, bridge | Before peer/bridge build |
| C6 | Name grammar + namespace rules (§2) | A → all lanes (one shared validator, no re-implementations) | Immediately |
| C7 | Age proof interface: `prove(site, nonce) → proof`, `verify(proof, site, nonce) → bool + issuer class` | A (scheme spike) → client, server, registry | Interface now; scheme before `.xxx` launch |
| C8 | Capability enum + declare/request/grant flow (§9) | A + script/client lanes jointly | Before capability work in any lane |
| C9 | Identity derivation + per-site pseudonym (§7.1) | A → client | Before identity UX |
| C10 | HELLO capability bits + version negotiation (§3.4) | A → client, server | With C1 |

Rules for all contracts: additive-only within v1; unknown tags/props/frame
types in experimental range tolerated; anything breaking bumps protocol
version and goes through Erin, not a lane-local decision. If a lane needs a
new frame type/capability/error code, it requests an allocation from Lane A
(single allocator prevents collisions).

---

## 11. Test plan (Lane A)

1. **Codec**: golden vectors round-trip in every implementation; canonical
   encoding rejection (non-minimal varint, unsorted keys, trailing bytes,
   invalid UTF-8, >64-bit varint); fuzz decoder with malformed frames —
   no panics, no OOM, ERROR+CLOSE only.
2. **Limits**: each §3.5 boundary at limit / limit+1; asset chunking across
   flags; req_id concurrency and cancellation; idle/HELLO timeouts.
3. **TLS/identity**: pinned-key mismatch fails closed; plaintext refused
   outside explicit dev flag; per-site pseudonyms unlinkable across sites
   (derivation test vectors); identity reset breaks linkability.
4. **Registry**: tampered record/snapshot/delta rejected; expired/revoked/
   rolled-back serial rejected; alias cross-namespace rejected; transfer
   without old-owner signature rejected; transparency inclusion proof
   verified, missing proof rejected; intermediate revocation honoured.
5. **Age gate**: ungated client cannot resolve/connect/prefetch `.xxx`
   (assert zero network traffic to `.xxx` endpoints, incl. peer cache);
   expired/replayed/wrong-site proof rejected; proof unlinkability reviewed
   against chosen scheme's security proof (not just unit tests); interim
   token labelled and tested as interim.
6. **Peer cache**: poisoned chunk discarded + peer dropped; stale/rolled-back
   manifest rejected; `.xxx` ciphertext-only at peers; opt-in/caps enforced;
   origin-down fetch from mirror still verifies.
7. **Privacy**: HELLO contains only specified fields (byte-level assert);
   no third-party connection attempts from a page without grant; snapshot
   mode resolution emits no per-name queries (traffic capture test).
8. **Lean budgets**: counter session byte count vs v0's 511 B (report the
   TLS/signature overhead honestly); snapshot size per 1k names; client/
   server RSS native vs Python reference (17.4/16.1 MiB) — measured, not
   projected, same honesty rule as README.
9. **Interop matrix**: Python reference ↔ Rust ↔ Tok implementations
   against C3 vectors and live sessions before any version is called v1.

---

## 12. Decisions needed from Erin (and open spikes)

1. **Registry governance**: who holds root key, who can issue/revoke, is
   registration free or paid (anti-squatting), dispute/takedown process,
   `.xxx` operator requirements. Protocol supports several answers; launch
   needs one.
2. **Age issuers**: who issues credentials by default, what checks count,
   which jurisdictions first. Plus the anonymous-credential scheme spike
   (C7) — pick a reviewed standard, estimate implementation cost in
   Rust/Tok before committing.
3. **Identity recovery**: seed phrase vs device transfer vs both; what
   happens when (not if) someone loses a device. Hardest UX call.
4. **Peer cache defaults**: opt-in confirmed? Seed-box/mirror hosting —
   who runs phase-1 mirrors, on what hardware (Joel's box is a dev box,
   not public infrastructure — hosting must not need port forwarding,
   per existing constraint).
5. **Single-character and premium names**: reserved, auctioned, first-come?
6. **Repo split** (§13) and naming: `hypertok` family confirmed? Repo
   creation is Erin's/Joel's call, per README status.

Spikes (time-boxed, report before building): anonymous credential scheme;
snapshot size at 10k/100k/1M names; TLS+Ed25519 stack choice for Rust and
Tok; NAT traversal feasibility for peer phase 2.

---

## 13. Repo split suggestion

Start as **one monorepo** (`hypertok`), split only when a piece gets its
own release cadence or outside contributors. Premature splitting is how
contracts (§10) drift. Suggested layout inside it:

```
hypertok/
  spec/         SPEC.md, this plan family, contract docs (C1–C10)
  vectors/      golden test vectors (C3) — consumed by every implementation
  reference/    Python v0 prototype (hypertok.py, examples, tests)
  wire/         frame codec + canonical encoding (Rust first, Tok mirror)
  registry/     registry authority + mirror/snapshot service
  identity/     key derivation, age credential client/issuer reference
  server/       site server (markup/script lanes plug in here)
  peer/         mirror/seed-box + peer exchange
  client-core/  resolution, gate, session — embedded by Pluto engine
  bridge/       HTML→HyperTok converter (gist-browser lane)
```

Split candidates later, in order: `hypertok-spec` (spec+vectors, so other
implementations can depend on it without the code), `hypertok-registry`
(operated service, different deploy cadence), `hypertok-bridge` (may merge
with gist-browser instead). Client engine stays with Pluto once integrated.
All GPL-3.0-or-later. Erin creates repos; nothing here assumes push access.

---

## 14. Phased roadmap for Lane A

| Phase | Deliverable | Gate to next |
|---|---|---|
| P0 | Freeze C1/C2/C6/C10 + golden vectors C3; error/capability registries started | Vectors pass in Python reference |
| P1 | Signed records + snapshot/delta + transparency log (C4); TLS pinning (§4) | Tamper/rollback tests green; mirror serves snapshot |
| P2 | Identity derivation (C9) + interim age token behind C7 interface; client gate behaviour (§7.4) | Zero-traffic ungated `.xxx` test green |
| P3 | Manifest + chunking + phase-1 mirrors (C5, §8.3) | Origin-down verified fetch; poisoned-chunk test green |
| P4 | Anonymous age credential replaces interim token; peer exchange phase 2 | Unlinkability review; opt-in peer test on real hardware |

Each phase reports measured bytes/RSS against v0 numbers, plainly, before
the next starts — same rule as the rest of Erin's projects: proven in
sandbox and seen on real hardware are separate claims.
