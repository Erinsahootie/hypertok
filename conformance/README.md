# HyperTok Conformance Harness — Contract

Status: **M0/M1 contract draft** (lane C, 2026-12-24). This is the
agreement every implementation lane builds against: Python reference,
native core, registry, Pluto client, bridge. The strategy in one
line: **freeze the wire, prove it with vectors, build in parallel
against the vectors — never against each other's moving code.**
Licence: GPL-3.0-or-later.

## 1. What lives here

```
conformance/
  README.md                  this contract
  vectors_f6_f8.json         permission / theme / bridge / gate cases (F5–F8)
  vectors_f1_f2.json         wire + tree/diff golden vectors   (Lane A/B, M1)
  vectors_f3_f4.json         markup + script-subset vectors    (Lane B/C, M1)
  corpus/                    saved HTML articles for bridge snapshots (F8)
```

Vector files are data, consumable from any language: JSON manifest +
hex-encoded byte strings where bytes matter. No vector may require
network access, wall-clock time, or a real credential — clocks and
keys are fixtures, generated in-test or clearly-marked throwaways.
No secrets, signing keys, or age-token material ever land in this
repo.

## 2. Golden vectors: byte-exact

- Golden vectors pin **exact bytes**: frame encode/decode (every
  type), typed values (every tag, boundary varints, zigzag edges,
  float64 specials), tree encode (every tag, unknown-tag escape,
  sorted props), each diff op, signed-record/manifest canonical
  bytes. Encoding the same value must produce the same bytes in
  every implementation, forever — canonical encoding is what makes
  signatures and hashing well-defined.
- A golden-vector change lands **in the same commit** as the SPEC
  change that causes it, or with a written explanation of why the
  vector was wrong. "Updated the vectors to match the code" without
  a spec reason is a conformance failure, not a fix.
- Where prose is ambiguous, the vectors are the spec — and the
  ambiguity gets an RFC so the prose stops being ambiguous.
- Semantic vectors (F5–F8 behaviour: permission decisions, theme
  fallbacks, bridge mapping, gate traffic) pin **exact outcomes**:
  decision, error class, traffic count, node mapping. "Close
  enough" rendering is not conformance; layout goldens pin box
  coordinates for a fixed tree + viewport + theme.

## 3. Negative vectors: fail closed

Every negative case must produce the **specified** refusal — error
class, no connection, no prompt, no render, as the case states —
and never a panic, hang, unbounded allocation, or silent accept:

- malformed wire: truncated frames, oversized lengths, bad magic,
  unknown version, invalid UTF-8, depth/node-count over limit,
  duplicate ids;
- trust: bit-flipped record, expired/revoked name, serial rollback,
  TLS key ≠ pinned fingerprint, alias crossing namespace;
- gate: `.xxx` with no / expired / wrong-namespace / replayed age
  proof — including the zero-traffic assertion (§5);
- sandbox: handlers attempting imports, IO, unbounded loops, or
  cross-session state access; step-budget exhaustion is a specified
  error, not a hang;
- permissions: undeclared capability request (deny *without*
  prompt), revoked grant reuse, agent escalation (F6);
- bridge: SSRF targets, credential form to foreign origin,
  known-adult origin, script/style leakage (F8).

A negative vector that an implementation "handles" by crashing
cleanly still fails: fail-closed means the specified refusal and a
live client/tab afterwards.

## 4. Budgets are gates

Measured on the reference counter example, asserted in CI, changed
only deliberately (RFC + vector update in one commit):

| Budget | Gate | v0 measured |
|---|---|---|
| Counter-click DIFF frame, total incl. framing | **< 48 B** | < 40 B |
| Counter-click EVENT frame | reported, not gated | — |
| Whole demo session, both directions | reported; regression >10% needs explanation | 511 B |
| Nodes relaid-out per `set_text` diff | O(depth), asserted by count | new assertion |
| Ungated `.xxx` name-specific traffic | **exactly 0 requests** | gate test 8/8 suite |
| Contrast, every tone on its surface, every theme | ≥4.5:1 body, ≥3:1 large/UI | F7 §8 |

Note on the click budget: the <48 B gate is the **DIFF frame** (the
server's reply to a click), matching the v0 measurement of <40 B
with headroom for framing changes. The full EVENT+DIFF round trip
in v0 is ~55 B, so a round-trip <48 B gate would fail the reference
implementation today; if Erin wants the round trip gated at 48 B,
that is an RFC with a wire change, not a silent budget edit.
RSS/startup budgets are per-implementation, measured and reported
honestly per release (estimates labelled estimates); they are
reported in CI, gated only where a lane has set a number.

## 5. How lanes add vectors

1. **Claim the prefix.** Case ids are `<freeze>-<area>-<nnn>`
   (`f6-cap-003`, `f7-theme-002`, `f8-bridge-005`, `f5-gate-001`).
   Ids are append-only: never reused, never renumbered. A retired
   case stays in the file with `"status": "retired"` and a reason.
2. **One behaviour per case.** Each case states: `id`, `spec`
   (document + section), `kind` (`golden` | `negative` |
   `semantic` | `budget`), `given` (fixture state), `when`
   (action/input), `expect` (exact outcome: bytes, decision, error
   class, traffic count). If a case needs a paragraph to explain,
   split it.
3. **Spec first.** A vector for behaviour no spec section states
   needs the spec section (or RFC) in the same commit. Vectors
   never invent protocol: frame types, error codes, capability
   ids, and tags are allocated by their owning lane (Lane A
   allocates frame types/error codes) before a vector references
   them by number; until allocated, vectors reference names.
4. **Reference passes first.** The Python reference (or the owning
   lane's implementation for F5/F8 service behaviour) must pass a
   new vector before other lanes are held to it. A vector nobody
   passes is a wish, labelled `"status": "proposed"` until green.
5. **Property tests sit beside vectors**, not inside them:
   diff-equivalence (apply DIFF ≡ fresh render), codec round-trip,
   fuzz corpora. Properties catch what cases miss; cases pin what
   properties can't say exactly.

## 6. CI: pinned tag, no floating latest

- Implementations consume vectors from a **pinned `hypertok` tag**
  (e.g. `conformance-v1.0.0`). Bumping the pin is a deliberate
  commit stating which spec version is now implemented. Floating
  "latest" hides skew and is forbidden.
- Per-repo CI (Lane E §7): `hypertok` runs reference tests +
  vector self-check (every vector referenced in SPEC exists and
  vice versa, ids unique, JSON valid) + licence present; native
  runs build + tests + pinned vectors + fuzz-target build +
  budget check; registry runs the fail-closed gate suite;
  Pluto runs engine tests + HTML regression; gist runs its harness
  + bridge mapping. Workflow files are pasted by Erin / pushed
  from Joel's box (GitHub App cannot push workflows) — until CI
  exists, the local test command is the gate, run before every push:

```
cd ~/workspace/hypertok && python3 -m unittest discover -s tests -v
```

  (Run all at once in one terminal. Native/registry commands live
  in those repos' READMEs, in full, matching the pushed code.)
- Deterministic: no network in tests except localhost; throwaway
  keys generated in-test. Fast enough to actually run — CI people
  skip has failed. Red CI blocks "done" claims: report "pushed,
  CI red on X" plainly. Normal close/exit reads as success.
- Test counts are reported with the head hash they ran against.
  "Tests pass" without a hash is not a report. Sandbox proof and
  on-box proof are separate claims, always.

## 7. Versioning the vectors

Vector-set version follows the spec: breaking behaviour change =
major bump + RFC; added cases = minor; clarified expectations with
no behaviour change = patch. The manifest header in each vector
file carries `vector_set`, `version`, `spec_refs`, and `status`
per case (`active` | `proposed` | `retired`). Implementations
state the vector-set version they pass in their README.
