# HyperTok Plan C — Scripting + Server Runtime

Planning only. No code in this lane until Erin says go.
Sources: `../SPEC.md` (v0, §4 scripting, §5 server/client, §7 security),
`../README.md` (roadmap 1/4, measured wire numbers), `examples/counter.tok`,
Tok context (`~/memory/topics/tok.md`, heads as of 2026-12-23 evening).
Licence: GPL-3.0-or-later, per Erin's 2026-12-23 rule and the repo LICENSE.

Lane boundary: this plan owns the Tok subset, state model, capability
sandbox, native server runtime, sessions, storage, deployment, and the
contracts between them. Wire format/tree codec (SPEC §2), markup (SPEC §3),
registry/age gate (SPEC §1), and the Pluto client engine are other lanes —
this plan consumes their contracts, it does not re-decide them. Where a
decision belongs to another lane or to Erin, it is marked **[decision]**.

---

## 1. Where we start (v0 facts)

- `hypertok.py` (512 lines, Python stdlib) is the reference implementation:
  markup parser, Tok-subset interpreter (`Script.run(name, inputs)`),
  per-connection session state, `serve()` / `_session()`, client, registry.
- Scripting v0 (SPEC §4): `state name: type = literal;`, `fn name() { ... }`
  handlers; assignment, `+=`/`-=`, `list.append(x)`, `if`/`else`;
  expressions with arithmetic, comparison, `&&`/`||`, `len()`, state names,
  `input.<id>`. No imports, no I/O, no network, no filesystem, no unbounded
  loops. Handlers run **server-side per session**; EVENT in, DIFF out.
- Measured: one counter-click DIFF frame < 40 B; whole demo session 511 B.
  Python RSS ~17 MiB server — the native port is where the RAM win is
  (README roadmap 1), but that is an estimate until built.
- v0 limits that this plan must fix in order: one page per site (`GET`
  payload empty), state dies with the connection, no storage, no identity,
  no TLS, HMAC instead of public-key signatures, in-process registry.

## 2. The Tok subset ("HyperTok Tok", working name: `htok-script`)

### 2.1 Principle: whitelist, not blacklist

The subset is defined by what it *includes*, as a grammar + type rules +
host-function table. Anything not listed does not exist — there is no
`import` to ban because the grammar has no import production. This is what
makes the sandbox structural (SPEC §7) rather than a filter, and it is the
same move as the `.xxx` namespace: safety by construction, not by list.

The subset is a *profile* of Tok, not a fork: every valid HyperTok script
should also be valid Tok (modulo the `state`/`input.` surface, §2.3), so
tokc, the IDEs, tok-ai-mini autocomplete, and author skills carry over.
The reverse is false on purpose: full Tok has host builtins
(`readfile`/`writefile`/`argv`), `extern fn`, raw arena control
(`arena_mark`/`arena_reset`), and syscalls — none of those exist here.

### 2.2 Language surface, staged

Stage S1 (parity with v0, formalised):
- Types: `i64`, `f64`, `str`, `bool`, `[T]` (lists), exactly the SPEC §4 set.
- `state` declarations with literal initialisers (§3).
- Handler fns: no params, no return (inputs arrive via `input.<id>`).
- Statements: assignment, compound assignment (`+= -= *= /= %=` — Tok grew
  `/=`/`%=` 2026-12-21, keep parity), `if`/`else`, expression statements
  limited to whitelisted method calls (`list.append`, later `pop`, `remove`).
- Expressions: arithmetic, comparison, `&&`/`||`/`!`, `len()`, state names,
  `input.<id>`, literals, list literals, indexing with bounds check.

Stage S2 (the useful minimum for real sites):
- Pure helper fns: params + return value, callable from handlers, no state
  access except through params (keeps handlers the only mutation entry).
- Bounded iteration only: `for x in xs { ... }` over a list/str, and
  `for i in range(n)` with `n` clamped by fuel (§4.3). **No `while`, no
  recursion** in S2 — termination is then structural, fuel is a backstop,
  not the only defence. **[decision]** recursion with a depth cap is a
  possible S3; default answer is no until a real site needs it.
- `match` over enums and error values (`!T`, `ok`/`err`/`?`) once
  capabilities return fallible results (§4.2) — Tok already has both
  (structs/enums/match and error values landed 2026-12-13/15), so this is
  profile-widening, not new language work. Structs as state values follow
  in the same step if a site needs them; not before.
- String ops: concat, `len`, slice/compare equality (Tok slice `==` landed
  2026-12-22). No regex, no format-string engine; markup interpolation
  already covers display.

Explicitly never in the subset: imports/modules (`use`), `extern fn`,
`export fn`, pointers/arenas, closures capturing state (Tok closures exist
since 2026-12-21 — excluded here because captured-state lifetimes fight the
transaction model in §3.3; revisit only with evidence), threads, reflection,
eval, dynamic code loading. A script is fully known at load time.

### 2.3 The two non-Tok surface forms

- `state name: type = literal;` — desugars to a typed slot in the session
  state record (§3). Initialiser must be a literal or literal list, so a
  fresh session is O(state size) with no code execution.
- `input.<id>` — read-only view of the EVENT input map, typed by the markup
  node it names (`input` node → `str`; checkbox/slider later → `bool`/`i64`).
  Reading an id that does not exist in the markup is a **load-time error**,
  not a runtime `""` (v0's `_Inputs` returns `""` silently — a silent
  nothing is a bug; kill that in S1). The script↔markup cross-check runs at
  site load: every `on_click=<handler>` names a real handler, every
  `input.<id>` names a real input node, every `{expr}` in markup names real
  state or a loop variable. A site that fails cross-check does not start.

### 2.4 Execution engine: interpreter first, native compile later (maybe)

Options:
1. **Bytecode interpreter** in the server runtime. Compile subset → small
   bytecode at site load; run handlers on a fuel-metered VM. Portable,
   sandboxable, identical semantics server-side now and client-side later
   (SPEC §4 roadmap: same subset in Pluto, wire unchanged).
2. **AOT native via tokc** per site. Fastest, dogfoods Tok — but running
   author-supplied native code on a shared host needs OS-level sandboxing
   (seccomp/namespaces) and per-arch builds; tokc targets today are
   x86_64/riscv64 Linux (+ wasm/WASI, Windows/macOS cross), no aarch64
   native yet, which matters for phones/small servers.
3. **Tok→WASM** (`tokc --target wasm`, both compilers byte-identical since
   2026-12-18; WASI target 2026-12-23) run in a WASM sandbox. Real
   isolation story, but a WASM runtime is a big dependency for a lean stack.

Recommendation: **(1) interpreter first**. Handler workloads are tiny
(counter click = one increment; the wire cost already dominates). The VM is
also the conformance anchor: one semantics, three homes (server now, Pluto
client later, Python reference for tests). Revisit (2) only for
self-hosted/trusted sites if profiling ever shows handler CPU mattering,
and (3) only if multi-tenant hosting of untrusted authors becomes a goal.
**[decision]** Erin: interpreter-first, or is native-compiled-from-day-one
a point of pride worth the sandbox cost?

VM requirements (contract, whoever builds it):
- Deterministic: same state + same EVENT ⇒ same new state + same DIFF.
  No clock/random except through capabilities (§4.2), which are recorded
  in tests as injected values.
- Fuel-metered: every bytecode op costs fuel; handler budget is a runtime
  config with a sane default (start: 100k ops). Fuel exhaustion = trap (§3.3).
- Memory-capped: per-session state + scratch arena cap (start: 1 MiB state,
  4 MiB scratch). Tok's arena lesson applies: caps are loud traps, never
  silent growth. String/list growth inside a handler is charged to scratch.
- No host pointers, no FFI: the only way out of the VM is the capability
  table (§4.2). Integer overflow: define it (wrap like Tok, or trap) —
  **[decision]**, recommend trap-on-overflow in the subset even if Tok
  wraps, because a counter silently wrapping is a correctness bug a site
  author will not see; whichever is chosen, tests pin it.

## 3. State model

### 3.1 Three scopes, introduced in this order

1. **Session state** (v0, S1): declared by `state`, one copy per session,
   dies with the session. This is the whole model until storage lands.
2. **Persistent per-identity state** (S3, needs identity + storage, §6):
   `state` gains a scope marker, e.g. `state persist count: i64 = 0;`
   **[decision: syntax]** — loaded at session start for the granted
   per-site pseudonymous identity (SPEC §1), written back transactionally.
   No identity granted ⇒ persist state behaves as session state and the
   site must still work (graceful degradation, like unknown tags).
3. **Site/shared state** (S4, only when a real site needs it — a guestbook,
   a shared counter): `state shared ...`, one copy per site, mutated under
   a per-site lock, with change broadcast to connected sessions as DIFFs.
   This is the first feature that makes HyperTok feel alive vs. the old
   web, and the first that can be abused (spam, contention) — it waits
   until sessions/storage/identity are boring.

Derived values are not state: markup `{expr}` and helper fns compute them.
No computed-state cache until profiling demands one.

### 3.2 Schema and versioning

- The set of `state` declarations is the site's state schema; it gets a
  schema hash in the site bundle (§7). Persisted state records the hash.
- On deploy with a changed schema: additive changes (new field with
  literal default) migrate automatically; removed/renamed/retyped fields
  need an explicit migration fn in the script or the old value is dropped
  with a loud log line. Never silently reinterpret bytes.
- State serialisation reuses the wire typed-value encoding (SPEC §2 tags
  0–5) so one codec serves wire, storage, and tests. Lists/strings are
  length-prefixed already; add a max-size check on decode (hostile or
  corrupt stored state must fail closed to defaults + log, not crash).

### 3.3 Transactions: a handler is atomic

- Handler runs against a copy-on-write view of state. On success: commit,
  re-render, diff, send DIFF. On trap (fuel, overflow, bounds, capability
  error not handled): **roll back to pre-handler state**, send ERROR frame
  with a stable error code (§8.3), keep the session alive. The client
  never sees a half-applied mutation, and the tree it holds always matches
  server state — that invariant is what makes DIFF-only updates safe.
- Capability side effects (§4.2) split in two: reads are free; writes
  (storage put, shared-state commit) are staged and applied at commit, so
  rollback is real. Anything that cannot be staged (sending a fetch) is
  either forbidden mid-handler or explicitly documented as at-most-once
  outside the transaction. Default: forbid; add later with eyes open.

## 4. Capability sandbox

### 4.1 Threat models (be explicit, they differ)

1. **Host vs site author**: a multi-tenant `hypertokd` runs scripts it did
   not write. Sandbox must protect the host and other tenants. (v0 threat:
   none — you run your own site. Design for this anyway; retrofitting
   isolation is how stacks die.)
2. **Client vs site** (client-side execution, roadmap): Pluto runs a site's
   script on the reader's machine. Sandbox must protect the reader: no
   ambient network/filesystem, per-site grants, revocable. This is the
   SPEC §4 "opposite of JavaScript's ambient authority" case.
3. **Site vs visitor**: a site must not learn more about a visitor than
   granted — per-site pseudonymous identity only on grant (SPEC §1), no
   cookies, no third-party requests by default (SPEC §7). Server-side,
   this means the runtime must not hand scripts ambient visitor data
   (IP, headers-that-aren't, cross-site ids) beyond declared capabilities.

One capability system serves all three: the grantor differs (host operator
in 1, user in 2, protocol rules in 3), the mechanism does not.

### 4.2 Capability catalogue (staged, each is opt-in per site)

Declared in the site manifest (§7.2), granted by operator/user, absent =
the host function does not exist in that site's VM (link-time absence, not
a runtime permission check that can be forgotten).

| Capability | Surface (sketch) | Stage | Notes |
|---|---|---|---|
| `log` | `log(msg)` | S1 | Server log only, rate-limited, length-capped. The one freebie — debugging without it is misery. |
| `clock` | `now() -> i64` (unix s) | S2 | Breaks determinism; injected in tests. Coarse (seconds) on purpose. |
| `random` | `rand_i64(lo, hi)` | S2 | Seeded per session server-side; client-side needs user grant? No — randomness harms nobody; grant-free but declared. |
| `storage.kv` | `kv_get(key) -> !str`, `kv_put(key, val)`, `kv_del(key)` | S3 | Per-site, per-identity namespace (§6). Quota per identity. Staged writes (§3.3). |
| `identity` | `identity() -> !str` (pseudonym) | S3 | Errors if user didn't grant. Never a global id. |
| `timer` | `after(ms, handler)` | S4 | Server-side: scheduled handler run + DIFF push. Needs push-capable session (§5.3). Rate/count capped. |
| `fetch.site` | `fetch(name, path) -> !Tree` | S4 | Cross-site read, allowlist in manifest, no ambient web. The tracker-killer: if it isn't declared, it cannot phone home. |
| `shared` | `state shared` (§3.1) | S4 | Write access is itself a capability; read-only shared state can be grant-free. |

Never capabilities, at any stage: filesystem paths, raw sockets, process
exec, environment variables, other sites' storage, registry writes from a
script. If a future need seems to require one, it gets a new narrow
capability designed for that need, not a general escape hatch.

### 4.3 Resource limits (the unglamorous half of sandboxing)

Per handler: fuel, scratch memory, wall-clock deadline (backstop).
Per session: state size, EVENT rate (token bucket; a click flood gets
ERROR + slowdown, not a melted core), input map size, string lengths.
Per site: session count cap, storage quota, log rate.
Per host: total sessions, total memory, accept rate.
All limits: config with defaults, loud logs on breach, ERROR frame with a
stable code, session survives unless the breach is protocol-level.
Numbers get tuned from load tests (§9), not guessed forever — but defaults
ship in S1, not "later".

## 5. Server runtime (native)

### 5.1 Language choice for `hypertokd`

- **Rust**: Pluto is Rust; codec/tree/diff code can be shared with the
  client engine lane; TLS and async networking have mature crates; memory
  safety for a network-facing daemon. Cost: another Rust codebase, and
  "Tok everywhere" purity takes a hit.
- **Tok**: dogfooding, token-lean, fast, self-hosting story; tokc targets
  x86_64/riscv64 Linux natively today. Cost: networking/TLS/concurrency in
  Tok means `extern fn` into libc (the tok-tools pattern — proven, but
  every syscall is hand-wrapped), no TLS library story yet, arena
  discipline for a long-lived daemon is exactly the IDE-leak lesson
  (arena_mark/reset per request/session is the known pattern), 6-register
  arg limit shapes APIs (struct-pack wide calls).
- **Hybrid**: Rust daemon + script VM written in Tok, compiled `--lib`
  (C-ABI export landed 2026-12-15, host proofs in C and Rust) and linked
  in. Dogfoods Tok where it is strongest (the language engine), Rust where
  it is strongest (sockets/TLS/threads). Cost: FFI seam to maintain, two
  build systems.

Recommendation: **hybrid, phased** — S1 daemon in Rust with the VM in Rust
too (fastest path to a correct, testable server; semantics pinned by the
conformance suite), then port the VM to Tok behind the same bytecode +
host-table contract once the contract stops moving. If Erin wants Tok-first
on principle, the fallback is Tok daemon + extern libc sockets + no TLS
until a Tok TLS story exists — say so plainly and accept the delay.
**[decision]** Erin: Rust-first/hybrid, or Tok-first?

Either way: single static binary (SPEC §5), no runtime deps, config file +
CLI flags, `--version`, structured logs to stderr, graceful shutdown
(finish in-flight handlers, close sessions with ERROR/shutdown notice).

### 5.2 Concurrency model

- One connection = one session (SPEC §2). Sessions are independent except
  shared state (§3.1) — so: thread-per-session up to a cap, or a small
  async reactor. Lean beats clever: start thread-per-session with a hard
  cap (hundreds, not millions — this is a lean stack for real sites, not a
  hyperscaler cosplay), measure, then decide. Handler execution never
  blocks other sessions except on the shared-state lock, held only for
  commit.
- Rendering + diffing is pure CPU on session-local data; keep it on the
  session thread. No global render lock, ever.
- Backpressure: bounded outbound queue per session; a client that stops
  reading gets its DIFFs coalesced (latest tree wins — diffs are
  recomputed from last-sent tree, so dropping intermediate diffs is safe)
  and eventually disconnected at a queue cap. This falls out of the
  retained-tree design; make sure the implementation actually does it.

### 5.3 Sessions

- v0: session = TCP connection; state born at connect, dies at close.
- S2: **resume**. Server issues a signed session token (site-bound,
  expiry, state-schema hash) in HELLO reply; client reconnecting with it
  within TTL (start: 10 min idle) reattaches to the same state. Server
  keeps last-sent tree hash; on resume, client sends its tree version,
  server replies with a DIFF from that version or `replace_root` if too
  stale. This is what makes HyperTok survive Wi-Fi drops and laptop sleep
  — table stakes the old web gets from cookies+reload.
- Session token is not identity and not a cookie: it is per-site,
  short-lived, carries no cross-site meaning, and the client may drop it
  at will (new session, fresh state). Persist state (§3.1) keys off
  granted identity, never off the session token.
- Idle timeout + PING/PONG keepalive (frames 9/10 already specified).
  Server-initiated push (timer/shared-state DIFFs, S4) rides the same
  connection; no separate push channel.
- Multi-page sites: `GET` grows a path payload and `link` nodes navigate
  within the site (new tree, same session, state persists across pages —
  that is the point of session state). **[decision]** path syntax and
  whether state is per-site or per-page; recommend per-site state,
  per-page markup+script files sharing one script module. Coordinate with
  markup/protocol lanes; this plan only needs "session outlives page".

### 5.4 What the server never does

No serving files from arbitrary paths (site bundle only, §7), no directory
listing, no HTTP compatibility mode, no user-agent sniffing, no analytics
beacon. If it is not in the protocol, the server does not improvise it.

## 6. Storage

- Engine: start with an embedded KV the runtime owns. Options: SQLite
  (boring, proven, one dependency, WAL mode) vs. append-only log + index
  in our own format (lean, ours, but we become a database vendor).
  Recommendation: **SQLite first** behind a narrow internal interface
  (`get/put/del/scan-prefix` per namespace); replace only if it measurably
  hurts. **[decision]** if "no third-party anything" is a hard rule, say
  so and we budget for the log-structured store properly.
- Namespaces: `(site, identity, key)` for `storage.kv`;
  `(site, identity)` for persist state; `(site)` for shared state.
  A script can only ever name keys inside its own namespace — the
  namespace is part of the capability handle, not a string the script
  supplies. Cross-site reads do not exist.
- Quotas: per-identity byte cap (start: 1 MiB), per-site cap, key/value
  size caps. `kv_put` over quota = `err`, handler decides; never silent
  eviction of user data.
- Durability: persist-state and kv writes commit with the handler
  transaction (§3.3) — one SQLite transaction per handler commit.
  Backup = copy the file; document it, test restore.
- No storage at all until S3: S1/S2 sites are stateless across sessions
  and must be honest about it in docs, so nobody builds on sand.

## 7. Deployment

### 7.1 Site bundle

A site is a directory (later a single signed archive):
```
mysite/
  site.toml        # manifest (§7.2)
  page.htok        # markup (one per page, S2+)
  script.tok       # subset script (one per site)
  assets/          # images etc., referenced by name, size-capped
```
`hypertokd check mysite/` validates everything offline: markup parses,
script type-checks against the subset, cross-checks (§2.3) pass,
capabilities declared are known, assets within caps. `check` passing is
the deploy gate; the server refuses to start a site that fails it.
Author loop: `hypertokd dev mysite/` — local server + file-watch reload
(new sessions get new code; live sessions finish on old code or get a
`replace_root` + state migration per §3.2 — **[decision]**, recommend
new-sessions-only for simplicity, it is a dev tool).

### 7.2 Manifest (`site.toml`)

```toml
name = "counter.tok"          # or .xxx — namespace is a deployment fact
version = "0.1.0"
capabilities = ["log"]        # §4.2; absent = none
[limits]                      # optional overrides, clamped by host maxima
session_state_kib = 256
```
The manifest is what the operator/user grants against: capabilities the
site *asks* for vs. grants the host/user *gives* — effective set is the
intersection, and a site asking for an ungranted capability still runs
with that host function absent (script must handle `err`/absence where
the surface allows, or `check` warns loudly at deploy).

### 7.3 Running it

- `hypertokd serve --site mysite/ --listen 0.0.0.0:7788` (port TBD by
  protocol lane; 7788 is the v0 demo port). Multi-site hosting: one
  daemon, many bundles, routed by the name in HELLO/resolve — S3+, after
  single-site is boring. Per-site process isolation for untrusted
  tenants is an S4 hosting question, not an S1 blocker.
- TLS: required before any real deployment (SPEC §7). No DNS ⇒ no ACME
  as-is; certificates bind to the `.tok` name and are issued/anchored by
  the registry (same trust root as signed records, SPEC §1) — coordinate
  with registry lane. Until then: plain TCP on loopback/Tailscale only,
  and the daemon warns loudly on non-loopback plain binds. Joel's box
  reality: no router control, Tailscale chosen for hosting — HyperTok
  deployment must not require port forwarding to be useful at home.
- systemd unit + log rotation notes in repo; static binary, no installer
  magic. Versioning: semver, patch=fixes/minor=features (Erin's rule);
  family VERSION sweep if HyperTok joins the Tok family version train —
  **[decision]**.
- Registry record update (name → host:port, signed) is the publish step;
  `hypertokd publish` helper once the networked registry exists (roadmap 2,
  other lane). Until then, manual/local records, honestly labelled.

## 8. API contracts

### 8.1 Wire (consumed, not owned)

Frames HELLO/GET/TREE/DIFF/EVENT/ERROR/PING/PONG per SPEC §2. This lane's
requirements on that contract: EVENT carries handler name + typed input
map; DIFF ops keyed by node id; ERROR carries a stable code + message
(§8.3); HELLO negotiates version + (S2) session resume token + (S3)
identity grant. Any change there is the protocol lane's call — flag needs,
don't fork the format.

### 8.2 Host-function table (the VM↔runtime contract)

- Versioned table: each capability function has a stable numeric id, typed
  signature in subset types, and a since-version. Scripts compiled against
  table vN run on runtime ≥ vN; unknown id at load = site refuses to
  start (fail closed, loud log), never a runtime surprise mid-handler.
- All host functions are total: they return a value or `err(code)`.
  No host function panics across the VM boundary; a runtime bug traps the
  handler, rolls back (§3.3), logs loudly, session survives.
- This table is also the client-side contract later: Pluto implements the
  same ids with user-granted capabilities. One table, two grantors (§4.1).

### 8.3 Error codes (stable, documented, tested)

Sketch: `E_HANDLER_UNKNOWN`, `E_INPUT_TYPE`, `E_FUEL`, `E_MEMORY`,
`E_OVERFLOW`, `E_BOUNDS`, `E_CAPABILITY`, `E_QUOTA`, `E_RATE`,
`E_SESSION_EXPIRED`, `E_SCHEMA`. Codes are API: never renumber, only add.
Client shows a plain-language message; the code is for logs/tests.

### 8.4 Author-facing contract

`check` diagnostics point at file:line with the subset rule violated
("`while` is not in the HyperTok subset; use `for x in xs`"), in the
spirit of Tok's diagnostics parity work. If an author has to read VM
internals to fix a script, the contract has failed.

## 9. Tests

- **Conformance suite** (the keystone): script+markup+EVENT-sequence →
  expected state/DIFF/error-code cases, data-driven, run against (a) the
  Python reference, (b) the native VM, (c) later the Pluto client VM.
  v0's 8 tests (`tests/test_hypertok.py`) seed it; counter/list/`.xxx`
  gate cases must pass identically everywhere. Differential testing is
  the house style (tok-js vs Node, tokc opt/no-opt) — same here.
- **Sandbox tests**: scripts attempting imports/I/O/unbounded loops/
  memory bombs/fuel bombs/overflow/bounds escapes; each must fail at
  load or trap+rollback with the right code, session alive, state intact.
  Capability absence tests: undeclared capability = link failure at load.
- **Transaction tests**: handler traps after partial mutation + staged
  kv_put ⇒ state and storage byte-identical to before.
- **Session tests**: resume within/after TTL, stale-tree resync
  (`replace_root` path), token for wrong site/schema rejected, EVENT
  flood rate-limited, slow-reader coalescing.
- **Fuzzing**: markup parser, script parser, wire codec, stored-state
  decoder — no panics, no hangs, bounded memory on garbage input.
- **Load/soak**: N sessions clicking at human rates on Joel's-box-class
  hardware (i5-4590S, 10 GB): report RSS/session, handler latency p50/p99,
  DIFF bytes — measured, dated, honest like the README table. The
  "low single-digit MiB" claim gets proven or retracted here.
- **On-box proof**: sandbox-green ≠ seen working. Each stage ends with a
  short on-box checklist (serve counter, click from Pluto/other client,
  kill Wi-Fi, resume) before it is called done.

## 10. Repo layout (proposal)

One repo, `hypertok` (Erin creates it — Muse GitHub App cannot; push only
on her word, per standing rules). GPL-3.0-or-later throughout.

```
hypertok/
  SPEC.md  README.md  LICENSE  VERSION  CHANGELOG.md
  plan/                  # these lane plans
  proto/                 # wire codec + tree/diff (shared server/client)
  script/                # subset grammar, checker, bytecode, VM, host table
  server/                # hypertokd: sessions, storage, deployment
  client/                # reference client; Pluto engine lives in Pluto repo
  reference/             # hypertok.py, kept as executable spec + test oracle
  examples/              # counter + one site per new capability as they land
  tests/                 # conformance cases (data) + runners per implementation
  docs/                  # author guide: subset reference, capabilities, deploy
```

If the hybrid path (§5.1) is chosen, `script/` is the Tok `--lib` boundary
and `server/`+`proto/` are Rust; if Tok-first, all Tok with extern seams
isolated in `server/host.tok`. Either way the conformance suite in `tests/`
is implementation-blind. Python reference stays until the native stack
passes the full suite, then it is archived, not deleted — it is the
readable spec.

## 11. Stages (smallest steps, biggest payoff first)

- **S1 — Native server, v0 parity.** Subset formalised (§2.2 S1) +
  cross-checks (§2.3) + fuel/memory caps + atomic handlers + `log`
  capability + `check`/`serve`/`dev` CLI + conformance suite vs. Python.
  Exit: counter example served natively, click DIFF < 40 B, RSS measured,
  sandbox tests green. No storage, no identity, loopback/Tailscale only.
- **S2 — Real sites.** Helper fns, bounded `for`, `clock`/`random`,
  multi-page + `link` navigation, session resume. Exit: a multi-page
  site survives a Wi-Fi drop mid-session on-box.
- **S3 — Persistence + identity.** `storage.kv`, persist state, identity
  capability, multi-site hosting, TLS via registry-anchored certs
  (with registry lane). Exit: guestbook-class site where your entries
  survive reconnect and are yours only.
- **S4 — Alive.** Shared state + broadcast DIFFs, `timer`, `fetch.site`
  allowlists, client-side execution in Pluto on the same VM contract.
  Exit: two clients see each other's shared-state change live; a site
  script runs client-side with user-granted capabilities only.

Each stage: scoped and told to Erin before starting (Pluto-rounds rule
applied here by analogy), version bumped (patch/minor per her rule),
on-box checklist at the end, push only on her word.

## 12. Open decisions for Erin

1. VM interpreter-first (recommended) vs. native-compile via tokc from
   day one vs. WASM sandbox (§2.4).
2. `hypertokd` language: Rust-first/hybrid (recommended) vs. Tok-first
   with extern-libc networking and deferred TLS (§5.1).
3. Integer overflow in the subset: trap (recommended) vs. Tok-style wrap (§2.4).
4. Persist/shared state syntax: `state persist` / `state shared`
   (recommended) vs. manifest-declared scopes (§3.1).
5. Storage engine: SQLite behind an interface (recommended) vs.
   own log-structured store from the start (§6).
6. Recursion in the subset: no (recommended) vs. depth-capped (§2.2).
7. Does HyperTok join the Tok family VERSION train, or version alone (§7.3)?
8. Repo creation + name: `hypertok` under Erinsahootie, when she says (§10).

Nothing above is built. This plan is ready for Erin's calls on §12, then
S1 scoping.
