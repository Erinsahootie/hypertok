# F7 — Rendering & Theme Contract

Status: **M0 freeze draft** (lane C, 2026-12-24). Normative for every
client (Pluto engine tab, standalone tok-ui client, headless/text).
Depends on F2 (tree/diffs), F3 (markup/components), F6 (permissions).
Tag/prop allocation belongs to Lane B/A; this document fixes how a
conforming client *renders* what those lanes define. Licence:
GPL-3.0-or-later.

## 1. The one rule

**Sites name intent; the reader's theme decides pixels.** A site may say
`tone=danger`, `gap=12`, `level=2`. A site may never ship a stylesheet,
a raw colour, a font name, or a pixel-perfect size. There is no cascade,
no selectors, no specificity. This is the accessibility guarantee:
contrast, text size, and font are the reader's, structurally — a site
cannot override them because no mechanism exists.

Default theme is **Bright & Cool** (Vibrant Blue → Indigo → Violet
gradient identity, turquoise orbit-dot). The theme is replaceable; token
*names and semantics* below are the contract, token *values* are the
theme's. A high-contrast and a large-text variant ship with v1 to prove
tokens are real, not hard-coded.

## 2. Theme tokens (client-side, versioned)

Semantic tokens every theme must define (names from Lane B §4):

| Token | Role |
|---|---|
| `surface` | page background |
| `surface-raised` | cards/sections above surface |
| `surface-sunken` | wells, image placeholders, code blocks |
| `text` | primary foreground |
| `text-muted` | secondary foreground (still contrast-checked, §8) |
| `border` | dividers, card/input outlines |
| `accent` / `accent-hover` / `accent-text` | primary action + its foreground |
| `danger` / `danger-text` | destructive action + foreground |
| `success`, `warning` (+ `-text` each) | status tones |
| `focus-ring` | keyboard focus indicator |
| `radius-small`, `radius-large` | corner radii (compact; ~4px family feel) |
| spacing scale | steps `0, 2, 4, 8, 12, 16, 24, 32` resolved by theme to device px |
| type scale | body/heading sizes + line-height (≥1.4 body), theme-owned |
| font tokens | UI font, monospace font (reader/theme choice, never site) |
| motion | durations + reduced-motion behaviour (§8) |

Exact Bright & Cool values come from the bright-cool-theme pack, not
invented here. Gradient use is identity, not wallpaper: header band,
primary-button hover, progress/active indicators. A page where
everything is gradient is a page where nothing is.

**Intent props a site may set** (unknown values fall back to default,
never fatal): `tone=primary|default|danger|success|warning|muted`,
`level` on headings, `gap`/`padding` as spacing *steps*, alignment and
`grow` intent per F3. **Props a client must ignore** if a hostile/buggy
server sends them: raw colours (`color=`, `background=` with colour
values), font names, absolute pixel sizes, positioning. Ignoring is
silent in rendering but counted for diagnostics; it is never an error
page — unknown/hostile styling must not break reading.

Brand colour in pages is an open Erin/Joel decision (master plan); until
decided, a site that needs its brand colour uses an `image` logo. No
brand-colour prop exists in v1 (RFC-F7-1).

## 3. Component → token mapping (minimum)

| Tag | Rendering contract |
|---|---|
| `page` | `surface` bg, `text` fg; `title` goes to chrome/tab, not painted as a heading |
| `column` / `row` | explicit layout, `gap` step between children; no implicit margins |
| `heading` | type scale by `level` (default 1); one `level=1` expected per page |
| `text` | wraps at reader font size; `tone=muted` → `text-muted`; selectable/copyable (§6) |
| `button` | `tone=primary` → `accent`/`accent-text`; `danger` → `danger`/`danger-text`; `disabled` visibly + functionally inert; looks like a button |
| `input` | `surface-sunken` well, `border`, `placeholder` in `text-muted`; password type masked |
| `link` | accent + underline/affordance; visited state is reader-local only |
| `list` / `item` | markers from theme; nesting preserved; item text wraps |
| `image` | placeholder box with `alt` first, image swaps in (§7); `alt=""` = decorative |
| `spacer` | spacing step, no paint |
| unknown tag | transparent container: children still render (F2 tolerance) |

New tags (Lane B candidates `card`, `section`, `divider`, `code`,
`quote`, `badge`) render per their F3 definitions mapped onto the tokens
above; a client that predates a tag treats it as unknown (children show).
`card`/`badge` inclusion is an Erin cut decision — F7 does not assume
them.

## 4. Layout

- Single top-down measure/arrange pass over explicit `column`/`row`
  structure. Layout is a pure function of (subtree, available width,
  theme): no global state, no site influence beyond intent props.
- Text wraps to available width at the reader's size. Heading/text sizes
  come from the type scale, never the site.
- Page scrolls vertically as a whole in v1 (list regions later). Scroll
  offset is client state, preserved across diffs; if content shrinks
  below the offset, clamp — never jump to top on an unrelated diff.
- Resize = full relayout + repaint (cheap at HyperTok tree sizes).
- Minimum interactive target size is theme-enforced regardless of site
  layout (touch targets stay tappable).
- Caps (max nodes, depth, text length, frame size) are F1/F2 numbers;
  the client enforces them and fails closed to an error page (§9) —
  the tab stays alive, never a panic on server input. Duplicate node
  ids: first wins for diff addressing, later duplicates render but are
  not diff-addressable; missing id gets a client-synthesised path id.

## 5. Retained rendering & diffs

- The client keeps a retained tree keyed by stable node id. A DIFF
  (`set_text`, `set_prop`, `replace_children`, `replace_root`) is
  applied atomically, then **one** relayout + paint — never paint
  intermediate states.
- Relayout walks only dirty paths: a `set_text` on the counter
  relayouts that node and its ancestors — O(depth), not O(page). This
  is asserted by counting laid-out nodes in conformance, not eyeballed.
- Damage = union of old/new boxes of changed nodes, clipped to
  viewport; unchanged subtrees are not repainted where the shell
  supports damage rects.
- Diff storms are coalesced per animation frame; over-cap diffs fail
  closed (§4). Focus and scroll survive diffs per §6/§4.
- Theme switch (incl. text-size/contrast change) re-renders locally
  with **zero server round-trip**.

## 6. Input contract

- Hit-testing against laid-out boxes, topmost last-painted wins;
  `button`, `link`, `input` interactive, everything else inert.
  Pointer capture on press; drag-off cancels cleanly.
- Keyboard: Tab/Shift-Tab walks interactive nodes in tree order,
  visible `focus-ring`, Enter/Space activates, Esc returns focus to
  page. Focus survives diffs if the node survives; if removed, focus
  moves to the nearest surviving ancestor's next interactive node —
  never silently to nowhere. Every interactive node is reachable
  keyboard-only; this is tested, not assumed.
- Text input is **client-local** (caret, selection, IME composition);
  values are sent only with the submitting EVENT's input map. Typing
  never round-trips per keystroke. Enter in an input triggers the
  declared default submit handler; validation errors return as diffs.
- Selection/copy: text nodes selectable, copy plain text. Sites cannot
  disable selection. Paste is plain text into a focused input only
  (F6: no clipboard-read capability exists).
- Scroll: wheel/trackpad/touch/keys; scrollbar from theme; scroll is
  never sent to the server.

## 7. Images & subresources

No silent third-party requests — there is no mechanism. `image` is
either (a) inline bytes in the tree, size-capped, or (b) a same-site
asset declared in the manifest, fetched under the rules in F6 §3.
Images are downscaled to display size (downscale, never drop),
cached per session, and never block first paint: placeholder + `alt`
first. Cross-site images require `cross_site_fetch` naming that site.
Exact inline/asset caps: RFC-F7-2 (gates bridge image quality, F8).

## 8. Accessibility guarantees (structural, tested)

- Contrast: body text ≥ 4.5:1, large text and UI components ≥ 3:1, in
  every shipped theme variant, including every `tone` on its surface
  and text over gradient — measured numerically in conformance.
- Tone is never the only signal: errors/status carry text (and
  shape/icon where the theme provides one), not colour alone.
- Reader text size, font, and contrast preferences override theme
  defaults; sites cannot override any of them (§1).
- Reduced-motion preference makes all theme motion instant; no
  site-driven animation exists in v1 (no timers without capability).
- Accessibility tree falls out of the component tree: roles from tags,
  labels from text/`placeholder`, focus order = tree order. Exposed to
  platform a11y (AT-SPI on Linux standalone; Pluto's path in Pluto).
- The same tree renders recognisably in every client and as indented
  text (headless mode): if a page makes sense read top-to-bottom as
  text, it is well-formed.

## 9. Chrome, provenance & error states

- Shell chrome (tabs, address bar, window controls, loading overlay)
  is the shell's Bright & Cool, identical for HyperTok and HTML tabs
  in Pluto except an engine badge (`.tok`/`.xxx` name shown) so the
  reader always knows which web they are on. Crossing webs via a link
  is always visible, never silent. Loading overlay: Firefox-style,
  text-width only, disappears when done; no pinned status bar.
- Bridged pages carry a provenance label ("via bridge · original:
  example.com") in chrome (F8 §6); a bridged page must never be
  indistinguishable from a native page.
- Every failure is a rendered page in plain words with one clear next
  action — never a blank tab, never a raw error string alone: name not
  found, registry unreachable, signature mismatch (fail closed, say
  so), `.xxx` without age credential (no "I'm over 18, continue"
  button — that recreates the honour system), server unreachable,
  version mismatch, oversized/hostile tree refused. Server-supplied
  error text is diagnostic only, never trusted UI (no phishing text
  from servers); clients map error codes to their own wording.
- `.xxx` names are absent from history/bookmarks/autocomplete/search
  surfaces unless a valid age credential is present (F6 §7).

## 10. Paint seam & GPU rule

Core is UI-free: it emits a small display list (rounded rect, text run,
image quad, clip, line) + damage rects; Pluto and tok-ui adapters
translate to their painters. Text measure and paint within a shell
must use the same metrics (hit-testing matches pixels). Hardware GPU
everywhere on Joel's box; software paint only as a loud, logged
fallback when no adapter exists, adapter logged by name at startup —
never forced, never silent. Sandbox paint proof ≠ on-box proof;
Erin's screen/finger is the verdict.

## 11. Conformance

Vectors: `conformance/vectors_f6_f8.json` (`f7-*` cases) plus layout
goldens (fixed tree + viewport + theme → box coordinates) owned by
the client lane under the harness contract in `conformance/README.md`.

## 12. Open RFCs

- **RFC-F7-1** Brand colour in pages (Erin/Joel; v1 answer: image logo).
- **RFC-F7-2** Image delivery caps: inline-bytes cap vs same-site
  manifest fetch, and the numbers.
- **RFC-F7-3** `card`/`badge` component cuts (Erin) and their token
  mapping if kept.
- **RFC-F7-4** Table rendering (v1 bridge emits column-of-rows; a real
  `table` tag needs header-association design, Lane B).
