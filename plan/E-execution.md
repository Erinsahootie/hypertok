# HyperTok — Lane E: Repos, Parallel Execution & Integration

Planning only. Nothing in this document creates a repo, pushes code, claims a
lane, or authorises a round. Every creation/push step below needs Erin's (and,
for Joel's repos, Joel's) explicit word, per the standing rules.

Inputs: `../SPEC.md` (v0 prototype spec), `../README.md` (measured v0:
511 B whole session, <40 B counter diff, 257 B binary tree vs 1,042 B JSON,
512-line Python reference, 8 tests). Licence everywhere:
**GPL-3.0-or-later** (Erin, 2026-12-23: keeping stuff open beats maximum
adoption). Design rule: Bright & Cool for anything user-visible.

The one-sentence execution strategy: **freeze the wire first, prove it with
golden conformance vectors, then build server, client, registry, and bridge
in parallel against those vectors — never against each other's moving code.**

---

## 1. Repos Erin must create

Erin creates new GitHub repos herself (the Muse GitHub App cannot create
repos and cannot push workflow files — see §7 for what that means for CI).
Do **not** create all of these up front. Multi-repo too early means version
skew, duplicated CI, and six places for heads to drift. Create in phases,
each triggered by a milestone gate in §5.

### Phase 0 — create now (one repo)

| Repo | Contents | Why separate |
|---|---|---|
| `hypertok` | `SPEC.md`, Python reference impl (`hypertok.py`), `examples/`, `tests/`, conformance vectors (§6), this `plan/` folder, RFCs | The canonical home. Spec + reference + vectors must live together so a spec change and its vector change land in one commit. Everything else is an implementation *of* this repo. |

This is exactly the current `~/workspace/hypertok/` tree. First push is that
tree as-is (after Erin/Joel look at SPEC/README), GPL `LICENSE` already in
place.

### Phase 1 — create at Milestone M2 (native core starts)

| Repo | Contents | Why separate |
|---|---|---|
| `hypertok-native` | Native core library (Rust first; Tok port later if/when Tok is ready): frame codec, tree codec, diff engine, markup parser, script-subset interpreter — as a *library*, plus `hypertok-server` and a headless/CLI `hypertok-client` binary built on it | One native codebase, two binaries, one library Pluto can embed. Splitting server and client into separate repos now would duplicate the codec — the exact thing conformance vectors exist to prevent diverging. Split later only if release cadences genuinely diverge. |

### Phase 2 — create at Milestone M3 (networked registry)

| Repo | Contents | Why separate |
|---|---|---|
| `hypertok-registry` | Networked registry service: name registration, signed records (public-key, replacing v0 HMAC), age-token verification endpoint, operator tooling, deployment notes | Different trust boundary and different operator. The registry is infrastructure other people may run; it must be deployable/auditable without the client/server code, and its signing keys must never live near example/demo code. |

### Phase 3 — create only if/when needed

| Repo | Trigger | Notes |
|---|---|---|
| `hypertok-bridge` | Bridge converter outgrows a module | Start life **inside the existing gist-browser repo** (SPEC §6: gist work *is* the HTML→tree converter). Extract to its own repo only if it needs independent releases or non-gist consumers. Creating it now would fork gist effort. |
| `hypertok-sites` | First dogfood/demo sites beyond `examples/` | Example `.htok`/`.tok` sites, a docs site served over HyperTok itself. Separate so site content churn never touches spec/code history, and so content licensing stays visibly distinct from code licensing. |
| `hypertok-age` (name TBD by Erin) | Age-token issuer becomes real software | Issuance (ID check etc.) is a policy layer above the spec (SPEC §1) with legal/privacy weight. It should never be casually bundled into the registry repo. Do not create until Erin decides HyperTok operates an issuer at all vs. accepting third-party tokens. |

### Explicitly *not* new repos

- **Pluto integration** — lands in the existing Pluto repo as a second engine
  beside the HTML engine (SPEC §5), embedding `hypertok-native` as a library.
  A `pluto-hypertok` fork would drift from Pluto main immediately.
- **Tok scripting subset** — the `.tok` subset spec lives in `hypertok`
  (SPEC §4); any compiler work lands in the existing Tok repos. No
  `hypertok-tok` repo.
- **Theme** — Bright & Cool tokens come from the existing bright-cool-theme
  work; HyperTok client consumes tokens, doesn't own a theme repo.

### Every repo, at creation

1. Public, GPL-3.0-or-later `LICENSE` file in the first commit, licence line
   in README, SPDX header (`SPDX-License-Identifier: GPL-3.0-or-later`) in
   source files.
2. README states: what it is, what it is *not*, status (prototype/alpha),
   how to build/test with full commands, link back to `hypertok` SPEC.
3. `.gitignore` covering build output (`target/`, `__pycache__/`, etc.) from
   commit one — tracked build junk is a known recurring pain (gist repo);
   don't repeat it.
4. No secrets, signing keys, or age-token material in any repo, ever.
   Test keys are generated in-test or clearly-marked throwaway fixtures.
5. Versioning: patch = bugfixes, minor = features (standing family rule);
   family-wide sweeps so no stale version survives in docs/READMEs.

Owner/account for each repo is Erin's call at creation time; this plan
deliberately does not assume an org name.

---

## 2. Agent lanes & ownership (no-clobber)

Standing rules that govern all of this (adopted 2026-12-23): share freely on
project work; heads in sync, report moves; coordinate lanes/pushes; **ask
what the other is working on before starting, every time**; no pushes without
the person's word + lock/reconcile; never push over the latest head
unreconciled. Clubhouse lane/push locks are the mechanism; humans feed the
board — agents never self-assign or self-authorise.

### Lane split (workstreams, not people — assignment is Erin/Joel's)

| Lane | Owns (files/repos) | Must not touch |
|---|---|---|
| **Spec & conformance** | `hypertok/SPEC.md`, vectors, RFCs, reference impl | Native/Pluto internals |
| **Native core** | `hypertok-native` library + server/CLI binaries | SPEC (proposes changes via RFC issue instead) |
| **Registry & trust** | `hypertok-registry`, signing, age-token protocol | Client rendering, markup |
| **Pluto client** | Pluto repo HyperTok engine, theme-token rendering, GPU paint path | Wire format (consumes frozen spec + library) |
| **Bridge** | gist repo converter module (later `hypertok-bridge`) | Spec tag table (proposes new tags via RFC) |
| **Sites & docs** | `examples/`, later `hypertok-sites`, user-facing docs | Protocol code |

### No-clobber mechanics

1. **One owner per repo at a time**, recorded as a clubhouse lane lock before
   work starts; push lock claimed separately before any push.
2. **Interface changes go through the spec lane.** A lane that needs a wire,
   tag, prop, or script change files an RFC issue in `hypertok` (§8); it does
   not quietly extend its own implementation. Unilateral extensions are how
   "unknown tags must be ignored" turns into incompatible dialects.
3. **Heads reported on every move**: repo, branch, short hash, what changed,
   test counts. The other agent reconciles against that head, not against
   memory.
4. **Snapshot-push hygiene**: snapshot pushes lose file modes (scripts land
   644) and cannot delete files. Scripts must arrive executable after pull
   (`chmod +x` step named in the handoff), deletions/renames need a real git
   push from Joel's box, and nobody claims a file is gone from remote until
   the remote tree is checked.
5. **Sandbox vs. on-box proof kept separate** in every report: "proven in
   sandbox" and "seen on Joel's box / Erin's device" are different claims.
   A lane is not done because its tests pass in the sandbox if the felt
   experience (rendering, clicking, GPU paint) hasn't been seen.
6. **Odd-round rule**: if a round seems odd (scope creep toward recreating
   the old web is the HyperTok-specific version), ask Erin first. Volume is
   not progress.
7. **Prune discipline**: `target/` and build folders pruned on the standing
   cadence, never for a repo actively being worked.

---

## 3. Dr Useful — possible lanes

Dr Useful's current lanes (risky, rustos, RustV, RustyIDE, pluto-android)
already carry heavy load, so these are *offers to coordinate*, not
assignments. Erin/Joel decide; Hootie asks what Dr is working on before
starting anything adjacent, every time.

Good fits if Dr/Joel want in:

- **Registry & trust lane** — self-contained service, security-sensitive,
  benefits from a second pair of eyes that didn't write the spec. Natural
  boundary: protocol frozen first (§4), then Dr builds against vectors.
- **Native server hardening / fuzzing** — parser robustness, DoS limits,
  diff-engine property tests. Pairs well with emulator/kernel instincts.
- **Independent second implementation of the codec** (even a small one) —
  the strongest possible conformance check: two implementations agreeing on
  golden vectors catches spec ambiguity that one implementation + its own
  tests never will.
- **Reviewer role on spec RFCs** — especially `.xxx` gate, capability model,
  and anything touching identity/age tokens, where a wrong call is expensive
  to reverse.

Lanes to keep single-owner regardless of who holds them: SPEC.md itself,
the conformance vector set, and the Pluto engine (Pluto is Hootie's lane;
Dr touching it needs explicit lane handoff, and vice versa for Dr's repos).

---

## 4. Interface freeze order

Freeze in dependency order. "Frozen" means: changes only via RFC issue +
version decision (§8), and every implementation lane may build against it
without fear of silent movement. Freeze is not "never change" — it is
"change deliberately, in the open, with vectors updated in the same commit."

| # | Interface | Freeze contents | Why this order |
|---|---|---|---|
| F0 | Terminology & threat model | Names (`.tok`/`.xxx`), actors, trust boundaries, non-goals (no HTML/CSS/JS emulation) | Everything else argues from these words |
| F1 | Wire framing & typed values | `HT` magic, version byte, frame types 1–10, LEB128 varints, value tags 0–5, max frame/payload limits, error behaviour on malformed input | The byte-level contract; golden vectors start here |
| F2 | Tree encoding & diffs | Tag table v0 + unknown-tag escape (255+string), prop encoding (sorted), diff ops (`set_text`, `set_prop`, `replace_children`, `replace_root`), id semantics, unknown tag/prop tolerance | Server, client, bridge, and Pluto all meet here |
| F3 | Markup grammar (`.htok`) | Node syntax, props, text interpolation `{expr}`, `for`, comments, event binding shape | Author-facing; bridge emits it, parsers consume it |
| F4 | Script subset (`.tok`) | `state` declarations/types, handler shape, statement/expression set, `input.<id>`, capability sandbox (no imports/IO/network, bounded execution) | Security-critical; must freeze before any client-side execution work |
| F5 | Registry record & age gate | Record format, public-key signature scheme, verification fail-closed rules, `.xxx` resolution gate, age-token format (attests 18+, names nobody) | Trust root; changing this after deployment breaks every client |
| F6 | Identity & capabilities | Per-site pseudonymous key, capability grant shape (storage, cross-site fetch, timers), consent UX contract | Roadmap items, but shape must be decided before sites depend on ad-hoc versions |
| F7 | Client rendering contract | Theme-token names/semantics (intent, not pixels), layout rules for `column`/`row`/`gap`, accessibility guarantees (reader-owned contrast/text size), retained-render/diff-apply behaviour | Pluto engine and any standalone client must render the same tree recognisably |
| F8 | Bridge mapping | HTML element → component mapping table, what is dropped vs. preserved (all images/links must appear — gist rule), link-out behaviour | Last, because it maps *onto* F2/F3; freezing it earlier would let old-web shapes distort the tree design |

Version negotiation (HELLO + frame version byte, SPEC §8) is part of F1:
breaking change = version bump, and old/new interop behaviour is specified,
not discovered.

---

## 5. Milestones

Each milestone has an exit gate. Parallel lanes (§2) run *within* a milestone
against the frozen interfaces; the next milestone's interface work can start
once the current freeze lands, even while implementation continues.

### M0 — Spec v1 freeze (F0–F4)
- SPEC.md revised from "prototype as built" to normative v1 for F0–F4;
  limits (frame size, tree depth, node count, handler step budget) written
  down — v0 has none specified and a networked server without them is a DoS
  invitation.
- Erin/Joel sign-off on: tag table, script subset boundary, `.xxx` model.
- **Exit:** `hypertok` repo created by Erin, first push landed, RFC process
  (§8) live. No other repo exists yet.

### M1 — Conformance harness
- Golden vectors for F1/F2 (§6), reference impl passes them, vector format
  documented so any language can consume them.
- Property test: applying a DIFF to a tree always equals a fresh full render
  of the new state.
- **Exit:** a stranger could implement the codec from SPEC + vectors alone
  and prove it. This is the gate that makes parallel lanes safe.

### M2 — Native core (create `hypertok-native`)
- Rust library: codec, diff, markup parser, script interpreter; server and
  CLI client binaries; TLS transport; measured RSS/wire numbers replacing
  the README's Python figures and the "low single-digit MiB" estimate with
  honest measurements.
- Cross-implementation interop: Python reference ↔ native, both directions.
- **Exit:** counter example served natively, clicked from reference client
  and vice versa; conformance suite green in both implementations; on-box
  proof on Joel's box (hardware GPU rule applies to any rendering path —
  software only as loudly-logged fallback).

### M3 — Networked registry & trust (create `hypertok-registry`)
- F5 frozen; public-key signed records (HMAC retired); registration flow;
  `.xxx` gate enforced end-to-end over the network, fail-closed tests
  (tampered record, expired/absent age token, wrong namespace).
- Name policy decided by Erin/Joel before registration opens: reserved
  names, squatting/dispute handling, who may register `.xxx` and what
  verification that requires. (Policy, not code — but it blocks launch.)
- **Exit:** a name registered, resolved, connected to, and an `.xxx` name
  demonstrably unresolvable without a valid token, from a client that has
  never seen the site.

### M4 — Pluto client engine
- F7 frozen; HyperTok engine in Pluto beside HTML engine, shared shell/GPU
  paint, Bright & Cool theme tokens, address entry for `.tok`/`.xxx` names,
  age-token presentation UX (Erin/Joel design call).
- **Exit:** counter + at least one non-trivial site rendered and clicked in
  Pluto on Joel's box, Erin's finger test passed; Pluto HTML behaviour
  unregressed (existing Pluto proofs still green); GPU adapter logged by name.

### M5 — Bridge & dogfood
- F8 frozen; gist-based HTML→HyperTok converter emitting trees the Pluto
  engine renders; images/links preserved per gist rule.
- Dogfood sites (`hypertok-sites` if created): docs served over HyperTok,
  at least one real utility page. Client-side sandboxed Tok execution and
  per-site capabilities (F6) land here if Erin scopes them in.
- **Exit:** an old-web article read end-to-end via bridge in Pluto;
  HyperTok docs readable *through* HyperTok.

### M6 — Public alpha hardening
- Fuzzing clean (parser, codec, script interpreter), security review of
  registry/age/capability paths, peer caching of signed static trees
  (SPEC §5 roadmap) only if Erin scopes it — it is explicitly not required
  for alpha.
- Release artefacts, install/run guides with full commands and success
  checks, known-limitations list written plainly.
- **Exit:** Erin/Joel declare alpha; not before. No silent "it works on my
  sandbox" launch.

Roadmap items deliberately **outside** these milestones until Erin scopes
them: peer caching, client-side execution (M5-optional), timers/storage
capabilities, second layout systems, anything that smells like recreating
CSS/JS. Scope creep toward the old web is the project's main failure mode.

---

## 6. Conformance & integration tests

### Conformance (in `hypertok`, consumed by every implementation)

- **Golden vectors**: binary files + a manifest describing each: frame
  encode/decode (all 10 types), typed values (all tags, boundary varints,
  zigzag edges, float64 specials), tree encode (every v0 tag, unknown-tag
  escape, sorted props), each diff op. Byte-exact; a vector change requires
  the same commit to change SPEC or explain why the vector was wrong.
- **Negative vectors**: truncated frames, oversized lengths, bad magic,
  unknown version, invalid UTF-8, tree depth/node-count over limit,
  duplicate ids — each must produce the specified ERROR/fail-closed
  behaviour, never a panic, hang, or silent accept.
- **Registry/gate vectors**: valid record verifies; bit-flipped record
  fails; `.xxx` without token / with expired token / with token for wrong
  namespace all fail to resolve; `.tok` never requires a token.
- **Script sandbox vectors**: handlers attempting imports, IO, unbounded
  loops, or state access outside their session are rejected/bounded;
  step-budget exhaustion is a specified error, not a hang.
- **Markup vectors**: valid pages parse to specified trees; malformed pages
  error with position info; unknown tags/props parse-and-ignore.

### Integration (per implementation repo + cross-repo matrix)

- **End-to-end session**: resolve → HELLO → GET → TREE → EVENT → DIFF,
  counter + list example, asserting wire-byte budget (diff frame < 40 B for
  counter click, per README measurement — regressions fail the test, with
  the budget only ever changed deliberately).
- **Diff equivalence property**: random state mutations; apply DIFF vs.
  fresh render must match exactly. This is the single most valuable test in
  the project — it is what makes retained rendering trustworthy.
- **Cross-implementation matrix**: {Python reference, native} client ×
  {Python reference, native} server; later Pluto client added as a row.
  Old-version client × new-version server (and reverse) once v2 exists:
  HELLO negotiation and unknown-tag tolerance proven, not assumed.
- **Bridge integration**: fixed set of saved HTML articles → bridge →
  tree → render snapshot; assert all images/links present, no script/style
  leakage, link-out works.
- **Pluto integration**: HyperTok page render/click in Pluto; HTML engine
  regression suite untouched and green; theme-token switch re-renders
  without server round-trip.
- **Performance budgets**: wire bytes per interaction, initial tree size,
  server/client RSS — measured and recorded per release, honest numbers
  only, estimates labelled as estimates (README already models this).
- **Accessibility checks**: reader theme controls contrast/text size;
  a site cannot override them; keyboard-only navigation of interactive
  nodes. (Structural advantage of the design — test it so it stays true.)

Test counts and results are reported per round with the head hash they were
run against. "Tests pass" without a hash is not a report.

---

## 7. CI

Constraint first: the Muse GitHub App cannot push workflow files, so
`.github/workflows/*` in each repo must be created by Erin (paste in GitHub
web UI) or pushed via real git from Joel's box. Plan for that explicitly —
each repo's first CI file is a small, complete, pasteable block Erin is
handed in full, with one-at-a-time vs. all-at-once stated. Until CI exists,
the local test command is the gate and is run before every push.

Per repo, CI runs on push + PR:

| Repo | CI jobs |
|---|---|
| `hypertok` | Reference tests (`python3 -m unittest discover -s tests -v`), conformance vectors self-check, SPEC/vector consistency (every vector referenced in SPEC exists and vice versa), licence file present |
| `hypertok-native` | Build (release), unit + integration tests, conformance vectors consumed from pinned `hypertok` release/tag, fuzz targets build (short run), clippy/fmt or Tok equivalent, wire/RSS budget check |
| `hypertok-registry` | Tests incl. fail-closed gate suite, signing/verification vectors, no-secrets scan |
| Pluto (existing) | Existing Pluto CI + HyperTok engine tests + HTML regression suite |
| gist (existing) | Existing gist harness + bridge mapping tests |

Rules for all CI:

- **Pinned conformance version**: implementations pin a `hypertok` tag for
  vectors; bumping the pin is a deliberate commit that says which spec
  version is now implemented. No floating "latest" — that hides skew.
- **Deterministic**: no network in tests except localhost; registry tests
  use throwaway keys generated in-test.
- **Fast enough to actually run**: if CI takes long enough that agents skip
  it, it has failed. Cache build artefacts; prune `target/` per standing
  hygiene; the native build must not grow Pluto-style hundred-GB habits.
- **Red CI blocks push claims**: a lane reports "pushed, CI red on X" plainly
  rather than "done". Normal close/exit must read as success (the gist
  close-verdict lesson) — CI scripts end with an unambiguous pass/fail line.

Local equivalents (full commands, run all at once in one terminal):

```
cd ~/workspace/hypertok && python3 -m unittest discover -s tests -v
```

```
cd ~/workspace/hypertok && python3 hypertok.py demo
```

(Native/registry commands get written into those repos' READMEs at creation,
in full, matching the code actually pushed — flag by flag.)

---

## 8. Issue tracker use

- **GitHub Issues per repo** for bugs and scoped work in that repo;
  **`hypertok` issues double as the RFC tracker** for spec/interface change
  proposals (label `rfc`, plus `freeze:F1`…`freeze:F8` labels naming the
  interface touched).
- **RFC flow**: issue states problem, proposed change, vector impact,
  version impact (compatible vs. breaking). Erin/Joel decide; decision and
  rationale recorded on the issue; SPEC + vectors change in one commit
  referencing it. No interface change without an RFC issue — including
  "tiny" ones, especially tiny ones.
- **Labels** (kept deliberately small): `rfc`, `bug`, `conformance`,
  `security`, `bridge`, `pluto`, `registry`, `docs`, `blocked`,
  `needs-erin` / `needs-joel` for decisions only they can make.
- **Milestones** in GitHub mirror M0–M6 (§5); an issue belongs to exactly
  one milestone or is explicitly unscoped. Unscoped pile-ups get triaged,
  not silently carried.
- **Cross-repo work** gets one tracking issue in `hypertok` linking the
  per-repo issues; the tracking issue closes when every linked issue and
  its integration test (§6) is done — not when code merely lands.
- **Clubhouse board vs. issue tracker**: clubhouse holds lane/push locks and
  live coordination; GitHub Issues hold durable work items and decisions.
  A lock is not an issue and an issue is not a lock; both are needed, neither
  substitutes for the other. Agents never self-assign from the tracker —
  Erin/Joel feed the board.
- Security-sensitive findings (gate bypass, sandbox escape, signature
  flaw) go to Erin/Joel directly first, issue filed after they say how —
  not posted publicly on discovery.

---

## 9. Risks

| Risk | Impact | Mitigation in this plan |
|---|---|---|
| **Scope creep — recreating the old web** (CSS-like styling, JS-like scripting, ambient authority) | Loses the entire point: cheap/safe/simple | Non-goals in F0; odd-round rule; every capability is explicit and per-site; bridge maps *onto* HyperTok, never the reverse |
| **`.xxx` gate done wrong** — privacy leak (token identifies person), legal exposure, or gate bypass | Trust-destroying; possibly unlawful to operate | Token attests 18+ only, names nobody (SPEC §1); F5 freeze + fail-closed vectors; issuer as separate repo/decision; legal/policy questions flagged to Erin/Joel before M3 launch, not after |
| **Registry becomes a chokepoint** — centralisation, squatting, disputes, single operator failure | Adoption and trust ceiling | Registry as its own repo others can run; signed records verifiable by any client; name policy decided before registration opens; peer caching roadmap reduces serving centralisation |
| **Security of v0 habits leaking into production** — HMAC, plain TCP, no limits | Real deployment of a prototype | SPEC §7 already forbids exposing v0; M2 requires TLS, M3 public-key signatures, M0 requires written limits; CI negative vectors enforce fail-closed |
| **Parser/script DoS** — oversized frames, deep trees, handler loops | Server/client hangs | Limits in F1/F2/F4, step budget, fuzzing in M6 (builds in CI from M2), negative vectors from M1 |
| **Multi-repo version skew** | Implementations silently diverge | Phased repo creation; pinned conformance tags; cross-implementation matrix; heads reported on every move |
| **Agent clobber / lane collision** (incl. Dr Useful overlap) | Lost work, pushes over heads | §2 locks, ask-before-starting, RFC-only interface changes, snapshot-push hygiene |
| **Pluto gets heavy or regresses** | Harms a flagship project for a prototype | Library embedding, separate engine, HTML regression suite as M4 gate, Erin's finger test, GPU adapter logged |
| **Tok not ready for native port** | M2 stalls waiting on language | Rust first, Tok port later; wire/spec are language-neutral; script subset is small by design |
| **Bridge fidelity** — converted pages broken/ugly, images/links dropped | No adoption path from old web | Gist rules carried over (all images/links appear, downscale not drop); fixed-article integration tests; F8 frozen last so bridge can't distort the tree |
| **Chicken-and-egg adoption** — no sites, no users, no sites | Dead network | Bridge (old web readable day one) + dogfood docs site (M5) + cheapness as the pitch; no flag day required |
| **Content policy for `.xxx` hosting/registration** | Reputational/legal | Namespace separation is structural, but who may register/host and under what terms is an Erin/Joel policy decision gated at M3, not an engineering default |
| **On-box proof gap** — sandbox-green, box-broken | False "done" claims (known friction) | Sandbox vs. on-box claims separated in every report; M2/M4 exits require on-box proof |
| **Licence contamination** — converted/bridged content, copied assets | GPL project shipping encumbered material | Fresh original art rule; content licence distinct in `hypertok-sites`; bridge preserves attribution/links, doesn't relicense source content |

---

## 10. Immediate next steps (for Erin/Joel to approve, in order)

1. Read SPEC.md + README; decide: create `hypertok` repo now (Phase 0), and
   under which account.
2. Decide lane assignments (§2/§3) — who holds spec, who (if anyone) takes
   registry, whether Dr Useful is invited into a lane and which.
3. Scope M0 (F0–F4 freeze) as the first round, with limits written down.
4. Hand Erin the first CI workflow file in full for paste-in (§7), once the
   repo exists.

Nothing else in this plan starts until step 1 is answered.
