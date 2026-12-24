# F5 — Interface Note (client assumptions only)

Status: **interface assumptions for Dr Useful's lane 3** (registry /
`.xxx`), written from the client side (lane C, 2026-12-24). This note
states what the client, F6, F7, and F8 **assume** F5 will provide.
It deliberately does **not** design registry internals: no record
storage, registration flow, snapshot/delta encoding, key hierarchy,
transparency log, governance, or age-issuer operation. Those are
lane 3's to design; if an assumption here is wrong or expensive,
lane 3 files an RFC against this note rather than the client quietly
adapting. Frame/error-code numbers are Lane A's to allocate.
Licence: GPL-3.0-or-later.

Settled context this note builds on (master plan): TLS 1.3, Ed25519
site key pinned in a signed registry record (no WebPKI), snapshot-first
local resolution (no per-visit query leak), unlinkable 18+ credential
(interim token labelled linkable), `.xxx` zero traffic ungated.

## 1. What the client needs, in one list

1. A **signed record** per name carrying the fields in §2, verifiable
   offline by any client with a pinned registry root key.
2. An **age-proof presentation** interface (§3): opaque proof bytes
   the client obtains locally and presents bound to site + nonce.
3. The **zero-traffic ungated** guarantee (§4) as a testable contract.
4. Fail-closed semantics (§5): every verification failure is a
   refusal with a distinguishable reason class, never a fallback.

## 2. Signed record fields the client depends on

Field *names* below follow Lane A §5.2 so lanes share vocabulary;
encoding, signing domain string, and serialisation are lane 3/Lane A
internals. The client reads exactly these and ignores unknown fields
unless marked critical (unknown critical field → fail closed).

| Field | Client use |
|---|---|
| `name` | full name incl. namespace; must match the requested name exactly, namespace included — a `.tok` record never satisfies a `.xxx` lookup or vice versa |
| `serial` | monotonic per name; client pins highest seen, rejects rollback |
| `site_key_fingerprint` | pins the site's Ed25519 TLS/identity key; handshake key mismatch → fail closed, no connect-and-see |
| `endpoints` | list of (host, port) transport hints only; identity is the pinned key, never the hostname |
| `capabilities_declared` | capability ids the site may request (F6 §4.1); must match the site manifest; undeclared requests denied without prompt |
| `manifest_hash` | binds the record to the current signed site manifest (assets, peer-cache policy) if present |
| `created` / `expires` | client enforces expiry; expired record → refusal (stale-if-offline for `.tok` only, visibly labelled, never for revoked names or `.xxx` age decisions) |
| `status` | `active / suspended / revoked / transferred`; anything but `active` → refusal with plain wording |
| `alias_of` | optional, same-namespace only; cross-namespace alias → fail closed (an alias must never move content across the age gate) |
| signature + signer key id | Ed25519 over the canonical record bytes; client verifies against pinned root → intermediate chain; unknown/expired signer → fail closed |

Client assumptions about delivery (not internals): records arrive via
a signed snapshot/delta the client verifies locally (default), or an
online lookup returning the signed record verbatim (fallback) — in
both cases the client verifies the record itself and trusts no
mirror. Snapshot freshness/serial is itself signed and monotonic;
the client can tell "my snapshot is old" from "this name does not
exist", and says which. Bucketed snapshots at scale are roadmap;
if bucketing arrives, the client assumes the mirror learns at most
a bucket, never the name.

## 3. Age-proof presentation (client-facing contract)

The client treats the credential as **opaque**: it stores it in the
OS credential store / Secure Vault pattern (never plaintext config),
shows only its presence/expiry in settings, and never sends the raw
credential anywhere. What F5 must provide is this interface
(Lane A contract C7 shape):

```
prove(site_name, server_nonce) -> proof_bytes      (local, offline)
verify(proof_bytes, site_name, server_nonce)
    -> { ok: bool, issuer_class, epoch }            (site or mirror)
credential_status() -> { present, expires, issuer_class } | absent
```

Behaviour the client relies on:

- **Attests only "18+"** plus issuer class and epoch. No name, date
  of birth, or document number reaches a site, mirror, bridge, or
  peer — ever, including in error messages and logs.
- **Unlinkable**: issuer cannot recognise a presentation; two
  presentations at different sites cannot be correlated by sites,
  registry, or issuer colluding. This is the launch bar for claiming
  privacy. The interim issuer-signed token is **labelled linkable**
  in UI and docs wherever it appears; it must not ship described as
  private. Swapping interim → anonymous credential changes no frame
  types and no client UX beyond the label.
- **Bound**: a proof is bound to site name + server nonce + epoch;
  replay at another site or in a later session fails verification.
  A per-site-per-epoch nullifier for rate-limiting reuse is
  acceptable to the client provided it is unlinkable across sites.
- **Expiry/revocation without phoning home**: short expiry
  (≤ 90 days suggested), renewal is a reader action; revocation
  checking must not require a per-presentation network query that
  leaks where the reader is going. Expired/absent/revoked →
  identical gated behaviour (§4), with "renew" wording when a
  credential exists but lapsed.
- **Where presented**: gate check is local, before any network use
  of the record. Proof is then presented to the *site* after TLS
  (site verifies 18+ itself — defence in depth), and to a mirror
  only in online-resolution mode if the mirror demands one —
  never a raw token, never a name+identity pair. Snapshot mode is
  preferred for `.xxx` so the mirror question rarely arises.
  *(Reconciles Lane D §5 "never sent to the site" with Lane A §7.4
  "proof via AUTH": the raw credential/token is never sent anywhere;
  the unlinkable, site-bound proof is. Flagged as RFC-F5-1 for
  Erin/Joel/lane 3 to confirm.)*
- **Device-bound**: presentation requires local unlock where the
  platform offers it. Honest limit, stated in UI copy: this raises
  the bar; it does not stop an adult handing over an unlocked device.
- **Multiple issuers**: clients carry a user-editable trusted-issuer
  list; proofs from any trusted issuer verify. Default issuer(s)
  are a governance decision, not a client assumption — the client
  must not hard-code "only us, forever".
- **Agents**: an agent never presents age proof except under the
  human's explicit per-session grant including age scope (F6 §8).

## 4. Zero-traffic ungated (the testable contract)

For a client with **no valid age credential** (absent, expired, or
revoked), encountering a `.xxx` name — typed, linked, bookmarked,
in a bridged page, in search results — produces **zero name-specific
network traffic**:

- no resolution query (online mode), no connection, no TLS handshake,
  no prefetch/speculative fetch, no asset/thumbnail fetch, no
  peer-cache lookup, no bridge fetch — nothing that leaks interest
  in that name to any party;
- the name does not appear in history, bookmarks, autocomplete, or
  search/index surfaces; links render as gated placeholders showing
  the name only (no title, thumbnail, or description);
- the reader sees a plain page: adult-namespace site, needs an
  age-verified identity, how to add one / go back. **No "I'm over
  18, continue" button**, no honour-system path, no settings toggle
  that disables the gate;
- periodic generic snapshot refresh is not name-specific traffic and
  may continue, but an ungated client must refuse to *use* `.xxx`
  records even if its snapshot contains them — the gate does not
  depend on registry cooperation;
- search/index/bridge surfaces exclude `.xxx` for ungated clients
  entirely; there is no "safe search" toggle to get wrong.

Conformance asserts this with a traffic-counting harness: ungated
`.xxx` navigation attempts must produce exactly 0 outbound
name-specific requests (vectors `f5-*` in
`conformance/vectors_f6_f8.json`).

## 5. Fail-closed semantics the client maps to UI

Each of these is a refusal, distinguishable by error class so the
client can word it plainly (server/registry message text is
diagnostic only, never trusted UI): unknown name, name expired,
name revoked/suspended, bad signature, signer unknown/expired,
serial rollback, TLS key ≠ pinned fingerprint, age proof required,
age proof invalid/expired, namespace mismatch, alias crossing
namespace, unknown critical field. No failure mode falls back to
plaintext, to an unsigned record, to a different namespace, or to
"connect anyway". Clock skew and offline state fail closed for
`.xxx` age decisions specifically.

## 6. Explicitly not assumed / not designed here

Registration and renewal flows, fees/squatting/disputes, reserved
names, `.xxx` operator verification, name recovery, snapshot/delta
wire format, transparency-log mechanics, root/intermediate key
operations, issuer selection and ID-check policy, peer-cache
encryption for `.xxx` bundles. The client needs the *outputs* in
§2–§5 to behave as specified; how lane 3 produces them is lane 3's
design, reviewed via RFC.

## 7. Open RFCs for lane 3 / Erin / Joel

- **RFC-F5-1** Confirm proof-to-site (AUTH) vs registry-only
  presentation (§3 reconciliation).
- **RFC-F5-2** Anonymous-credential scheme choice (reviewed standard;
  BBS-style / Privacy-Pass-style family) and interim-token lifetime.
- **RFC-F5-3** Trusted-issuer defaults and who may issue.
- **RFC-F5-4** Snapshot staleness limits: how old may a snapshot be
  before `.tok` resolution warns/refuses; `.xxx` is fail-closed
  regardless.
- **RFC-F5-5** Record/manifest field criticality marking (how a
  client knows an unknown field is critical).
