# HyperTok Plan B — Markup, Components, Layout, and Theme

Status: planning only, 2026-12-24. Nothing here is implemented by this
document, and nothing here overrides `SPEC.md` until Erin/Joel accept it and
the spec is revised.

Sources checked: `SPEC.md`, `README.md`, `examples/counter.htok`, and the
markup/tree/diff code in `hypertok.py` (v0 as built). Bright & Cool values
below are Erin's settled identity colours; the token assignments around them
are proposals to verify by eye and by contrast measurement.

Lane boundary: this plan covers `.htok`, the component catalog, layout,
theme tokens, accessibility, forms/media, unknown-tag/prop tolerance, and
the tree/diff contract as seen by markup and renderers. Registry, wire
framing, transport security, and the Tok scripting subset belong to the
other lanes; where this plan needs something from them it says so instead of
deciding it.

## 0. Principles (inherited, not re-decided)

From `SPEC.md`, in order: cheap, safe by structure, simple, bridgeable.
For this lane that cashes out as:

1. **A page is a component tree, not a document with a cascade.** Layout is
   explicit (`column`/`row` + `gap`); there are no selectors, specificity,
   inheritance, or style sheets. If a styling idea needs a cascade to work,
   it is the wrong idea here.
2. **Sites name intent; the user's theme decides pixels.** A site says
   `tone=primary`, never a raw colour, font, or pixel-perfect size. This is
   the accessibility win the spec already claims: contrast, text size, and
   motion are the reader's.
3. **Unknown things degrade, never break.** Unknown tags/props are ignored
   gracefully (spec §3); §8 below turns that sentence into testable rules.
4. **Small catalog, honestly.** The tok-ui lesson applies: completeness is
   not a reason to add components nobody asked for. Every proposed component
   below must earn its place with a page that cannot be built without it,
   or be cut. When in doubt, compose from `column`/`row`/`text`.
5. **No ambient authority through markup.** Markup cannot load remote
   subresources, run code, or phone home. Anything that fetches (image,
   link target, media) is either same-site, declared, or a user-granted
   capability (spec §7). Markup must not become a back door around that.

## 1. `.htok` grammar

### 1.1 v0 as built

From `hypertok.py` (`TOKEN_RE`, `parse_markup`, `_literal`, `render_tree`):

- A node is `tag prop=value ... "text" { children }`; props and text are
  optional; braces nest; `//` comments run to end of line.
- Prop values: double-quoted strings (JSON escapes), `true`/`false`,
  integers, floats, or a bare word (kept as a string — this is how
  `on_click=inc` and `id=count` work).
- `id=x` is lifted out of props into the node's `id` field.
- A quoted text ends prop parsing: props after the text are not accepted
  (the next token starts a sibling). Text is a single string per node.
- `for x in xs { ... }` inside a children block repeats its body per item
  of state list `xs`; `{expr}` in text and in string prop values
  interpolates state or the loop variable.
- Exactly one root node; trailing tokens are an error.

Known v0 parser limits to fix in the real grammar, not enshrine:

- Comments are stripped by regex before tokenising, so `//` inside a quoted
  string (a URL, say) is eaten. The real lexer must be string-aware.
- No error positions: failures are bare asserts/exceptions. Authors need
  line/column and a plain message (see §1.4).
- Duplicate props silently overwrite; duplicate `id`s are never checked,
  yet diffs are keyed by id (§9). Both must be authoring errors.
- `{expr}` interpolation evaluates a general expression; the allowed
  expression grammar inside markup should be stated, not inherited by
  accident from the interpreter.
- `for` only iterates a named state list; no index, no key (see §9.3).

### 1.2 Proposed grammar (EBNF)

```ebnf
file        = trivia , node , trivia , EOF ;
node        = tag , { prop } , [ text ] , [ children ] ;
tag         = ident ;                       (* [a-z][a-z0-9-]* *)
prop        = ident , "=" , value ;
value       = string | number | bool | ident ;   (* ident = enum/handler/id *)
text        = string ;
children    = "{" , { node | for-block } , "}" ;
for-block   = "for" , ident , "in" , ident , "{" , { node } , "}" ;
string      = '"' , { char | escape | interp } , '"' ;
interp      = "{" , expr , "}" ;
ident       = ( letter | "_" ) , { letter | digit | "_" | "-" } ;
```

Rules that the EBNF alone does not say:

- **Whitespace and comments** are trivia between tokens; `//` to end of
  line, never inside a string. No block comments in v1 — one comment form
  is enough until someone shows a page that needs the other.
- **Text position:** keep v0's rule (props, then optional text, then
  optional children). It reads well and diffs well. A node has at most one
  text string; mixed content ("click **here** now") is composed from
  `row` + `text` + `link`, or waits for a deliberate rich-text design —
  do not grow inline markup by accident.
- **Escapes in strings:** JSON-style (`\"`, `\\`, `\n`, `\uXXXX`) so the
  Python reference and a future Tok/Rust parser agree byte-for-byte.
  A literal brace in text is `\{` / `\}`; unescaped `{` always starts
  interpolation.
- **Numbers:** integers and decimals only, no units in the grammar.
  `gap=12` is a unitless spacing step interpreted by the theme (§4.3),
  not 12 CSS pixels the site controls.
- **Booleans** are `true`/`false`. A bare prop with no `=value` is *not*
  allowed in v1 (v0 cannot parse it either); `disabled=true` is explicit
  and greps well.
- **Identifiers:** tags and prop names are lowercase `kebab-case` or
  `snake_case` — pick one. v0 mixes (`on_click`, `placeholder`, tag names
  single words). Recommendation: **snake_case props** (matches Tok and the
  existing `on_click`), **single-word or kebab-case tags**. Decide before
  the catalog grows; renaming later breaks every page.
- **Reserved words:** `for`, `in`, `true`, `false`. A component named
  `for` is forever impossible; that is fine.
- **One root, and it should be `page`.** The parser accepts any root (the
  bridge converter may emit fragments), but a served `.htok` file whose
  root is not `page` is a lint error, and clients render a non-`page`
  root inside an implicit page rather than failing.

### 1.3 Interpolation and expressions

- `{expr}` is allowed in text and in string prop values, nowhere else
  (not in tag names, prop names, or structure). Structure is static;
  only values change. That is what keeps the tree diffable and the
  parser tiny.
- The expression language inside `{ }` is the scripting lane's subset
  (state names, loop variables, arithmetic, comparison, `len()`), but
  markup adds two rules: expressions are **pure** (no assignment, no
  handler calls) and **total** (a missing name renders as empty text
  plus a server-side authoring warning, never a client crash).
- Formatting: numbers and bools render via one specified `to-string`
  rule shared by all implementations, so `Count: {count}` looks the same
  in Python, Tok, and Rust. No locale formatting in v1; if a page needs
  `1,234`, state holds the formatted string. (Open question, §12.)
- Conditional rendering: v0 has none. Pages currently must always render
  a node and hide it somehow — there is no somehow. Proposal, smallest
  first: an `if` block mirroring `for`:

  ```
  if count > 0 { text "Positive" }
  ```

  This is structure-level, so it changes child counts and leans on
  `replace_children` diffs (§9). Alternative: a `visible` prop on every
  node (cheap diff, but hidden nodes still ship and screen readers must
  skip them). Recommendation: `if` blocks for real absence, no `visible`
  prop in v1. Needs Erin/Joel's call before implementation.

### 1.4 Errors are for authors, tolerance is for clients

Two different audiences, two different strictness levels:

- **Authoring time** (server load, `hypertok check`, editor): strict.
  Unknown tag/prop *for the declared spec version*, duplicate id,
  duplicate prop, wrong prop type, missing required prop, unbound
  handler name, interpolation of undeclared state — all reported with
  file, line, column, and a one-line plain message. A page that fails
  check does not serve.
- **Wire time** (client receiving a tree): tolerant (§8). A newer server
  must never break an older client. The client never shows a parse error
  for a tree it can partially render.

This split is the whole trick: strict where the author can fix it,
forgiving where the reader cannot.

## 2. Component catalog

### 2.1 v0 catalog (tag table, as built)

Tag ids are wire-stable: `page column row heading text button input list
item image link spacer`. Ids are assigned by position in this table, so
**the table is append-only forever**; reordering it breaks every old
client. New components get new ids at the end; unknown tags travel as
`255 + string` (spec §2).

| Tag | Role | Text | Children | Key props (v0 usage) |
|---|---|---|---|---|
| `page` | root; one per site view | no | yes | `title` |
| `column` | vertical layout | no | yes | `gap` |
| `row` | horizontal layout | no | yes | `gap` |
| `heading` | section heading | yes | no | — |
| `text` | paragraph / label-ish text | yes | no | `id` for diffs |
| `button` | action | yes (label) | no | `on_click`, `id` |
| `input` | single-line text entry | no | no | `id`, `placeholder` |
| `list` | list container | no | `item`s | `id` |
| `item` | list entry | yes | maybe | — |
| `image` | picture | no | no | (unspecified in v0) |
| `link` | navigation | yes (label) | no | (unspecified in v0) |
| `spacer` | flexible empty space | no | no | — |

Gaps in v0 that the catalog must close before anyone builds real pages:
`image` and `link` have no specified props; `heading` has no level;
`input` has no type, label, or value; nothing can be disabled; nothing
carries an accessible name except its visible text.

### 2.2 Proposed v1 catalog

Keep the 12. Add only what a form, an article, and a small app cannot
live without. Each addition lists its justification; anything without
one is cut.

**Structure/layout**

- `section` — labelled region (article section, settings group). Justified
  by accessibility landmarks (§6) and the bridge converter, which needs
  somewhere to put article structure. Props: `label` (accessible name).
- `card` — grouped, surfaced container (one item in a feed, one settings
  panel). Composable from `column` + theme surface, but every real page
  wants it and hand-rolling it per page invites inconsistency. Props:
  `tone` (§5.3). *Cut candidate if Erin prefers pure composition.*
- `divider` — horizontal rule. One line, obvious, bridge needs it for
  `<hr>`. No props.

**Text**

- `heading` gains `level=1..6` (default: depth-derived, §6.2).
- `text` gains `tone` and `size` intent props (§5.3), never raw values.
- `code` — monospace block/inline. Tok pages, docs, and the bridge all
  need it; Tok Mono is already the house font. Text only, no children.
- `quote` — blockquote with optional `cite` text prop. Bridge/article
  need; cheap.

**Interactive / forms** (detail in §7)

- `checkbox` — bool state, `label`, `checked`, `on_change`.
- `textarea` — multi-line text, `id`, `label`, `placeholder`, `rows` hint.
- `select` + `option` — choice from a list; `option` carries `value` and
  text label. (Native picker UI is the client's; that is an a11y win.)
- `toggle` — switch semantics distinct from checkbox. *Defer*: checkbox
  covers v1; add only if a settings page proves the distinction matters.
- `button` gains `tone` (`primary`/`default`/`danger`), `disabled`.
- `link` gains `href` (a `.tok`/`.xxx` name, optionally with a path —
  path syntax is the protocol lane's call) and keeps text as its label.

**Media** (detail in §7.3)

- `image` gains `src`, `alt` (required, may be empty for decorative),
  `width`/`height` aspect hints.
- `video` / `audio` — *defer past v1*. They drag in codecs, streaming,
  captions, and autoplay policy. A `link` to media, or an `image`
  poster, covers early pages. Revisit when a real page needs inline
  playback; do not speculatively design a media stack.

**Feedback**

- `progress` — determinate (`value`, `max`) or indeterminate. Downloads,
  uploads, training runs: the house projects alone justify it.
- `badge` — small status label (`tone`). Counts, states. Composable from
  `text` + tone, but semantically distinct for screen readers.
  *Cut candidate, same test as `card`.*

Explicitly **not** in v1: table (compose `column`/`row` until a real
data page hurts; tables need header association design), tabs/menu/dialog
(client chrome and app patterns, not page components — revisit with
rustos shell work), canvas (ambient authority and a11y hole; tok-ui is
the canvas), iframe/embed (third-party requests by design; contradicts
spec §7), rich-text editor, date/time pickers (locale swamp; `input`
with `type` hints first).

### 2.3 Universal props

Every node accepts, and every renderer must honour or safely ignore:

| Prop | Meaning |
|---|---|
| `id` | stable identity for diffs/events; unique per tree (§9.3) |
| `label` | accessible name when visible text is not enough (§6) |
| `tone` | intent colour role (§5.3); default `default` |
| `disabled` | interactive nodes only; inert + announced as disabled |
| `key` | list-item identity for keyed diffs (§9.3); not rendered |

Anything not in a component's prop list is an authoring error (§1.4) and
a wire-time no-op (§8).

## 3. Layout

### 3.1 Model

One-dimensional flex-like layout only: `column` stacks vertically, `row`
horizontally, `gap` separates children, `spacer` absorbs leftover space.
No floats, no absolute positioning, no grid in v1. This is deliberately
the subset that (a) covers articles, forms, feeds, and settings, (b) is
trivial to lay out retained/incrementally, and (c) cannot overlap text
into unreadability at large user text sizes.

Proposed additions, each a single prop with an enum, no new machinery:

- `align=start|center|end|stretch` on `column`/`row` — cross-axis
  alignment of children. Default `stretch` for column, `center` for row
  (buttons in a row look right centred; text in a column wants full width).
- `justify=start|center|end|between` — main-axis distribution when the
  container is larger than its children. Default `start`.
- `wrap=true` on `row` — children flow to the next line (tag clouds,
  button bars, image rows). Default `false`; a non-wrapping row that
  overflows clips with the client's overflow affordance, never overlaps.
- `grow=<int>` on a child — share of leftover main-axis space, relative
  weights. `spacer` is `grow=1` with no content. Default `0`.
- `padding=<step>` on containers/`card`/`section` — theme spacing steps
  (§4.3), uniform on all sides in v1. Per-side padding is how cascades
  start; refuse it until a page proves the need.
- `max_width=<step>` on `column`/`section`/`page` content — reading
  measure cap so articles do not stretch across a wide monitor. The
  client may cap narrower (user preference wins); it may not stretch
  wider than the user allows.

### 3.2 Sizing and text

- Intrinsic sizing: a node is as big as its content plus padding, bounded
  by its parent. Text wraps at word boundaries; a single unbreakable word
  longer than the line overflows visibly (client may hyphenate/ellipsize
  per user setting) but never silently truncates meaning — the full text
  remains available to assistive tech and selection.
- Text size is the user's. `size=small|body|large|title` on `text`/
  `heading` selects a step on the *user's* scale (§5.2); a site cannot
  set points. Layout must survive 200% text: rows wrap or stack, nothing
  is fixed-height except media with aspect hints.
- Scrolling: the page scrolls vertically. A `list` may declare
  `scroll=true` to become its own scroll region (chat, logs) — one
  nested scroller level maximum in v1, and keyboard focus must be able
  to enter and leave it. Horizontal page scroll never happens.

### 3.3 Responsive behaviour without media queries

No breakpoints authored by sites. Instead the client knows its width
class (narrow / regular / wide — thresholds are the client's, tuned per
device) and layout adapts by rule:

- `row` with `wrap=true` wraps earlier on narrow.
- A `row` whose children cannot fit at minimum readable width stacks
  into a column on narrow (client rule, site can opt out with
  `stack=false` for genuinely tabular rows like button pairs).
- `max_width` and padding steps resolve against the width class.

Sites design one tree; readers on a phone and a monitor both get a sane
page. This is the theme-token philosophy applied to layout: intent from
the site, pixels from the client.

### 3.4 Retained layout

The client keeps the laid-out tree; a diff re-lays-out only the affected
subtree and its ancestors' sizes (spec §2 already promises unchanged
subtrees are never re-laid-out or repainted). Layout must therefore be a
pure function of (subtree, available width, theme): no global state, no
sibling-dependent sizing beyond `grow` distribution within one container.

## 4. Theme tokens — Bright & Cool

### 4.1 Identity (settled) vs assignment (proposed)

Settled by Erin (2026-12-18): Vibrant Blue `#0339F8`, Vibrant Indigo
`#3C40C6`, Violet `#8F00FF`, Turquoise `#40E0D0`, over cool greys;
primitive → semantic → component token structure; dark and light modes;
state rule — non-active items greyed outline, active/selected softer
blue/purple, hover vibrant blue/purple; dark mode greys to black, light
mode whites to dark greys. Tok Mono for text. 12px window corners in
tok-ui chrome (page components propose a smaller radius scale below —
Erin's eye decides).

Everything in §4.2–§5 is a *proposed assignment* of those primitives to
HyperTok roles. Contrast ratios must be measured, not assumed: Vibrant
Blue is a saturated mid-dark blue and will not pass as body text on black;
the token table must say where each primitive may and may not be used.

### 4.2 Primitive tokens

```
--bc-blue:      #0339F8   Vibrant Blue
--bc-indigo:    #3C40C6   Vibrant Indigo
--bc-violet:    #8F00FF   Violet
--bc-turquoise: #40E0D0   Turquoise
--bc-grey-*:    cool grey ramp, near-black → near-white (exact stops TBD
                from the bright-cool-theme pack, not invented here)
--bc-danger:    red family (close/pixel-delete red is the house red;
                exact stop TBD from theme pack)
--bc-success:   turquoise-adjacent green (TBD; must not collide with
                link turquoise — measure, don't guess)
--bc-warning:   amber (TBD; no house precedent yet — Erin's call)
```

Gradient identity: Blue → Indigo → Violet is the house gradient (icon
pack line-work, Pluto tabs/new-tab). In HyperTok it belongs to *chrome
and accents* — page header band, primary button hover, progress fill,
focus ring maybe — not body surfaces. Turquoise is the orbit-dot accent:
sparingly, for the one thing that should catch the eye (unread dot,
active indicator, link hover underline). A page where everything is
gradient is a page where nothing is.

### 4.3 Semantic tokens (what components actually consume)

Sites never name these either; components map `tone` + state to semantic
tokens, and the user's theme (Bright & Cool by default, replaceable)
supplies values. Dark/light pairs for every token.

| Token | Role | Bright & Cool direction |
|---|---|---|
| `surface` | page background | dark: near-black cool grey; light: near-white |
| `surface-raised` | card/section background | one grey step up from `surface` |
| `surface-sunken` | input/code background | one grey step down |
| `text` | body text | highest-contrast neutral on `surface` |
| `text-muted` | secondary text, placeholders | grey, still ≥ contrast floor (§6.4) |
| `border` | dividers, non-active outlines | greyed outline (state rule) |
| `accent` | selected/active, primary actions | softer blue/purple (state rule) |
| `accent-hover` | hover/pressed emphasis | vibrant blue/purple (state rule) |
| `accent-text` | text on accent fills | white or near-black, whichever passes |
| `link` | link text | blue family, distinguishable from body text without colour alone (§6.4) |
| `link-visited` | visited link | violet family |
| `focus-ring` | keyboard focus indicator | turquoise or vibrant blue, thick enough to see (§6.3) |
| `danger` / `danger-text` | destructive actions, errors | house red family |
| `success`, `warning` | status tones | TBD primitives above |
| `selection` | text selection background | indigo at partial strength |

Spacing scale (unitless steps sites may name in `gap`/`padding`):
`0, 2, 4, 8, 12, 16, 24, 32` as *steps*, resolved by the theme to device
pixels scaled by user text size. v0's `gap=12`/`gap=8` already sit on
this scale. Arbitrary values (`gap=13`) are authoring errors — a scale
only works if it is a scale.

Radius scale: `radius-small` (inputs, badges), `radius-medium` (buttons,
cards), `radius-large` (page-level surfaces). Proposed starting point
4/8/12px at 1×, echoing tok-ui's 12px window corners at the top end;
Erin's eye calibrates, as with window controls.

Type scale: `size-small`, `size-body`, `size-large`, `size-title`, plus
heading levels mapped onto it. Base size and ratio are the user's
(§6.4); Tok Mono is the default family, user-replaceable. Line height is
theme-owned (≥1.4 for body) and never site-set.

Motion tokens: `motion-fast` (hover/press feedback), `motion-medium`
(diff-applied highlight, expanding sections), and a hard rule — all
motion collapses to instant under reduced-motion (§6.5). No site-authored
animation in v1; animation is theme/client behaviour (the rustos
window-control animations are the precedent: the OS animates, apps don't).

### 4.4 What sites may and may not say

May: `tone=primary|default|danger|success|warning|muted`,
`size=small|body|large|title`, spacing steps, `align`/`justify`/`wrap`.
May not: hex colours, font names, pixel sizes, shadows, borders widths,
opacity, z-index (there is no z; paint order is tree order). A site that
needs its brand colour gets it the honest way: an `image` logo, and the
`accent` it cannot override stays the reader's. This will be the most
argued rule in the whole design; it is also the point. (Open question
§12: a single declared `brand` colour the client *may* blend into the
header band — recommend no for v1.)

## 5. Component–theme mapping

Components consume semantic tokens only; this table is the contract a
theme must satisfy and the checklist for adding a component (a new
component names its tokens here before it ships).

| Component | Surface | Text | Accent/state |
|---|---|---|---|
| `page` | `surface` | `text` | header band may use Blue→Indigo→Violet gradient |
| `card` / `section` | `surface-raised` | `text` | `border`; `tone` recolours border/badge, not body text |
| `heading` / `text` | transparent | `text` (`text-muted` for `tone=muted`) | — |
| `code` | `surface-sunken` | `text`, Tok Mono | — |
| `button` default | `surface-raised` | `text` | greyed `border`; hover `accent-hover` outline |
| `button tone=primary` | `accent` | `accent-text` | hover vibrant gradient/`accent-hover` |
| `button tone=danger` | `danger` | `danger-text` | hover deepens, never shifts hue to accent |
| `input`/`textarea`/`select` | `surface-sunken` | `text`; placeholder `text-muted` | focus `focus-ring`; error `danger` border + text |
| `checkbox` | `surface-sunken` box | label `text` | checked fill `accent`, check `accent-text` |
| `link` | transparent | `link` / `link-visited`, underlined | hover turquoise underline accent |
| `list`/`item` | transparent | `text` | selected item `accent` wash + shape cue |
| `progress` | track `surface-sunken` | `label` in `text` | fill gradient Blue→Indigo→Violet |
| `badge` | tone wash | tone text at full contrast | tone is never the only signal (§6.4) |
| `divider` | `border` | — | — |
| `image` | placeholder `surface-sunken` + `alt` text | `text-muted` | — |

State rule applied uniformly (Erin): non-active = greyed outline,
active/selected = softer blue/purple (`accent`), hover = vibrant
blue/purple (`accent-hover`). Disabled = muted text + greyed outline,
and still legible — disabled must not mean invisible.

## 6. Accessibility

Accessibility is structural here, not a checklist bolted on: semantic
components, user-owned pixels, and a tree that assistive tech can walk
directly. The rules below are conformance requirements (§10), not advice.

### 6.1 Semantics come from the tag

Every component has one implicit role; there is no generic `div` to
misuse and no role-override prop in v1.

| Tag | Role | Accessible name from |
|---|---|---|
| `page` | document | `title` |
| `section` | region | `label` (required if more than one section) |
| `heading` | heading, level from `level`/depth | text |
| `text` | paragraph (static text) | text |
| `button` | button | text, else `label` |
| `link` | link | text, else `label` |
| `input`/`textarea` | textbox | `label` (required, §7.1) |
| `checkbox` | checkbox, checked state | `label` (required) |
| `select` | combobox/listbox per client | `label` (required) |
| `list`/`item` | list / list item, position announced | item text/children |
| `image` | img, or presentation if `alt=""` | `alt` |
| `progress` | progressbar, value announced | `label` |
| `card`/`column`/`row` | group (only if `label` present) | `label` |

The client exposes this tree to the platform accessibility API (AT-SPI
on Linux, UIA on Windows, AX on macOS — Pluto/tok-ui lane) and to its
own keyboard navigation. A text-only render (v0's `render_text`) is the
floor: if a page makes sense read top-to-bottom as indented text, the
semantics are probably right.

### 6.2 Headings and landmarks

- One `level=1` per page (usually the page title heading); levels do not
  skip. Authoring lint warns; client never renumbers silently — the
  outline the author wrote is the outline announced.
- `section` with a `label` is a landmark readers can jump between.
  Navigation, main, and footer regions are `section label="Navigation"`
  etc. in v1; dedicated landmark tags only if pages prove the labels
  are being fumbled.

### 6.3 Keyboard and focus

- Focus order is tree order of interactive nodes. No `tabindex`, no
  positive-index traps; if the order is wrong, the tree is wrong.
- Every interactive node is reachable and operable by keyboard alone:
  Enter/Space activate, arrows move within `list`/`select` where the
  platform convention says so, Esc closes client popups (select picker).
- Focus is always visible: `focus-ring` token, never removed, visible
  on both themes and over gradient surfaces.
- Focus survives diffs (§9.4): if the focused node still exists after a
  patch, focus stays on it; if it was removed, focus moves to the
  nearest surviving ancestor's next focusable, and the change is
  announced. Losing focus to the top of the page on every click — the
  classic web-app failure — is a conformance bug here.
- Minimum target size for interactive nodes is theme-enforced (propose
  40px at 1×, scaling with text size); a site cannot shrink a button
  below it. Erin's finger is the test, as with gist links.

### 6.4 Colour, contrast, text

- Body text ≥ 4.5:1, large text and UI components ≥ 3:1, in both themes,
  measured in the conformance suite (§10) — including every `tone` on
  every surface it can appear on. A token pair that fails does not ship;
  adjust the primitive stop, not the requirement.
- Colour is never the only signal: links are underlined (or otherwise
  marked) at rest, errors carry text and an icon/shape, `badge` tone is
  paired with its text, selected state has a shape/weight change beyond
  hue. (The state rule's greyed-vs-vibrant outlines already help here.)
- User text size, font, and contrast preferences override theme defaults;
  layout (§3.2) must survive them. Forced-colours/high-contrast mode maps
  semantic tokens to system colours; gradient accents drop out entirely.

### 6.5 Motion, timing, live updates

- Reduced-motion preference: all theme motion instant, no auto-scrolling
  animations, progress indeterminate becomes a static indicator.
- No flashing content, ever; no auto-advancing carousels (there is no
  carousel component — see §2.2 non-goals).
- Diffs that change text outside the focused node are announced politely
  (live region semantics) when the changed node carries
  `live=true`; default is silent, so a ticking counter does not chatter.
  `live=assertive` exists for errors only. The counter example's count
  text is the test case: polite announcement on change is right there.

## 7. Forms and media

### 7.1 Forms

v0 shape: `input id=new_item`, values reach handlers as `input.<id>`
(spec §4), events are `on_click=<handler>`. v1 keeps that shape and
closes the gaps:

- **Labels are required.** `input`/`textarea`/`checkbox`/`select` must
  carry `label="..."`. `placeholder` is a hint, never the label (it
  vanishes on typing and fails contrast by design). Authoring check
  enforces; the label renders visibly by default — a client may offer
  compact rendering, but the name always exists for assistive tech.
  *Migration:* `counter.htok`'s input gains `label="New item"` and keeps
  its placeholder.
- **Input types:** `type=text|password|email|number|search|url|tel`.
  Type drives keyboard, masking, and client validation hints; it is not
  a security boundary — handlers re-validate, always. `password` values
  are never echoed in diffs, logs, or the accessibility tree.
- **Value ownership:** the client owns the in-progress value; the server
  owns committed state. An `input` may declare `value="{state}"` for
  server-driven content, but a diff must not stomp text the user is
  actively editing (§9.4). `on_input=<handler>` (debounced by the
  client) and `on_submit=<handler>` (Enter in a field / submit button)
  join `on_click` with the same shape, as spec §3 already anticipates.
- **Validation:** client checks type/format for instant feedback;
  handler returns errors by rendering `text tone=danger` associated via
  `error_for=<input-id>` (announced, focus moves to first error on
  submit). No modal alert component; errors live in the tree where
  readers can find them.
- **Autocomplete:** `autocomplete=name|email|username|current-password|…`
  hint prop, values from a small fixed list. The client decides whether
  to offer saved values; sites cannot read them without the user
  picking one. No silent autofill, no fingerprinting surface.
- **Disabled and readonly:** `disabled=true` (inert, skipped by focus,
  announced), `readonly=true` (focusable, selectable, not editable).
- A `form` container is *not* added in v1: `on_submit` on inputs/buttons
  plus handler-side grouping covers the counter-class pages. Revisit
  when a page has two independent submit groups — that page is the
  justification, if it arrives.

### 7.2 Events (markup side)

- Event props: `on_click`, `on_input`, `on_change`, `on_submit`.
  Value is a handler name (bare ident), resolved against the script's
  `fn` declarations at authoring-check time; an unbound name is an
  authoring error, and on the wire an unknown handler is a no-op plus
  client log, never a crash.
- Events carry the input map (spec §2, EVENT) — markup's contract is
  only which ids exist and their types. Event payload design is the
  protocol lane's; markup promises ids are stable and unique (§9.3).

### 7.3 Media

- `image src=... alt="..."`: `alt` required (empty = decorative).
  `src` is same-site by default — a path/name the site itself serves.
  Cross-site images are a declared capability (spec §7): the client
  shows a placeholder with the alt text until granted, so a page can
  never silently phone a tracker. This is a feature to say out loud in
  the README, not fine print.
- Aspect hints `width`/`height` (ratio, not pixels) reserve space so
  diffs and image loads do not shove text around. The client downscales
  to display size; the bridge rule from gist applies — images are
  downscaled/recompressed, never dropped.
- Image formats: start with PNG/JPEG/WebP (whatever Pluto already
  decodes); SVG is a document format with scripting history — if it is
  ever allowed, it is as a static, scriptless subset, decided
  separately. Animated images respect reduced-motion (first frame +
  play control).
- `link href=...`: target is a `.tok`/`.xxx` name (plus optional path,
  protocol lane). Linking to `.xxx` from `.tok` is allowed in markup;
  resolution still enforces the age gate client-side (spec §1) — the
  link renders, the destination simply does not resolve without a
  token, and the client says so plainly instead of erroring cryptically.
  Links out to the old web (bridge, spec §6) are marked as external by
  the client, visually and in the accessible name.

## 8. Unknown tolerance

Spec §3: "Unknown tags/props must be ignored gracefully by clients, never
fatal." Concretely, a conforming client:

1. **Unknown tag** (arrives as `255 + string`): render its children and
   text in place, as if wrapped in a plain `column`. A future `card`
   on an old client still shows its contents; a future `video` shows its
   fallback children (poster image + caption + link) — which is why
   media components *must* accept fallback children by design.
2. **Unknown prop** on a known tag: ignore the prop, render the node.
3. **Unknown enum value** (`tone=brand`, `align=baseline`): fall back to
   the prop's default. Never guess a near match.
4. **Unknown event prop / handler:** node renders; activation is a no-op
   (and if it looks interactive, the client should not present it as
   focusable — a button that does nothing is worse than plain text).
5. **Wrong-typed prop value** (string where int expected): treat as
   absent, use default. No coercion surprises.
6. **Malformed tree** (truncated, absurd depth/node counts, duplicate
   ids on the wire): fail that page with a plain error, keep the client
   alive. Limits are part of conformance: propose max depth 64, max
   nodes 100k, max text 1 MiB per node as starting caps, tuned by
   measurement — a page that needs more is a denial-of-service shape,
   not a page.
7. **Versioning:** HELLO negotiates frame version (spec §8); component
   tolerance above means catalog additions do *not* bump the version.
   Only breaking changes to existing tags/props/diff ops do. Servers
   should still avoid sending components far newer than the client's
   advertised catalog version when a fallback exists — tolerance is a
   safety net, not a licence to be sloppy.

The authoring checker is the mirror image (§1.4): strict, because the
author *can* fix it, and because tolerance at read time only works if
pages are correct at write time.

## 9. Tree and diff contract

### 9.1 Node shape (as built, then tightened)

v0 node: `{tag, id, props, text, children}`; wire encoding is tag id
(varint, 255+string for unknown), id string, sorted prop key/value pairs
with typed values (null/bool/int/float/string/list), text value, child
count, children recursively (spec §2). This plan keeps that shape.
Tightenings:

- `text` is a string or null, never another typed value; prop values use
  the typed-value set, but each component's props have declared types
  (§2) and the checker enforces them.
- Props are sorted on the wire (already true) so encodings are canonical
  and byte-comparable in tests.
- The rendered tree contains no `__for__`/`if` nodes: control flow is
  expanded server-side (v0 behaviour). Clients never evaluate markup
  logic. (If client-side Tok execution lands, spec §4, this still holds:
  expansion happens wherever state lives, the wire sees only trees.)

### 9.2 Diff ops (v0) and their known holes

v0 ops: `set_text(id, text)`, `set_prop(id, [key, value])`,
`replace_children(id, [nodes])`, `replace_root(node)` fallback. Keyed by
node id; unkeyed structural change falls back to `replace_children` on
the nearest keyed ancestor. A counter click is one `set_text`, <40 B
framed — that number is the design's proof and must not regress.

Holes to close in the v1 contract:

- **Prop removal is not diffable.** `diff_trees` only walks new props;
  a prop that disappears produces no op, so the client keeps the stale
  value forever. Fix: `set_prop` with null value means delete (typed
  values already have null), and the differ must emit it.
- **Id change / tag change** on a node forces ancestor
  `replace_children` — correct but coarse; fine for v1, document it.
- **Child insert/remove/reorder** collapses to `replace_children` of the
  whole list. For the counter's item list that is small; for a 500-row
  feed it is the whole feed per keystroke. Fix in two steps (§9.3).
- **No sequencing.** If a DIFF is lost or applied twice (reconnect,
  retry), client and server trees silently diverge. The protocol lane
  should add a tree version/sequence number to TREE/DIFF so a client can
  detect a gap and request a fresh TREE. Markup's requirement: divergence
  must be *detectable*, never silent.
- **Ops apply atomically.** A DIFF frame applies whole or not at all;
  a half-applied patch must never paint. (v0 `apply_ops` mutates in
  place and skips missing ids silently — acceptable for the prototype,
  not for the contract: an op naming a missing id means divergence,
  see sequencing above.)

### 9.3 Identity: ids and keys

- `id` is author-chosen, unique per tree, stable across renders of the
  same page. Required on: anything interactive, anything a diff should
  update in place, any `list` whose children change. The checker warns
  on interactive nodes without ids (their events cannot be addressed).
- `key` is for list items generated by `for`: `item key="{item.id}"`.
  Keys let the differ emit targeted `insert_child` / `remove_child` /
  `move_child` ops (proposed v1.1 ops, parent id + key + node/index)
  instead of `replace_children`. Until those ops exist, keys are
  recorded and ignored — adding them to markup early costs nothing and
  saves a migration.
- Duplicate ids/keys: authoring error; on the wire, first wins and the
  rest are treated as unkeyed (tolerance, §8) — but the server should
  never send them, and conformance tests check the differ's behaviour
  either way.

### 9.4 Client state that diffs must not destroy

The retained tree holds ephemeral client state the server does not know
about: focus, text selection, in-progress input values, scroll positions,
expanded/collapsed sections. Contract:

- `set_text`/`set_prop` on other nodes never disturb focus, selection,
  or scroll.
- `replace_children` preserves ephemeral state for descendant ids/keys
  that survive in the new children (matched by id/key, not position).
  A list re-render must not eat a half-typed reply box inside it.
- An `input` being edited ignores incoming `value` props until blur or
  submit; then it reconciles to server state. The user's keystrokes
  outrank the server's echo.
- Scroll anchoring: content inserted above the viewport does not move
  what the reader is looking at.

These four rules are where HyperTok can simply be *better* than the web
platform, and they are testable (§10). They should be in the spec, not
left as client folklore.

## 10. Tests and conformance

v0 has 8 tests (protocol, markup/script, registry gate, end-to-end).
This lane proposes growing that into a conformance suite any
implementation (Python reference, Tok, Rust, Pluto engine) must pass —
the suite is the spec's teeth.

1. **Parser golden files:** `.htok` sources → expected tree JSON.
   Covers every component, every prop type, interpolation, `for`, `if`
   (if adopted), comments, escapes, and the counter example. Golden
   files are shared fixtures, not per-implementation copies.
2. **Parser error cases:** each §1.4 authoring error with expected
   line/column/message shape. Errors are specified behaviour, tested
   like features.
3. **Round-trip property:** encode → decode → encode is byte-identical
   for generated trees (canonical prop sorting makes this meaningful).
   Fuzz the decoder: arbitrary bytes must error cleanly, never crash or
   hang (depth/node caps, §8.6).
4. **Diff correctness property:** for generated old/new tree pairs,
   `apply(diff(old, new), old) == new`, including prop removal, list
   insert/remove/reorder, and the `replace_root` fallback. Plus the
   size guard: the counter click stays one `set_text` op, <40 B framed
   (README measurement as regression test).
5. **Tolerance tests:** trees containing unknown tags/props/enums/
   handlers render (text-render snapshot) with children/text preserved
   and nothing fatal. One fixture per §8 rule.
6. **Accessibility lint fixtures:** pages missing labels, skipping
   heading levels, duplicate ids, image without `alt`, placeholder-as-
   label — checker must flag each; the fixed versions must pass.
   Contrast: every semantic token pair in both themes measured against
   §6.4 floors in CI, so a theme tweak cannot silently break readers.
7. **Ephemeral-state tests:** scripted client (headless) — focus an
   input, type, receive diffs touching siblings/parent list, assert
   focus, value, selection, and scroll survive per §9.4.
8. **Reference renders:** text-render snapshots for every example page
   (the floor, §6.1), and later pixel snapshots from the Pluto engine
   for the same fixtures. A component is not "done" when it parses; it
   is done when it renders, is keyboard-operable, and announces right.
9. **Bridge fixtures:** a handful of real article HTML pages (via the
   gist converter) → expected component trees, proving the catalog can
   carry old-web content: headings, quotes, code, images with alt,
   links, lists, dividers. If the bridge needs a component, that is
   evidence; if it doesn't, the component waits.

Conformance levels, so partial implementations can say so honestly:
**L1** parse + render static tree; **L2** + events/diffs/forms;
**L3** + full a11y tree, ephemeral-state rules, tolerance suite.
Pluto's engine targets L3; a terminal client can honestly claim L1/L2.

## 11. Repo suggestion

Recommendation: **one repo for now**, because spec, reference
implementation, examples, and conformance fixtures must move together
while the design is still settling. Splitting early is how the spec and
the code drift apart.

Suggested shape (evolution of the current folder, not a rewrite):

```
hypertok/
  README.md            (exists)
  SPEC.md              (exists; §3 grows into the grammar/catalog above)
  LICENSE              (exists, GPL-3.0-or-later)
  hypertok.py          (reference implementation, exists)
  examples/            (counter.htok/.tok, exists; add form.htok,
                        article.htok as catalog proof pages)
  plan/                (this document and sibling lanes)
  conformance/         (golden .htok + expected trees, error cases,
                        tolerance fixtures, diff property seeds)
  tests/               (exists; grows to run conformance/)
  theme/               (Bright & Cool token table, dark/light, as data —
                        one source consumed by reference client, Pluto,
                        and contrast tests; not a copy per client)
```

- Name: keep `hypertok`. Repo creation is Erin/Joel's call (README
  already says so; Muse GitHub App cannot create repos). Licence
  GPL-3.0-or-later per Erin's everything-GPL rule.
- Split later, only on evidence: `hypertok-spec` (spec + conformance,
  if third parties implement), client engine inside Pluto's repo (it
  shares shell/GPU paint — spec §5), server as its own binary repo when
  the Tok/Rust port starts. The theme tokens should live wherever
  Bright & Cool's source of truth ends up, with HyperTok consuming them,
  not forking them.
- Versioning: spec version and catalog version stated in `SPEC.md`;
  tag table append-only (§2.1); breaking changes bump frame version
  (spec §8). Changelog entries name added tags/props so client authors
  can see what tolerance will be exercised.

## 12. Open decisions (Erin/Joel)

1. Prop naming: snake_case everywhere (recommended, §1.2) vs kebab-case.
2. Conditional rendering: `if` blocks (recommended) vs `visible` prop
   vs neither in v1 (§1.3).
3. `card` and `badge`: real components or composition-only (§2.2)?
4. Brand colour: none (recommended) vs one declared header colour (§4.4).
5. Number/date formatting in interpolation: state holds strings
   (recommended v1) vs format specifiers (§1.3).
6. Warning/success primitive colours — no house precedent yet (§4.2).
7. Radius scale starting point 4/8/12 and target size 40px — by eye
   and by finger, on a real render (§4.3, §6.3).
8. `form` container and `toggle`: deferred until a page proves the need
   (§2.2, §7.1) — confirm deferral is acceptable.

## 13. Suggested order of work (smallest payoff-first steps)

1. Write the grammar + catalog + universal props into `SPEC.md` §3
   (decisions §12.1–12.3 first). No code.
2. Checker strictness: duplicate id/prop, required label/alt, unbound
   handler, unknown-for-version tag/prop, with line/column errors.
   String-aware lexer (fix `//` in strings). Tests per §10.2/10.6.
3. Diff fixes: prop-removal op, atomic apply, missing-id = divergence;
   sequence numbers with the protocol lane. Property test §10.4.
4. Forms v1: label/type/value/on_input/on_submit, checkbox, textarea,
   select/option; counter example updated. Ephemeral-state tests §10.7.
5. Theme token table as data + contrast CI (§10.6); text-render and
   headless client honour tokens so the design is visible before Pluto.
6. `section`/`divider`/`code`/`quote`/`progress` + bridge fixtures
   (§10.9) — catalog grows only where the bridge proves need.
7. Keyed list ops (`insert/remove/move_child`) when a real list page
   makes `replace_children` measurably hurt.
8. Pluto engine integration (separate lane): retained layout/paint,
   platform a11y tree, L3 conformance.

Each step lands with its conformance fixtures in the same change; a
component without fixtures is not landed, however good it looks.
