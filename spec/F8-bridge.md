# F8 — Bridge: HTML → HyperTok

Status: **M0 freeze draft** (lane C, 2026-12-24). Frozen last, on
purpose: the bridge maps *onto* F2/F3, and old-web shapes must never
distort the tree design. Depends on F2 (tree/diffs), F3 (components),
F6 (permissions), F7 (rendering). Licence: GPL-3.0-or-later.

## 1. Shape

The bridge is a **HyperTok server whose pages happen to be converted
old-web pages**. It reuses the gist-browser essence work ("re-render
the web as beautiful as possible, as light as possible": all images
and links present, images downscaled not dropped, no JS/CSS/fonts/
trackers). The client needs zero bridge-specific code beyond a
provenance label (§6) — a bridged tree is an ordinary tree.

```
URL ─► fetch (budgets §2) ─► gist essence parse ─► essence blocks
    ─► map to nodes (§3) ─► serve tree ─► link click = EVENT
    ─► bridge fetches + converts next page ─► DIFF / replace_root
```

The converter runs server-side around the existing Tok gist code
(`gist_parse.tok` / `gist_transpile.tok`), reusing its harness as the
essence gate — not a Rust port that would drift from gist. It starts
life inside the gist repo; extraction to `hypertok-bridge` only if it
outgrows a module (Lane E). A local in-client bridge (same converter,
loopback) is a later packaging choice, not a redesign.

**Non-goal, by definition:** the bridge converts essence, it does not
emulate the old web. If a conversion needs a JS engine, it is out of
scope. JS-walled/login-walled pages convert to an honest placeholder
tree ("this page needs JavaScript / a login") with an open-original
link — never a fake render.

## 2. Fetch discipline (inherited gist budgets)

- HTML only, ≤ 512 KiB; **no JS execution ever**; no CSS, fonts, or
  trackers fetched.
- Images: ≤ 10 per page, ≤ 2 MiB each, ≤ 6 MiB total, downscaled to
  ≤ 760 px wide. Downscale, never drop: every image and every link on
  the source page appears in the tree (checked mechanically, §8).
- Redirects, charsets, entities, srcset/picture/lazy images, base
  href: handled by the gist parser, reused not rewritten.
- Response size/time caps and per-client rate limits apply to every
  fetch (§7 SSRF rules are part of fetch, not an add-on).

## 3. Essence → node mapping

| Gist essence | HyperTok node | Notes |
|---|---|---|
| page title | `page title=` | + provenance (§6) |
| heading levels | `heading` + `level` | theme decides size (F7) |
| paragraph | `text` | wrapping, reader font |
| link | `link` + target | rewritten per §4 |
| image | `image` + `alt` | downscaled bytes or same-bridge asset (F7 §7) |
| bullet/numbered list | `list` / `item` | nesting preserved |
| blockquote | `column` + quote tone (or `quote` if F3 adopts it) | theme draws the rule |
| code block | `text` + code tone (or `code` if adopted) | monospace token, no wrap |
| table | `column` of `row`s (v1) | real `table` tag is RFC-F7-4, not assumed |
| form field / button | `input` / `button` | §5 form rules |
| video / audio | labelled placeholder + link out | poster image if available; no silent streaming |
| anything unmappable | `text` placeholder naming what it was | never silently dropped (gist rule) |

The bridge emits only F3 tags/props and F7 intent (`tone`, `level`,
spacing steps). It must not emit raw colours, fonts, or pixel sizes
scraped from the source — source styling is discarded, reader theme
decides pixels. Unknown-to-client tags are never emitted by the
bridge in v1 (it targets the frozen tag table).

## 4. Link rewriting

- A link to another old-web URL stays in the bridge: clicking sends an
  EVENT, the bridge fetches + converts, replies DIFF/`replace_root`.
- A link to a `.tok`/`.xxx` name exits the bridge to the native
  engine; a `.xxx` target obeys the full age gate (F5 note §4) — the
  bridge cannot prefetch, preview, or launder it.
- Every bridged page carries a visible **"open original"** affordance
  into Pluto's HTML engine (or the system browser from standalone).
- Relative URLs resolve against the source; fragments scroll to the
  matching heading; `mailto:` and download links are labelled as
  such, never silently followed.
- Link text is preserved verbatim; a link whose target was dropped
  (e.g. `javascript:`) becomes labelled text, not a dead control.

## 5. Forms

- Rendered as `input` + `button`; submit is a bridge EVENT that
  performs the real GET/POST server-side and converts the response.
- Password/payment fields: masked in the tree, never logged, and the
  bridge **refuses to submit credentials to a different origin** than
  the form's. Gist's masking/trust rounds are the starting point,
  reviewed specifically for the bridge before any real credential use.
- Form values exist only for the submit round-trip; the bridge keeps
  no per-reader profile, sets no cookies, and logs counts, not
  reading history (§7).

## 6. Provenance & trust

- Chrome labels every bridged page: **"via bridge · original:
  example.com"**, with the loss report (§7) one tap away. A bridged
  page must never be indistinguishable from a native `.tok` page —
  different trust, different label, same readable rendering (F7 §9).
- The bridge **cannot mint `.tok` identity, cannot hold or request
  capabilities, and its pages get no per-site identity key or
  storage** (F6). Bridged content runs with zero grants, always.
- **Adult content:** the bridge does not launder adult origins into
  `.tok`. Known-adult origins are **refused by default**; serving
  them under the same age-proof rule as `.xxx` is an Erin/Joel policy
  decision (RFC-F8-1). Until decided: refuse, with a plain page
  saying why and an open-original link. The bridge likewise never
  serves `.xxx` namespace content to an ungated client, and inherits
  the namespace rules of any name it touches.
- Converted content keeps its source attribution/links; the bridge
  does not relicense source content.

## 7. Operation, loss report & abuse

- **Loss report:** alongside the tree, the converter counts what was
  dropped/placeholdered (scripts, trackers, embeds, media). The
  client can show it ("converted page · 14 trackers and 3 scripts
  left behind") — real numbers, and debugging a bad conversion
  starts from the report. Counts must be honest: a placeholdered
  item counts as placeholdered, not preserved.
- **State/cache:** stateless per request where possible; session
  state = current URL + form state only. Converted trees cacheable
  by URL + ETag with short TTL. The cache is the operator's, never a
  tracking store: no cookies, no per-reader profile, logs are
  counts not reading history.
- **Anyone can run a bridge** (GPL, it's a server); clients ship a
  configurable bridge address and work fully without one. The bridge
  is a convenience, never a gatekeeper — native `.tok` needs none.
- **SSRF/abuse:** a public bridge fetching arbitrary URLs is an open
  proxy shape, designed against from stage 1: private-IP/localhost/
  link-local targets refused (including after redirects and DNS
  rebinding), response size/time capped (§2), rate-limited per
  client. Gist's numeric-IP/homograph/shortener checks inform this.

## 8. Conformance

Vectors: `conformance/vectors_f6_f8.json` (`f8-*` cases) + a fixed
corpus of saved HTML articles → tree snapshots, asserting: all
images/links present, no script/style leakage, loss-report counts,
link rewriting, form round-trip against a local fixture server,
SSRF refusals, credential-origin refusal, adult-origin refusal.
The gist harness remains the essence gate underneath.

## 9. Open RFCs

- **RFC-F8-1** Bridge adult-content policy: refuse (default) vs
  age-proof-gated serving — Erin/Joel.
- **RFC-F8-2** Bridge discovery/default operator: shipped default
  address vs bring-your-own only.
- **RFC-F8-3** Whether converted trees may be peer-cached (signed by
  the bridge operator, labelled as bridge content) or origin-only.
