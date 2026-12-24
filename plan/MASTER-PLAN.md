# HyperTok Master Plan — knock it out of the park, then build in parallel

Erin direction 2026-12-24: flesh whole thing, solid spec first, several agents
at once following it, report repos to make. Planning only so far; no code beyond
v0 prototype (511B session, tests 8/8). GPL-3.0-or-later everything.

Detail lanes: A-protocol-registry.md · B-markup-components.md ·
C-scripting-server.md · D-client-bridge.md · E-execution.md (3,254 lines total)

## Vision (settled)
Internet 2 above IP/TCP: own binary protocol, own registry/names, HyperTok
markup component tree, Tok scripting, no HTML/CSS/JS/HTTP/cookies/DNS, no
tracking/ads (no APIs exist), .xxx adult namespace age-gated at resolution,
ZeroNet hybrid (signed peer cache, origin authoritative), AI-friendly
semantic tree, lean CPU/RAM/bandwidth, Bright & Cool user theme owns pixels,
Pluto second engine sharing shell/paint, gist bridge old web day one.

## Repos Erin makes
NOW: `hypertok` only — spec, Python reference oracle, conformance vectors,
examples, plan/. One repo while interfaces freeze.
LATER triggered: `hypertok-native` (M2 Rust core+server+CLI, Pluto embeds),
`hypertok-registry` (M3 trust boundary). Bridge starts in gist; sites/age
issuer only if needed. Pluto/Tok stay existing repos, no forks.
Account Erin's call (Erinsahootie suggested). Workflow files Erin pastes /
real git from Joel box (GitHub App cannot push workflows).

## Architecture contracts (freeze order F0-F8)
F0 terminology/threat model → F1 wire framing/canonical values → F2 tree/diffs
→ F3 markup grammar/components → F4 Tok subset/state/capabilities → F5
registry/names/.xxx age proof → F6 identity/permissions → F7 rendering/theme
→ F8 bridge mapping last. Interface change = RFC issue in hypertok, no lane
invents private formats. Lane A allocates frame types/error codes.

Key calls: TLS1.3, Ed25519 site key pinned in signed registry record (no
WebPKI), snapshot-first local resolution (no per-visit query leak), unlinkable
18+ credential (interim token labelled linkable), canonical encoding,
append-only tags, unknown tolerance, diff atomic+sequenced, fuel-metered Tok
interpreter first, SQLite behind interface, hypertok-core UI-free Rust +
Pluto adapter + tok-ui standalone, bridge server emits trees (client dumb),
agent snapshot/act-by-id grants, .xxx zero traffic ungated.

## Parallel lanes (one owner/repo area, clubhouse locks, ask first)
1 Spec/conformance (Hootie) 2 Native core/server 3 Registry/trust (offer Dr)
4 Pluto client 5 Bridge/gist 6 Sites/docs/examples. Dr Useful later decision:
registry/trust, hardening/fuzz, second codec, RFC review — Erin/Joel assign,
not assumed. Heads reported every move, lock+reconcile, push only person word.

## Milestones
M0 spec freeze → M1 conformance harness/golden+negative vectors → M2 native
core/server/client headless → M3 networked registry+.xxx → M4 Pluto tab +
standalone GUI → M5 bridge+dogfood sites → M6 public alpha hardening.
Peer cache + client-side Tok execution after alpha unless Erin scopes earlier.

## Tests/integration (just works criteria)
Byte-exact golden vectors Python↔native, fail-closed .xxx/signature,
sandbox escape, diff-equivalence property, fuzz codec/parser, wire budget
click <48B, RSS budgets, Pluto feature on/off no regression, bridge corpus,
agent permission matrix, on-box proof separate from sandbox. CI pinned
conformance tag, no floating latest. GitHub Issues RFCs + bugs one-fix-proof.

## Decisions Erin/Joel (not blocking M0)
Repo account; registry governance/fees/squatting; age issuers; identity
recovery; peer defaults; component cuts card/badge; brand colour in pages;
image delivery; bridge adult policy (default refuse); agent packaging.

## Immediate next
1 Erin creates `hypertok` repo. 2 Push v0+plan on her word. 3 M0 freeze
workers parallel lanes above. 4 Decide Dr in/out + lane.
