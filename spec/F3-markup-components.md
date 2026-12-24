# F3 — HyperTok Markup and Components (M0 freeze)

Status: **frozen interface for M0**, 2026-12-24. Lane B. Sources:
`plan/MASTER-PLAN.md`, `plan/B-markup-components.md`, `SPEC.md` §2–§3,
`examples/counter.htok`, and `hypertok.py` v0 as built.
Companion: `spec/F4-scripting-capabilities.md` (expressions, handlers,
capabilities), `conformance/vectors_f3_f4.json` (golden + negative cases).

This document freezes the `.htok` grammar, the component/tag table, prop
names and types, interpolation/`for`/`if`, and event bindings. It does
**not** freeze: wire framing or numeric error codes (lane A allocates;
symbolic codes below are proposals to lane A), registry/name resolution
or `.xxx` age proof (lane 3 / F5 — referenced here only as "a name"),
identity/permissions (F6), pixel rendering/theme token values (F7 —
this document freezes only the intent vocabulary sites may use), or
bridge mapping (F8).

Normative words MUST / MUST NOT / SHOULD / MAY are RFC-2119 style.
Rules are tagged where implementation status matters:

- **[v0]** — implemented in `hypertok.py` and verified by a vector.
- **[roadmap]** — frozen behaviour, not yet implemented; vectors for it
  are marked `status:"roadmap"` and MUST NOT be reported as passing
  against v0. §10 lists every known v0 divergence.

Changing anything frozen here requires an RFC issue in the `hypertok`
repo (master plan). Adding a tag/prop/enum value is append-only (§4.1)
and still requires an RFC; it does not bump the frame version (§8).

## 1. Principles (inherited, not re-decided)

1. A page is a component tree, not a document with a cascade. Layout is
   explicit (`column`/`row` + `gap`); no selectors, inheritance, or
   style sheets exist.
2. Sites name intent; the user's theme decides pixels. A site says
   `tone=primary`, never a raw colour, font, or pixel size (§5.4).
3. Unknown things degrade on the wire, never break (§8); authoring is
   strict (§7). Strict where the author can fix it, forgiving where
   the reader cannot.
4. Small catalog. A component earns its place with a page that cannot
   be built without it, or it is cut (§4.3 lists deliberate non-goals).
5. No ambient authority through markup. Markup cannot load remote
   subresources, run code, or phone home. Anything that fetches is
   same-site, declared, or a user-granted capability (F4 §6).

## 2. Lexical structure

- Source is UTF-8. A leading BOM MUST be rejected **[roadmap]**.
- Whitespace (space, tab, CR, LF) is trivia between tokens and is
  otherwise insignificant. There is no significant indentation.
- Comments: `//` to end of line, trivia between tokens. The lexer MUST
  be string-aware: `//` inside a string literal is data, not a comment
  **[roadmap — v0 strips comments by regex and eats `//` in strings]**.
  No block comments in v1.
- Identifiers: `ident = (letter | "_") { letter | digit | "_" }` for
  prop names, state/handler names, and `for` variables. Tag names are
  `tag = lowercase { lowercase | digit | "-" }` (single word or
  kebab-case). Prop names are **snake_case** (matches Tok and the
  existing `on_click`). This naming split is frozen; renaming later
  would break every page.
- Reserved words, never usable as tag, prop, variable, state, or
  handler names: `for`, `in`, `if`, `else`, `true`, `false`.
- Numbers: `int = ["-"] digit {digit}` (range: signed 64-bit) and
  `float = ["-"] digit {digit} "." digit {digit} [ exponent ]`.
  No units, no hex, no underscores, no leading `+` in v1. `gap=12` is
  a unitless spacing step (§5.3), not 12 site-controlled pixels.
- Strings: double-quoted, JSON-style escapes `\" \\ \/ \b \f \n \r \t
  \uXXXX` (with surrogate pairs), plus `\{` and `\}` for literal
  braces **[roadmap]**. Unescaped control characters (U+0000–U+001F)
  in a string are an authoring error. Any other escape is an error.

## 3. Grammar (EBNF)

```ebnf
file       = trivia , node , trivia , EOF ;
node       = tag , { prop } , [ text ] , [ children ] ;
tag        = lowercase , { lowercase | digit | "-" } ;
prop       = ident , "=" , value ;
value      = string | number | bool | ident | typed-interp ;
typed-interp = "{" , expr , "}" ;            (* §6.3 [roadmap] *)
bool       = "true" | "false" ;
text       = string ;
children   = "{" , { node | for-block | if-block } , "}" ;
for-block  = "for" , ident , "in" , ident , "{" ,
             { node | for-block | if-block } , "}" ;
if-block   = "if" , expr , "{" ,
             { node | for-block | if-block } , "}" ;   (* [roadmap] *)
string     = '"' , { char | escape | interp } , '"' ;
interp     = "{" , expr , "}" ;
expr       = (* F4 §3.3 expression grammar; pure subset only, §6.1 *) ;
```

Rules the EBNF alone does not say:

1. **Exactly one root node.** Trailing tokens are an authoring error
   **[v0]**. A served file's root SHOULD be `page`; a non-`page` root
   is an authoring lint error, and a client renders it inside an
   implicit `page` rather than failing **[roadmap]** (the bridge may
   emit fragments).
2. **Order is props, then optional text, then optional children**
   **[v0]**. A node has at most one text string. Props after text, and
   bare props with no `=value` (`disabled` alone), are authoring
   errors **[roadmap — v0 silently misparses both as sibling nodes]**;
   write `disabled=true`. Mixed inline content ("click **here** now")
   is composed from `row` + `text` + `link`; there is no inline
   markup and none may grow by accident.
3. A bare `ident` prop value is a string naming an enum value, a
   handler, or an id (`on_click=inc`, `id=count`, `tone=primary`)
   **[v0]**. It is never a state reference; state reaches props only
   through interpolation (§6).
4. `id=<ident>` is lifted out of props into the node's `id` field
   **[v0]**; on the wire and in trees it is not a prop. `id` values
   MUST match `ident` (v0 also accepts numbers, stringified —
   **[roadmap]** to reject).
5. Duplicate props on one node, and duplicate `id`s in one rendered
   tree, are authoring errors **[roadmap — v0 silently overwrites /
   never checks]**. Diffs are keyed by `id`; ambiguity there is
   corruption, not a style issue.
6. Structure is static. Interpolation is allowed only inside string
   text, string prop values, and typed-interp prop values — never in
   tag names, prop names, or block structure. That is what keeps the
   tree diffable and the parser tiny.

## 4. Component catalog and tag table

### 4.1 Tag ids are append-only, forever

Tag ids are wire-stable integers assigned by position in this table.
Ids 0–11 are v0 as built **[v0]**. Lane A is the tag allocator
(F2 §3); ids 12–22 below are this lane's **frozen allocation request**
for catalog v1, in this order **[roadmap]** — until Lane A confirms,
they travel as unknown tags (255 + string), which is exactly the
tolerance path of §8, and v0 parses them that way today. Id 255 is
the unknown-tag escape (SPEC §2, F2 §3). Ids 23–254 are reserved for
future allocation by RFC, in order, never reused — including for
components that are later deprecated (deprecation is a checker
warning, never an id recycle). Reordering this table breaks every
old client.

| Id | Tag | Since | Role |
|---:|---|---|---|
| 0 | `page` | v0 | root; one per site view |
| 1 | `column` | v0 | vertical layout |
| 2 | `row` | v0 | horizontal layout |
| 3 | `heading` | v0 | section heading |
| 4 | `text` | v0 | paragraph / static text |
| 5 | `button` | v0 | action |
| 6 | `input` | v0 | single-line text entry |
| 7 | `list` | v0 | list container |
| 8 | `item` | v0 | list entry |
| 9 | `image` | v0 | picture |
| 10 | `link` | v0 | navigation |
| 11 | `spacer` | v0 | flexible empty space |
| 12 | `section` | v1 | labelled region / landmark |
| 13 | `card` | v1 | grouped, surfaced container |
| 14 | `divider` | v1 | horizontal rule |
| 15 | `code` | v1 | monospace block/inline text |
| 16 | `quote` | v1 | blockquote |
| 17 | `checkbox` | v1 | boolean entry |
| 18 | `textarea` | v1 | multi-line text entry |
| 19 | `select` | v1 | choice from a list |
| 20 | `option` | v1 | one choice in a `select` |
| 21 | `progress` | v1 | determinate/indeterminate progress |
| 22 | `badge` | v1 | small status label |
| 255 | *(escape)* | v0 | unknown tag: id 255 + tag string |

Reserved names with **no id allocated** (checker MUST reject them as
unknown-for-version, authors MUST NOT squat them): `toggle`, `form`,
`video`, `audio`, `table`, `tabs`, `menu`, `dialog`, `canvas`,
`iframe`, `embed`. Each needs its own RFC and justification (§4.3).

### 4.2 Per-component contract

"Text" = may carry a text string; "Kids" = may carry children.
Anything not listed for a tag (plus universal props, §5.1) is an
authoring error and a wire-time no-op. Required props are enforced by
the authoring checker **[roadmap]**; v0 enforces none of them.

| Tag | Text | Kids | Props (type, default) |
|---|---|---|---|
| `page` | no | yes | `title` (string, **required**), `max_width` (step) |
| `column` | no | yes | `gap` (step, 0), `align`, `justify`, `padding` (step, 0), `max_width` (step) |
| `row` | no | yes | `gap` (step, 0), `align`, `justify`, `wrap` (bool, false), `stack` (bool, true), `padding` (step, 0) |
| `heading` | yes | no | `level` (int 1–6; default: depth-derived, F7), `size`, `tone` |
| `text` | yes | no | `tone`, `size`, `error_for` (id) |
| `button` | yes (label) | no | `on_click` (handler), `on_submit` (handler), `tone`, `disabled` |
| `input` | no | no | `label` (string, **required**), `type` (enum, `text`), `placeholder` (string), `value` (string), `on_input`, `on_submit` (handlers), `autocomplete` (enum), `readonly` (bool, false), `disabled` |
| `list` | no | `item`s | `scroll` (bool, false) |
| `item` | yes | yes | `key` (string; §6.4) |
| `image` | no | fallback | `src` (string, **required**), `alt` (string, **required**, may be `""` = decorative), `width`, `height` (int aspect hints) |
| `link` | yes (label) | no | `href` (string, **required**), `tone` |
| `spacer` | no | no | — (equivalent to `grow=1`, §5.2) |
| `section` | no | yes | `label` (string; required if more than one `section`), `gap`, `padding`, `max_width` |
| `card` | no | yes | `tone`, `gap`, `padding` |
| `divider` | no | no | — |
| `code` | yes | no | — |
| `quote` | yes | yes | `cite` (string) |
| `checkbox` | no | no | `label` (string, **required**), `checked` (bool, false), `on_change` (handler), `disabled` |
| `textarea` | no | no | `label` (string, **required**), `placeholder`, `value`, `rows` (int hint), `on_input`, `on_submit`, `readonly`, `disabled` |
| `select` | no | `option`s | `label` (string, **required**), `value` (string), `on_change` (handler), `disabled` |
| `option` | yes (label) | no | `value` (string, **required**) |
| `progress` | no | no | `label` (string, **required**), `value` (int; absent = indeterminate), `max` (int, 100), `tone` |
| `badge` | yes | no | `tone` |

Notes:

- `image`/`link` props were unspecified in v0; the rows above freeze
  them. `image` MUST accept fallback children (poster/caption/link)
  so unknown-media tolerance (§8) has something to show.
- `input label` migration: `counter.htok`'s input gains
  `label="New item"` and keeps its placeholder when the checker lands.
  `placeholder` is a hint, never the label.
- `card` and `badge` are included (plan B cut candidates) because
  every real page wants a surfaced group / status label and
  hand-rolling them invites inconsistency; Erin/Joel may still cut
  them by RFC before any client ships them — cutting after shipment
  is not possible, only deprecation. Flagged in §11.

### 4.3 Deliberate non-goals for v1

No `table` (compose `column`/`row` until a data page hurts; header
association needs design), no `tabs`/`menu`/`dialog` (client chrome /
app patterns; revisit with rustos shell), no `canvas` (ambient
authority and accessibility hole; tok-ui is the canvas), no
`iframe`/`embed` (third-party requests by design), no rich-text
editor, no date/time pickers (locale swamp; `input type` hints
first), no `video`/`audio` (codecs/streaming/captions/autoplay;
`link` or `image` poster covers early pages), no `toggle` (checkbox
covers v1), no `form` container (`on_submit` + handler grouping
covers counter-class pages; revisit when a page has two independent
submit groups). No site-authored animation in v1; motion is
theme/client behaviour.

## 5. Props and types

### 5.1 Universal props (every node)

| Prop | Type | Meaning |
|---|---|---|
| `id` | ident | stable identity for diffs/events; unique per rendered tree |
| `label` | string | accessible name when visible text is not enough |
| `tone` | enum §5.4 | intent colour role; default `default` |
| `disabled` | bool | interactive nodes only; inert, skipped by focus, announced disabled |
| `key` | string | list-item identity for keyed diffs (§6.4); not rendered |
| `live` | `true`/`false`/`assertive` | diff changes announced politely / not / assertively (errors only); default `false` |
| `grow` | int ≥ 0 | share of leftover main-axis space; default 0 |

`id` is required by the checker (warning, then error for interactive
nodes) on: anything interactive, anything a diff should update in
place, any `list` whose children change **[roadmap]**.

### 5.2 Layout props (intent only; F7 owns pixels)

`align=start|center|end|stretch` (default `stretch` on `column`,
`center` on `row`), `justify=start|center|end|between` (default
`start`), `wrap` (row only), `stack` (row: may stack to a column on
narrow clients; default true), `padding` (uniform step; per-side
padding is refused — it is how cascades start), `max_width` (reading
measure cap; client may cap narrower, never wider than the user
allows), `scroll` (list becomes its own scroll region; one nested
scroller level maximum). No floats, absolute positioning, grid, or
z-index in v1; paint order is tree order.

### 5.3 Spacing steps

`gap`/`padding`/`max_width` values MUST be on the step scale
`0, 2, 4, 8, 12, 16, 24, 32`. Any other value (`gap=13`) is an
authoring error **[roadmap]** — a scale only works if it is a scale.
Steps resolve through the user's theme/text size (F7); they are not
pixels the site controls.

### 5.4 Intent enums (closed sets; unknown value = default, §8)

- `tone = default | primary | danger | success | warning | muted`
- `size = small | body | large | title` (step on the *user's* scale;
  a site cannot set points)
- `input type = text | password | email | number | search | url | tel`
  (drives keyboard/masking/hints; not a security boundary — handlers
  re-validate. `password` values MUST never appear in diffs, logs, or
  the accessibility tree.)
- `autocomplete = name | email | username | current-password |
  new-password | one-time-code | off` (hint only; client decides
  whether to offer saved values; no silent autofill)

Sites MUST NOT express: hex colours, font names, pixel sizes,
shadows, border widths, opacity, z-index. There is no `brand` colour
prop in v1 (plan B recommendation; §11). A site that needs its brand
shown uses an `image` logo; the accent stays the reader's.

### 5.5 Prop value typing

Each prop has one declared type: `string`, `ident` (enum/handler/id,
written bare), `bool`, `int`, `step` (int on the §5.3 scale), or
`handler` (bare ident naming a script `fn`). The checker enforces
types at authoring time **[roadmap — v0 accepts `gap="wide"`]**; on
the wire a wrong-typed value is treated as absent (§8), never
coerced. String props may contain interpolation (§6); the result is
always a string. Non-string props take dynamic values only via
typed-interp (§6.3).

## 6. Interpolation, `for`, `if`, keys

### 6.1 Interpolation

`{expr}` in text and string prop values **[v0]**. `expr` is the F4
expression grammar restricted to **pure** forms: state names, `for`
variables, literals, arithmetic/comparison/logic, `len()`, indexing.
No assignment, no handler calls, no capability calls. Structure never
interpolates (§3 rule 6).

- Every name in an interpolation MUST resolve to declared state or an
  enclosing `for` variable; otherwise it is an authoring error at
  load **[roadmap — v0 raises `NameError` at render]**. At runtime,
  should a missing name somehow occur (schema skew), it renders as
  empty text plus a server-side warning, never a client crash.
- Rendering is total and deterministic: same state ⇒ same string, in
  every implementation, via the one to-string rule:

  | Value | Renders as |
  |---|---|
  | `str` | itself |
  | `i64` | decimal, `-` if negative, no separators/locale |
  | `f64` | shortest round-trip decimal (Python `repr` / Rust `{}` class); integral floats keep `.0` (`3.0`); no locale |
  | `bool` | `true` / `false` **[roadmap — v0 renders Python `True`/`False`]** |
  | list | authoring error **[roadmap — v0 renders a Python repr]** |

  No format specifiers in v1; a page needing `1,234` holds the
  formatted string in state (plan B recommendation; §11).
- Empty text `""` renders as empty text, distinct from absent text
  **[roadmap — v0 collapses `""` to null on render]**.

### 6.2 `for`

`for x in xs { ... }` repeats its body once per item of state list
`xs` **[v0]**, in order. Rules:

- `xs` MUST be a declared state field of list type **[roadmap — v0
  silently renders zero items for a missing name and iterates
  strings character-wise; both become load errors]**. An empty list
  renders zero children **[v0]**.
- The loop variable shadows state of the same name inside the body
  **[v0]**; nested `for`/`if` blocks are legal and inner variables
  shadow outer ones **[roadmap — v0 misparses nested `for`]**.
- No index variable in v1 (`for i, x in xs` is not grammar); identity
  for diffs is `key` (§6.4). No iteration over strings, ranges, or
  expressions in markup — computed lists live in state (F4).
- Expansion happens wherever state lives (server in v0/S1); the
  rendered tree contains no `for`/`if` nodes and clients never
  evaluate markup logic **[v0]**.

### 6.3 `if` and typed-interp prop values **[roadmap]**

- `if expr { ... }` mirrors `for`: children exist iff `expr` (pure,
  `bool`-typed) is true. This is the conditional-rendering mechanism;
  there is no `visible` prop in v1 (hidden nodes would still ship and
  screen readers would have to skip them). Child-count changes diff
  via `replace_children` (F2 owns diff ops).
- A prop value written as bare `{expr}` (typed-interp, §3) carries
  the expression's typed value, checked against the prop's declared
  type: `progress value={done}`, `checkbox checked={agreed}`,
  `button disabled={busy}`. A string prop written `"...{expr}..."`
  is always a string (§5.5). Without this, dynamic non-string props
  would need stringly-typed coercion, which §8 forbids.

### 6.4 Keys

`key="{item}"`-style identity on `for`-generated children lets the
differ emit targeted insert/remove/move ops when F2 defines them.
Until then keys are recorded and ignored; writing them now costs
nothing and saves a migration. Duplicate keys among siblings are an
authoring error; on the wire, first key wins (§8.6).

## 7. Events (markup side)

Event props, all `handler`-typed (bare ident naming a script `fn`):

| Prop | On | Fires when | Input-map entry |
|---|---|---|---|
| `on_click` | `button` (v0); any node MAY carry it, checker warns off `button`/`link` | activation (click/tap/Enter/Space) | — |
| `on_input` | `input`, `textarea` | value changes (client-debounced) | `input.<id>` = current string |
| `on_change` | `checkbox`, `select` | committed change | `input.<id>` = bool / selected `option value` string |
| `on_submit` | `input`, `textarea`, `button` | Enter in field / submit activation | all current field values |

- `on_click` is **[v0]**; the other three are **[roadmap]** with the
  same shape (SPEC §3 already anticipates them).
- Every handler name MUST resolve to a declared handler at load; an
  unbound name is an authoring error and the site does not serve
  **[roadmap]**. On the wire, an unknown handler is a no-op plus
  client log, never a crash, and the node SHOULD NOT present as
  focusable.
- A `disabled` node MUST NOT emit events. Focus order is tree order
  of interactive nodes; there is no `tabindex`.
- Markup's contract is which ids exist and their value types; EVENT
  payload framing is lane A's. Value ownership: the client owns the
  in-progress field value, the server owns committed state; a diff
  MUST NOT stomp text being actively edited (ephemeral-state rules
  are F2/F7, stated here because markup authors depend on them).
- Validation errors render in-tree: `text tone=danger
  error_for=<input-id>`, announced, focus to first error on submit.
  No modal alert component.

## 8. Unknown tolerance (wire time) and limits

A conforming client, receiving a tree it only partly understands:

1. **Unknown tag** (allocated id 12–254 the receiver predates, or
   255 + string): decode structurally, preserve id/name, props, and
   children exactly for re-encoding (F2 §3); render as a transparent
   container so children and text still show (F7), and execute no
   behaviour (handlers, links, loads) from it. A future `card` on an
   old client still shows its contents.
2. **Unknown prop** on a known tag: ignore the prop, render the node.
3. **Unknown enum value**: fall back to the prop's default. Never
   guess a near match.
4. **Unknown event prop/handler**: node renders; activation is a
   no-op (§7).
5. **Wrong-typed prop value**: treat as absent, use default. No
   coercion surprises.
6. **Duplicate node ids on the wire**: `malformed` (F1 code 3), whole
   TREE/DIFF rejected (F2 §4) — ambiguous diff addressing is not
   tolerable. Duplicate `key`s among siblings: first wins, rest
   unkeyed.
7. **Malformed/oversized tree**: fail that page with a plain error,
   keep the client alive. Caps (starting values, tuned by
   measurement): depth ≤ 64, nodes ≤ 100,000, text ≤ 1 MiB per node,
   props ≤ 64 per node, id ≤ 128 chars, source ≤ 4 MiB. The same caps
   bound authoring (a page needing more is a denial-of-service shape,
   not a page) and `for`/`if` expansion at render (F4 fuel).
8. Catalog additions do **not** bump the frame version; only breaking
   changes to existing tags/props/diff ops do. Servers SHOULD still
   avoid sending far-newer components when a fallback exists —
   tolerance is a safety net, not a licence to be sloppy.

## 9. Authoring errors (symbolic codes)

Authoring/check failures report file, line, column, and a one-line
plain message **[roadmap — v0 has no positions]**; a page that fails
check does not serve. These are local authoring codes, never sent on
the wire; where a wire error is also needed it maps to the F1 §5.1
registry (e.g. duplicate id on the wire is `malformed`, code 3).
Symbolic codes:
`E_MARKUP_SYNTAX`, `E_MARKUP_DUP_ID`, `E_MARKUP_DUP_PROP`,
`E_MARKUP_UNKNOWN_TAG`, `E_MARKUP_UNKNOWN_PROP`, `E_MARKUP_PROP_TYPE`,
`E_MARKUP_REQUIRED_PROP`, `E_MARKUP_UNBOUND_HANDLER`,
`E_MARKUP_UNDECLARED_STATE`, `E_MARKUP_LIMIT`. Wire-time tolerance
(§8) never surfaces these to readers.

Media/link specifics: `image src` is same-site by default (a name/
path the site itself serves); cross-site images are a declared
capability (F4 §6) and show placeholder + `alt` until granted, so a
page can never silently phone a tracker. `link href` is a `.tok`/
`.xxx` name with optional path (name/path syntax: F5/lane A);
linking to `.xxx` from `.tok` is legal markup — resolution enforces
the age gate and the client says so plainly. Links out to the old web
are marked external by the client, visually and in the accessible
name. Image formats and aspect-hint rendering are F7.

## 10. Known v0 divergences (nonconformances, not spec)

Verified against `hypertok.py` 2026-12-24; each has a `roadmap`
vector. Fixing these is implementation work, not an RFC:

1. `//` inside a string is eaten as a comment (silent truncation).
2. Duplicate props overwrite; duplicate ids unchecked.
3. Bare props and props-after-text misparse as sibling nodes instead
   of erroring.
4. Nested `for` misparses into bogus sibling tags.
5. Missing interpolation name crashes render (`NameError`); missing
   `for` collection silently renders empty; `for` iterates strings.
6. `bool` interpolates as `True`/`False`; lists interpolate as a
   Python repr; empty text collapses to null.
7. No checker at all: unknown tags/props, wrong prop types, missing
   `label`/`alt`/`title`, unbound handlers, off-scale spacing, and
   out-of-range `level` all parse and render.
8. No `if` blocks, no typed-interp props, no `on_input`/`on_change`/
   `on_submit`, catalog ids 12–22 unknown to the codec, no error
   positions, no size/depth caps.

## 11. RFCs / decisions for Erin & Joel

Frozen above on plan-B recommendations; each is reversible by RFC
*before* clients ship, and listed so the choice is explicit:

- **RFC-F3-1** `if` blocks included; no `visible` prop (§6.3).
- **RFC-F3-2** `card` (13) and `badge` (22) included vs
  composition-only (§4.2). Ids are allocated either way; cutting
  leaves them reserved, never reused.
- **RFC-F3-3** No brand colour prop in v1 (§5.4).
- **RFC-F3-4** No number/date format specifiers; state holds
  formatted strings (§6.1).
- **RFC-F3-5** Typed-interp prop values `value={expr}` (§6.3) — new
  surface beyond plan B, needed for dynamic non-string props.
- **RFC-F3-6** snake_case props / kebab-case tags (§2).
- Deferred with reserved names: `toggle`, `form`, `video`, `audio`,
  `table` (§4.3) — confirm deferral is acceptable.
- Warning/success primitive colours and radius/target sizes are F7
  (theme), not frozen here.
