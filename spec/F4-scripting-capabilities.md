# F4 — HyperTok Scripting Subset, State, and Capabilities (M0 freeze)

Status: **frozen interface for M0**, 2026-12-24. Lane B/C boundary:
this document freezes the Tok subset, state/handlers, fuel limits,
the capability sandbox (default-deny), and error behaviour. It does
**not** freeze: wire framing or numeric error codes (lane A allocates;
symbolic codes below are proposals to lane A), registry/names/`.xxx`
age proof (lane 3 / F5), identity issuance or permission UX (F6 —
this document freezes only what a script can observe), server
deployment/storage engines (plan C §5–§7), or markup (F3).
Sources: `plan/MASTER-PLAN.md`, `plan/C-scripting-server.md`,
`SPEC.md` §4/§7, `examples/counter.tok`, `hypertok.py` v0 as built.
Companion: `spec/F3-markup-components.md`,
`conformance/vectors_f3_f4.json`.

Tags: **[v0]** implemented in `hypertok.py` and vector-verified;
**[roadmap]** frozen behaviour not yet implemented (vectors marked
`status:"roadmap"` MUST NOT be reported as passing against v0).
§10 lists every known v0 divergence. Changes require an RFC issue in
the `hypertok` repo; widening the subset is append-only in the same
sense as F3's tag table — nothing already valid changes meaning.

## 1. Principle: whitelist, not blacklist

The subset is defined by what it *includes*: the grammar (§3), type
rules (§4), and host-function table (§6). Anything not listed does
not exist — there is no `import` to ban because the grammar has no
import production. Safety is structural, the same move as the `.xxx`
namespace. The subset is a *profile* of Tok, not a fork: every valid
HyperTok script SHOULD also be valid Tok modulo the two surface forms
`state` and `input.<id>` (§3.4), so tokc, the IDEs, and author skills
carry over. The reverse is false on purpose: full Tok's host builtins
(`readfile`/`writefile`/`argv`), `extern fn`, arena control, and
syscalls do not exist here.

Execution model, frozen: a **fuel-metered interpreter** with one
semantics in three homes (server now, Pluto client later, Python
reference as test oracle). Handlers run server-side per session in
S1 **[v0]**; client-side execution of the same subset changes nothing
on the wire (EVENT/DIFF already abstracts where state lives).
Native-compile and WASM routes are not frozen and need their own RFC
with a sandbox story before any untrusted script runs that way.

Staging: **S1** is the frozen core (§3). **S2** additions (pure helper
fns, bounded `for`, `clock`/`random`) and **S3/S4** capabilities are
frozen as *reserved surface* (§6.2): their names/syntax are allocated
here so S1 code cannot squat them, but an S1 checker MUST reject them
with a plain "not in S1" diagnostic. A script declares the stage it
needs in the site manifest; a runtime MUST refuse a script needing a
stage it does not implement (fail closed at load, never mid-handler).

## 2. Determinism

Same state + same EVENT ⇒ same new state + same DIFF. No clock,
randomness, environment, or iteration-order dependence except through
capabilities (§6), whose values are injected in tests. Float
arithmetic is IEEE-754 binary64, round-to-nearest; implementations
MUST NOT contract operations (no fused multiply-add) where that would
change results between homes.

## 3. Grammar (EBNF)

### 3.1 Script file

```ebnf
script     = { state-decl | handler } ;
state-decl = "state" , [ scope ] , ident , ":" , type , "=" ,
             literal , ";" ;
scope      = "persist" | "shared" ;        (* S3/S4 reserved, §5.2 *)
type       = "i64" | "f64" | "str" | "bool" | "[" , type , "]" ;
handler    = "fn" , ident , "(" , ")" , block ;
block      = "{" , { statement } , "}" ;
statement  = assign | compound | append | if-stmt
           | for-stmt                        (* S2 reserved *)
           | expr-stmt ;                     (* capability calls only *)
assign     = ident , "=" , expr , ";" ;
compound   = ident , ("+=" | "-=" | "*=" | "/=" | "%=") , expr , ";" ;
append     = ident , "." , "append" , "(" , expr , ")" , ";" ;
if-stmt    = "if" , expr , block , [ "else" , block ] ;
for-stmt   = "for" , ident , "in" , expr , block ;   (* S2 reserved *)
literal    = int | float | string | bool
           | "[" , [ literal , { "," , literal } ] , "]" ;
```

Lexical rules match F3 §2 (UTF-8, `//` comments string-aware, JSON
string escapes) plus `;` statement terminators. Strings may contain
`;`, `{`, `}` as data **[roadmap — v0's regex splitter breaks on
both]**. Reserved words: F3's set plus `state`, `fn`, `persist`,
`shared`, `input`, `len`, and every capability name (§6.2).

### 3.2 What is not in the grammar (never, any stage)

Imports/modules (`use`), `extern fn`, `export fn`, pointers/arenas,
closures capturing state, threads, reflection, `eval`, dynamic code
loading, method calls other than `list.append` (and S2 `pop`/
`remove`), attribute access other than `input.<id>`, `while`, and
recursion (S2 included; depth-capped recursion is an RFC, default
no). A script is fully known at load time. Each of these, when
written, is a load-time diagnostic naming the rule ("`while` is not
in the HyperTok subset; use `for x in xs`"), never a runtime surprise
**[roadmap — v0 rejects some, silently accepts others, §10]**.

### 3.3 Expressions

```ebnf
expr    = or ;
or      = and , { "||" , and } ;
and     = cmp , { "&&" , cmp } ;
cmp     = add , [ ("==" | "!=" | "<" | "<=" | ">" | ">=") , add ] ;
add     = mul , { ("+" | "-") , mul } ;
mul     = unary , { ("*" | "/" | "%") , unary } ;
unary   = ("!" | "-") , unary | postfix ;
postfix = primary , { "[" , expr , "]" } ;
primary = literal | ident | "input" , "." , ident
        | "len" , "(" , expr , ")"
        | cap-call                          (* §6, stage-gated *)
        | "(" , expr , ")" ;
```

Precedence is as written (tightest last); comparison is
non-associative (`a < b < c` is a load error). `&&`/`||`
short-circuit. F3 interpolation uses this grammar restricted to pure
forms (no `input.`, no capability calls).

### 3.4 The two non-Tok surface forms

- `state name: type = literal;` desugars to a typed slot in the
  session state record. The initialiser MUST be a literal or literal
  list **[roadmap — v0 evaluates arbitrary expressions]**, so a fresh
  session is O(state size) with no code execution. The type
  annotation is required in the frozen grammar (v0 makes it optional;
  accepting its absence is a checker leniency, not grammar).
- `input.<id>` is a read-only view of the EVENT input map, typed by
  the markup node it names (`input`/`textarea`/`select` → `str`,
  `checkbox` → `bool`). Reading an id with no matching field node is
  a **load-time error** **[roadmap — v0 silently returns `""`; a
  silent nothing is a bug]**.

### 3.5 Cross-checks at site load (all **[roadmap]**)

A site that fails any of these does not start; each diagnostic names
file:line and the rule:

1. Every `on_*=<handler>` in markup names a declared handler.
2. Every `input.<id>` names a real field node; every `{expr}` in
   markup names declared state or a `for` variable (F3 §6.1).
3. No duplicate state names, handler names, or state/handler
   collisions (v0 silently overwrites).
4. Every capability called is declared in the manifest **and** in the
   effective grant set (§6.1); every type rule (§4) holds.
5. State initialisers are literals of the declared type.

## 4. Types and expression semantics

Types: `i64`, `f64`, `str`, `bool`, `[T]` (homogeneous lists, nesting
allowed). Checking is static, at load; there are no implicit
conversions except an integer literal/valued `i64` widening to `f64`
in mixed arithmetic and assignment to an `f64` slot. `f64` never
narrows implicitly. `bool` is not a number (`true + 1` is a load
error). Assignment to an undeclared name is a load error **[roadmap
— v0 creates the slot]**; `append` element type must match `[T]`
**[roadmap — v0 accepts anything]**.

- `+ - *` on `i64`: checked; **overflow traps** (`E_OVERFLOW`)
  **[roadmap — v0 is unbounded Python int]**. A counter silently
  wrapping is a correctness bug the author will not see; trap wins
  over Tok-style wrap here (RFC-F4-1, §11).
- `/` on `i64` truncates toward zero; `%` takes the dividend's sign;
  division/remainder by zero traps (`E_DIV_ZERO`). **[roadmap — v0
  `/` yields a float, `7 / 2 = 3.5`]** On `f64`, `/` is IEEE
  division; `%` is `fmod`-style remainder.
- `+` on `str` concatenates **[v0]**; no other string arithmetic.
  String comparison is by Unicode scalar sequence; `len(str)` counts
  Unicode scalar values (code points), `len([T])` counts elements
  **[v0 for ASCII; scalar rule frozen for all]**.
- Indexing `xs[i]`: `i` is `i64`, bounds-checked; out-of-range traps
  (`E_BOUNDS`), negative indices trap **[roadmap — v0 allows
  `xs[-1]`]**. Indexing a `str` yields a one-scalar `str`.
- `==`/`!=` require same-type operands (after widening); ordering
  comparisons on `i64`/`f64`/`str` only. Lists compare element-wise
  for equality only.
- `if` condition MUST be `bool`; no truthiness. `!` takes `bool`;
  unary `-` takes `i64`/`f64`.
- Compound assignment `+= -= *= /= %=` is exactly `x = x op expr`
  with the same typing/trap rules. `+=`/`-=` are **[v0]**;
  `*= /= %=` are **[roadmap]** (Tok parity).

## 5. State and handlers

### 5.1 Session state (S1) **[v0]**

One copy per session, initialised from literals, dies with the
session. Derived values are not state: markup interpolation and
(S2) helper fns compute them. No computed-state cache in S1.
The set of `state` declarations is the site's state schema; it gets
a schema hash in the site bundle. Serialisation (when storage
lands) reuses the wire typed-value encoding; decode is size-capped
and fails closed to defaults plus a loud log, never a crash, never
silently reinterpreted bytes. Schema change on deploy: additive
fields with literal defaults migrate; removed/renamed/retyped fields
need an explicit migration or the old value is dropped with a loud
log line.

### 5.2 Reserved scopes (S3/S4, syntax frozen, semantics roadmap)

`state persist x: T = lit;` — per-identity persistent state, loaded
at session start for the granted per-site pseudonymous identity,
written back transactionally. No identity granted ⇒ behaves as
session state and the site MUST still work. `state shared x: T =
lit;` — one copy per site, mutated under a per-site lock, changes
broadcast as DIFFs; write access is itself a capability (§6.2).
An S1 checker rejects both scopes with a plain diagnostic.

### 5.3 Handlers and atomicity

A handler is `fn name() { ... }`: no parameters, no return value;
inputs arrive via `input.<id>`. Handlers are the only mutation entry
point (S2 helpers are pure: params + return, no state access except
through params). One EVENT runs exactly one handler.

**A handler is atomic.** It runs against a copy-on-write view of
state. On success: commit, re-render, diff, send DIFF. On trap
(fuel, overflow, bounds, div-zero, unhandled capability error):
**roll back to pre-handler state**, send ERROR with a stable code
(§8), keep the session alive, send no DIFF. The client never sees a
half-applied mutation, and its tree always matches server state —
that invariant is what makes DIFF-only updates safe. Capability
writes are staged and applied at commit; anything that cannot be
staged is forbidden mid-handler in S1–S3. **[roadmap — v0 mutates in
place; a trap after `n = 99` leaves `n` at 99, §10]**

An EVENT naming a handler not declared in the current tree (F0) is
`handler_unknown` (F1 code 13), state unchanged, session survives
**[v0 raises; wire behaviour roadmap]**. Input-map entries
whose wire type does not match the field's declared type are
`E_INPUT_TYPE`; unknown input ids in the map are ignored (tolerance),
missing ids read as the field's current/default value, never as a
silent `""` invented by the runtime.

## 6. Capability sandbox (default-deny)

### 6.1 Mechanism

A script's world is exactly: its state, `input.<id>`, `len()`, and
the capability functions in its **effective grant set** — the
intersection of what the site manifest declares (`capabilities =
["log"]` in `site.toml`, absent = none) and what the grantor gives
(host operator server-side; the reader, per site and revocable,
client-side — declare → request → grant flow is F6 §4, and declared
sets in manifest and signed registry record must match). Absence is
**link-time** for the script surface: a capability the site did not
declare does not exist in that site's VM, and referencing it fails
site load **[roadmap]**; a declared capability whose live grant is
absent, expired, or revoked at use time fails that use with
`capability_denied` (F1 code 12) or an `err` value where the surface
allows (F6 §4) — grants are checked live, never cached as authority.
It is never ambient authority of the JavaScript kind. One mechanism serves host-vs-author,
client-vs-site, and site-vs-visitor: the grantor differs, the
mechanism does not. The runtime MUST NOT hand scripts ambient
visitor data (IP, headers, cross-site ids) beyond declared
capabilities; there are no cookies and no third-party requests by
default because no mechanism exists to make them.

Per-session user consent is distinct from the load-time grant: a
capability may be granted to the site yet declined by this visitor
(identity, storage). Those calls return `err` values the script
handles (S3 error values); they do not trap the handler.

### 6.2 Capability catalogue (append-only ids)

Host-function ids are stable, never renumbered, only added; a script
compiled against table vN runs on runtime ≥ vN; an unknown id at
load refuses the site. All host functions are total: value or
`err(code)`, never a panic across the VM boundary.

| Id | Capability | Surface | Stage | Notes |
|---:|---|---|---|---|
| 0 | `log` | `log(msg: str)` | S1 | Server log only, rate-limited, length-capped (1 KiB/msg). The one freebie. |
| 1 | `clock` | `now() -> i64` | S2 | Unix seconds, coarse on purpose; injected in tests. |
| 2 | `random` | `rand_i64(lo, hi) -> i64` | S2 | Inclusive range; declared but grant-free (harms nobody). |
| 3 | `storage` | `kv_get(key) -> !str`, `kv_put(key, val)`, `kv_del(key)` | S3 | F6 capability; per-site namespace (+ pseudonym epoch), quota per F6 §5; writes staged (§5.3). |
| 4 | `identity` | `identity() -> !str` | S3 | F6 capability; per-site pseudonym; `err` if reader didn't grant. Never a global id. |
| 5 | `timers` | `after(ms, handler)` | S4 | F6 capability; scheduled handler + DIFF push; rate/count capped, fuel per §7. |
| 6 | `cross_site_fetch` | `fetch(name, path) -> !Tree` | S4 | F6 capability; grant names target sites, no wildcards in v1. If it isn't declared, it cannot phone home. |
| 7 | `shared` | `state shared` writes | S4 | Script feature, operator-gated; read-only shared state may be grant-free. |

Ids 0–2 (`log`, `clock`, `random`) are host functions granted by the
operator, not reader capabilities; ids 3–6 use the F6 capability
registry names exactly. F6 capabilities with no script surface in
this freeze (`media_capture`, `notifications`, `agent_actions`) are
not callable from scripts. Cross-site `image src` (F3 §9) requires
`cross_site_fetch` naming that site (F7 §7); same-site assets are
manifest-declared and need no capability.
**Never capabilities, at any stage:** filesystem paths, raw sockets,
process exec, environment variables, other sites' storage, registry
writes from a script. A future need gets a new narrow capability
designed for that need, not a general escape hatch.

## 7. Fuel and resource limits

Fuel is the termination backstop; S1's grammar (no loops, no
recursion) makes termination structural, and fuel bounds the
constant factor (huge lists/strings, render expansion). Defaults
below are frozen as *starting* values: a host/operator may lower
them per site via manifest `[limits]`, clamped by host maxima; a
site may not raise them above host maxima. Every breach: loud log,
ERROR frame with stable code, session survives unless protocol-level.

| Limit | Default | Breach |
|---|---|---|
| Handler fuel | 100,000 units | `E_FUEL`, rollback |
| Render/interpolation fuel (per render) | 100,000 units | `E_FUEL`, no DIFF sent |
| Session state size (serialised) | 1 MiB | `E_MEMORY`, rollback |
| Handler scratch (strings/lists built) | 4 MiB | `E_MEMORY`, rollback |
| Single string / list length | 256 KiB / 100,000 elems | `E_MEMORY` |
| Handler wall-clock (backstop) | 100 ms | `E_FUEL`, rollback |
| EVENT rate per session | token bucket, burst 20, refill 10/s | `E_RATE` + slowdown |
| Input map | ≤ 256 entries, ≤ 64 KiB total | `E_INPUT_TYPE` |
| `log` rate | 10/s per session, 1 KiB/msg | excess dropped + counted |

Fuel accounting (abstract units, identical in every home): each
statement and each expression node costs 1; `len`/index cost 1;
string concatenation and `append` cost 1 + ceil(bytes-or-elements
touched / 16); a capability call costs 10 plus its own documented
charge; markup expansion costs 1 per node produced plus
interpolation expression costs. Exact per-op costs may be tuned by
RFC before M2; the budget, the trap, and rollback may not be removed.
**[roadmap — v0 has no fuel, caps, or rate limits at all]**

## 8. Error behaviour (symbolic codes)

Codes are API: never renumbered/renamed, only added. Wire-visible
errors use the F1 §5.1 registry (allocator: Lane A; ERROR payload
`"<name>: <detail>"`); script-specific traps below request
allocations in F1's application/handler range (96–127) and, until
allocated, travel as `internal` (15) with the symbolic name in the
detail. The client shows its own plain-language message; the code
is for logs/tests. Load-time errors refuse the site (§3.5); handler
traps roll back and keep the session (§5.3); neither ever sends a
partial DIFF, and a failed EVENT leaves state and tree exactly as
before (F1 §5.2).

| Code | When | Session |
|---|---|---|
| `E_SCRIPT_SYNTAX` | grammar violation, incl. non-subset constructs (§3.2) | site refuses to load |
| `E_SCRIPT_TYPE` | type rule, undeclared name, duplicate decl, non-literal init | site refuses to load |
| `E_CAPABILITY` → `capability_denied` (12) | undeclared capability referenced / live grant absent | site refuses to load / use denied |
| `handler_unknown` (13) | EVENT names handler not in current tree | survives, ERROR reply |
| `E_INPUT_TYPE` | input map type/size mismatch | survives, no handler run |
| `E_FUEL` | fuel or wall-clock exhausted | survives, rollback |
| `E_MEMORY` → `too_large` (4) | state/scratch/string/list cap | survives, rollback |
| `E_OVERFLOW` | checked `i64` arithmetic | survives, rollback |
| `E_DIV_ZERO` | `i64` `/` or `%` by zero | survives, rollback |
| `E_BOUNDS` | index out of range (incl. negative) | survives, rollback |
| `E_QUOTA` | storage/log/timer quota | survives; `err` where surface allows |
| `E_RATE` → `rate_limited` (14) | EVENT flood | survives, slowed |
| `E_SCHEMA` | persisted state schema mismatch | defaults + loud log (§5.1) |

Diagnostics point at file:line with the subset rule violated; if an
author has to read VM internals to fix a script, the contract has
failed. Error messages and logs MUST NOT contain `password` input
values (F3 §5.4) or capability secrets.

## 9. Conformance

`conformance/vectors_f3_f4.json` is the shared anchor: parse/render/
handler golden and negative cases, each `implemented` (verified
against `hypertok.py`) or `roadmap` (frozen expectation, v0
diverges). The native VM and later the Pluto client VM MUST pass the
same file; differential testing is the house style. Sandbox cases
(imports, I/O attempts, fuel/memory bombs, overflow, bounds,
capability absence) are first-class vectors, not afterthoughts.
Fuzzing targets: markup parser, script parser, stored-state decoder
— no panics, no hangs, bounded memory on garbage input.

## 10. Known v0 divergences (nonconformances, not spec)

Verified against `hypertok.py` 2026-12-24; each has a `roadmap`
vector. **v0 must not run untrusted scripts**: it evaluates
expressions with Python `eval` behind a character whitelist, which
leaks method calls (`s.upper()` evaluates) — the frozen grammar has
no such production. Fixing these is implementation work, not an RFC:

1. `&&`, `||`, `!` are rejected/broken despite SPEC §4 claiming them
   (`_EXPR_OK` excludes `&`/`|`; `!` is never translated).
2. `else` branches never execute (statement splitter/regex); the
   handler silently does nothing.
3. `*=`, `/=`, `%=` unsupported. `/` on ints yields `float`.
4. No type checking: undeclared assignment creates state, `append`
   accepts wrong element types, duplicate state/handler declarations
   silently overwrite, state initialisers evaluate arbitrary
   expressions, handler parameters make the handler vanish.
5. `input.<missing>` silently reads `""`; no markup↔script
   cross-checks of any kind.
6. No atomicity: a trap mid-handler leaves partial mutations live.
7. No fuel, memory caps, rate limits, or capability system; overflow
   is unbounded; negative indices wrap Python-style.
8. `;` or `}` inside a string literal breaks statement splitting;
   comments are stripped non-string-aware (as in markup).
9. Method calls and other Python expression surface leak through
   `eval` (see above) — the sandbox is not structural in v0.

## 11. RFCs / decisions for Erin & Joel

Frozen above on plan-C recommendations; explicit so each choice can
be reversed by RFC before it ships:

- **RFC-F4-1** Integer overflow traps vs Tok-style wrap (§4).
- **RFC-F4-2** Interpreter-first vs native-compile/WASM (§1).
- **RFC-F4-3** `i64` division truncates (§4) — diverges from v0's
  float result; the alternative (always-float `/`) makes `i64`
  state arithmetic surprising in the other direction.
- **RFC-F4-4** Persist/shared syntax `state persist` / `state
  shared` vs manifest-declared scopes (§5.2).
- **RFC-F4-5** Recursion: none (frozen) vs depth-capped (§3.2).
- **RFC-F4-6** Fuel budget/cost table starting values (§7) — tune
  from load tests on Joel's-box-class hardware, measured and dated.
- Storage engine, server language, and version-train questions are
  plan C §12 / other lanes, not frozen here.
