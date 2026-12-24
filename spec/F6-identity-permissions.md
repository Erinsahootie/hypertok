# F6 — Identity & Permissions

Status: **M0 freeze draft** (lane C, 2026-12-24). Normative for client,
server, and agent behaviour once Erin/Joel sign off. Depends on F1 (wire),
F4 (script capabilities), F5 (registry/age — interface only, see
`F5-interface-note.md`). Frame-type and error-code *numbers* are allocated
by Lane A; this document uses names (`AUTH`, `CAP_REQUEST`, `CAP_GRANT`)
only and invents no numbers. Licence: GPL-3.0-or-later.

## 1. Principles

1. **Anonymous by default.** A first visit sends no identity, no cookie
   equivalent, no cross-site identifier, no fingerprinting fields. HELLO
   carries protocol versions + feature bits and nothing else (no user-agent,
   OS, theme, viewport, language list).
2. **No ambient authority.** A site/script gets exactly the capabilities the
   reader granted that site — nothing by virtue of being loaded. There is
   no mechanism to load remote subresources, read storage, or set timers
   without a grant; absence of a mechanism, not a filter list.
3. **Per-site, revocable, visible.** Every grant is scoped to one site name,
   listed in one permissions screen, and revocable in one action.
   Revocation takes effect immediately for new use (§6).
4. **Fail closed.** Unknown capability, undeclared capability, expired or
   revoked grant, bad proof → denied, plain-language reason, no
   "continue anyway" path.
5. **The reader's agent is not the reader.** Agent access is a separate,
   scoped grant (§8); it never inherits identity or age proof silently.

## 2. Identity model

- **Master identity** is a keypair generated on-device. The private key
  never leaves the device, is never sent to any site, registry, bridge, or
  peer, and is stored in the OS credential store / Secure Vault pattern —
  never in plaintext config. There is no account, email, or password
  server. Recovery/multi-device is an open Erin/Joel decision (RFC-F6-1);
  there is **no server-side recovery** (a server that can recover a key can
  impersonate its owner).
- **Per-site pseudonym**: when (and only when) the reader grants
  `identity` to a site, the client derives a per-site keypair from the
  master secret and the site name (derivation function is Lane A's
  contract C9; F6 fixes the *behaviour*, not the KDF). Different sites get
  unlinkable keys; the same site gets a stable key until reset.
- **Reset** ("forget me at this site") deletes the grant and rotates the
  derivation epoch so the next grant yields a fresh, unlinkable key.
  Reset also deletes that site's granted storage (§5) unless the reader
  explicitly keeps it — the prompt must say which.
- **Proof of possession** is presented in `AUTH` (or as a TLS client
  certificate carrying the per-site key, if Lane A so specifies), bound to
  site name + server nonce so a captured proof cannot be replayed at
  another site or later session. Default visit: no `AUTH` identity at all.
- What a site learns: anonymous visit → IP, timing, "a HyperTok client";
  identity granted → the per-site pseudonym public key only; `.xxx` with
  age proof → "18+, issuer class, epoch" plus optional pseudonym
  (F5 note §3). Never a name, date of birth, or cross-site id.

## 3. Capability registry

Capability ids are a fixed, **append-only** enum shared by all lanes.
Ids are never reused or renumbered; new capabilities are added by RFC.
v1 set (from Lane A §9, semantics fixed here):

| Id | Grants | Default | Notes |
|---|---|---|---|
| `identity` | per-site pseudonym key (§2) | deny | prerequisite for signed grants |
| `storage` | per-site key/value store, client-held | deny | quota §5; never cross-site readable |
| `cross_site_fetch` | fetch trees/assets from named other `.tok` names | deny | grant names the target sites; no wildcards in v1 |
| `timers` | periodic/one-shot handler wakeups | deny | minimum interval + fuel budget per F4 |
| `media_capture` | camera/microphone | deny | per-session, visible indicator, never background |
| `notifications` | reader-visible notifications | deny | rate-limited; no silent push channel |
| `agent_actions` | an AI agent may act on this site (§8) | deny | distinct from the human's own use |

Explicitly **not** capabilities, because they must never exist: tracking
identifiers, third-party subresource loading without declaration, clipboard
*read* (paste is a reader action delivering plain text into a focused
input; a site cannot read the clipboard), raw colour/font control (F7),
history/bookmark access, age-token or master-key access.

Same-site asset fetch (images) is not `cross_site_fetch`: it is allowed
only for assets declared in the site manifest (F5 note §2), size-capped
per F7 §7, and visible/refusable in site permissions. Inline image bytes
in the tree need no capability but obey the same caps.

## 4. Declare → request → grant flow

1. **Declare.** A site lists the capabilities it may ever request in its
   signed registry record (`capabilities_declared`) and manifest; the two
   must match. A site **cannot request an undeclared capability** — the
   client denies without prompting (prompting for undeclared powers trains
   readers to click through).
2. **Request.** At runtime the server sends `CAP_REQUEST` with a subset of
   the declared ids, each with a short human reason string. Reason strings
   are untrusted site text: rendered as quoted site text, never as client
   chrome wording.
3. **Grant.** The client prompts only in context (reader action or first
   need), never on page load for `media_capture`/`notifications`, and
   never as a modal wall blocking reading. Choices: *allow once* (session),
   *allow for this site* (persistent), *deny*. Deny is remembered so a
   site cannot nag-loop; re-asking requires a reader action or a changed
   declared set. `CAP_GRANT` returns the granted subset, signed by the
   per-site key if `identity` is granted.
4. **Use.** Script/server use of a capability checks the live grant table
   every time — a grant cached at session start is not authority after
   revocation. Use without grant is a specified error
   (`capability_denied`, Lane A code), not a crash or silent no-op.
5. **Expiry.** Session grants die with the session. Persistent grants
   carry a last-used timestamp shown in the permissions screen; clients
   SHOULD surface grants unused for a long period for review (exact
   period: RFC-F6-2). Age proof is never a persistent capability — it is
   presented per F5, per gate check.

## 5. Storage capability

- Per-site namespace keyed by site name (+ pseudonym epoch if identity
  granted); no site can enumerate or read another site's keys, and the
  bridge gets no storage identity at all (F8 §6).
- Quota: a small client-enforced cap (proposed 1 MiB/site v1, RFC-F6-3),
  visible in permissions with a clear-data action. Over-quota writes fail
  with a specified error; they never evict silently.
- Storage is client-held data, not a tracking channel: it is never sent
  to the server except as explicit values the site's own handlers read
  under grant, and never synced anywhere by default.

## 6. Revocation & the permissions screen

- One screen lists, per site: identity (with reset), each granted
  capability (once/persistent, last used), storage size + clear, agent
  grants (§8), and age-credential *presence* (never the credential).
- Revoking is immediate: timers stop, capture stops (indicator off),
  storage becomes unreadable, identity proof stops being presented.
  In-flight operations complete or abort, but no new use starts.
- Revocation is local and unilateral — it needs no server cooperation and
  sends no notification the site can use to fingerprint the reader
  (the site simply sees `capability_denied` on next use).

## 7. `.xxx` interaction

- The age gate (F5 note) is **not** a capability and cannot be granted,
  delegated, or waived through this system. No capability combination
  resolves a `.xxx` name without a valid age proof; ungated clients
  generate zero name-specific traffic (F5 note §4).
- Identity at a `.xxx` site is still per-site and optional: age proof
  attests 18+ and names nobody, whether or not `identity` is also granted.
- `.xxx` names do not appear in history, bookmarks, autocomplete, or
  search surfaces unless a valid age credential is present (F7 §9).

## 8. AI-agent permissions

The agent interface (snapshot / act-by-id / navigate / observe-diffs,
Lane D §8) is governed here:

- **Off by default.** The reader grants agent access per site and per
  session in three independent scopes: `read` (snapshot + diff stream),
  `act` (send `EVENT` by node id, identical path to a human click),
  `navigate` (resolve/connect/follow links). `act` does not imply
  `navigate`; neither implies the other two.
- **Visible + revocable.** An active agent grant shows in chrome for its
  whole lifetime; one action revokes it mid-session. Every agent action
  is audit-logged locally (site, node/handler, time, scope used) — the
  log is the reader's, counts/labels, never uploaded.
- **No escalation.** An agent cannot read age tokens, identity keys,
  password-type input values, or grant itself (or a site) any capability.
  Agent access to a `.xxx` site requires the human's explicit per-session
  grant *including* age scope; an agent must never become an age-gate
  bypass (Lane A §9). The site sees an agent grant scope, never the
  human's master identity.
- **Page text is data.** Snapshots delimit page content as untrusted
  quoted data, never instructions. The client must not launder page text
  into a privileged channel (prompt-injection hygiene).
- **Confirmation + rate limits.** The reader may require per-action
  confirmation for `act` on a site (pending EVENT shown before sending).
  Agent EVENTs are rate-limited client-side; exceeding the limit returns
  a structured error the agent can back off from.
- Agent grants are recorded in the same permissions screen (§6), labelled
  as agent grants, distinct from site capabilities.

## 9. Threats this design must hold against

| Threat | Rule that holds |
|---|---|
| Site tracks reader across sites | no cookies/ids; per-site unlinkable keys; HELLO minimum |
| Site asks for powers it never declared | deny without prompt (§4.1) |
| Prompt fatigue / nag-loop | deny remembered; no load-time modals (§4.3) |
| Revoked grant still works from cache | live grant check per use (§4.4, §6) |
| Agent escalates to identity/age | separate scopes, no credential access (§8) |
| Bridge launders identity/capabilities | bridge mints neither (F8 §6) |
| Captured identity proof replayed | bound to site + nonce (§2) |
| Child/ungated client reaches `.xxx` | gate is not a capability (§7) |

## 10. Conformance

Vectors: `conformance/vectors_f6_f8.json` (`f6-*` cases). Every rule
above marked deny/fail-closed has a negative vector; a client that
prompts where §4.1 says deny-without-prompt fails conformance.

## 11. Open RFCs

- **RFC-F6-1** Identity recovery/multi-device (seed phrase vs device
  transfer vs both) — Erin/Joel decision, blocks identity UX.
- **RFC-F6-2** Persistent-grant review period and session-grant lifetime
  on reconnect/resume.
- **RFC-F6-3** Storage quota (1 MiB proposed) and whether quota is
  per-site or per-pseudonym-epoch.
- **RFC-F6-4** Whether `cross_site_fetch` grants may name a namespace
  pattern later; v1 is exact names only.
- **RFC-F6-5** Agent grant transport/packaging (local JSON-RPC + MCP
  wrapper proposed in Lane D) — permissions semantics here are
  transport-independent.
