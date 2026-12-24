# HyperTok

A lean alternative web stack — prototype v0. Own registry, binary protocol,
component markup, Tok scripting subset. No HTML, no CSS cascade, no DOM, no
JavaScript, no HTTP, no cookies, no DNS. It runs over ordinary TCP/IP, so
routers and Wi-Fi don't care; everything above transport is ours.

Why: modern pages are memory-heavy because every app ships a browser engine,
a JS framework, and a cascade/layout system designed in the 90s. HyperTok
starts over with the lessons learned: a page is a **component tree** plus
**state handlers**, updates are **tiny binary diffs**, styling intent is
named by the site but pixels belong to the **user's theme**, and safety is
structural — adult sites live under **`.xxx`** and simply don't resolve
without an age-verified identity token.

Full design: [SPEC.md](SPEC.md). Licence: GPL-3.0-or-later.

## Quick start

Requires Python 3.10+ (stdlib only, nothing to install). v0 is a reference
implementation; the production path is a Tok/Rust port.

Run the end-to-end demo (registry gate + counter + list, with measurements):

```
python3 hypertok.py demo
```

Run a server for the example site:

```
python3 hypertok.py serve examples/counter.htok examples/counter.tok 7788
```

Run the tests (8 tests: protocol, markup/script, registry gate, end-to-end):

```
python3 -m unittest discover -s tests -v
```

## What's in here

| File | What |
|---|---|
| `hypertok.py` | Whole prototype: binary protocol, tree codec, diffs, markup parser, Tok-subset interpreter, registry with `.tok`/`.xxx` gate, server, client, demo |
| `SPEC.md` | The specification: names/registry, wire format, markup, scripting, security model, bridge, roadmap |
| `examples/counter.htok` | Example page markup (component tree) |
| `examples/counter.tok` | Example script (typed state + handlers) |
| `tests/test_hypertok.py` | Tests, including the `.xxx` gate and a full wire session |

## A page, whole

Markup (`examples/counter.htok`, abridged):

```
page title="Counter" {
  column gap=12 {
    heading "HyperTok counter"
    text id=count "Count: {count}"
    row gap=8 {
      button id=inc on_click=inc "+1"
      button id=dec on_click=dec "-1"
    }
    input id=new_item placeholder="New item"
    button id=add on_click=add "Add item"
    list id=items { for item in items { item "{item}" } }
  }
}
```

Script (`examples/counter.tok`):

```tok
state count: i64 = 0;
state items: [str] = ["first item"];

fn inc() { count += 1; }
fn dec() { count -= 1; }
fn add() {
    if input.new_item != "" {
        items.append(input.new_item);
    }
}
```

The client renders the tree, sends `EVENT inc` when the button is clicked,
and the server replies with a `DIFF` containing one `set_text` op. No page
reload, no DOM diffing library, no framework runtime shipped to the reader.

## Measured (v0, this machine, 2026-12-24)

Honest numbers from the demo/tests, not projections:

| Measurement | Value |
|---|---:|
| Whole session wire bytes (hello + tree + 4 events + 4 diffs, both directions) | **511 B** |
| 4 interactions alone | **222 B** (~55 B each) |
| One counter-click diff frame | **< 40 B** |
| Initial tree, binary encoding | **257 B** |
| Same tree as JSON | 1,042 B (4.1× larger) |
| Minimal hand-written HTML+CSS+JS equivalent page (no HTTP headers, no TLS, no favicon, first load only) | 788 B |
| Server process RSS (Python reference impl) | 17.4 MiB |
| Native serve RSS (Rust, M2, measured) | **2,568 KiB** |
| Client process RSS (Python reference impl) | 16.1 MiB |
| Whole prototype | 512 lines, 124 KiB on disk |

Read those fairly: the Python interpreter dominates its RSS. The native
Rust server (M2) measured 2,568 KiB RSS serving the counter, and interop
with the Python reference both directions at the same 511 wire bytes. The wire numbers are the real result: interactions cost tens of
bytes because only the change travels, and the initial tree is a quarter of
its JSON size before any compression. A real web page doing this job would
also pay HTTP/TLS headers, and usually a JS framework measured in hundreds
of kilobytes.

## Safety model in one paragraph

Registry records are signed and verified fail-closed. `.xxx` names resolve
only with a valid age token — enforced by the client at resolution, so adult
content is separated by namespace, not by filter lists or honour-system age
gates. Scripts have no imports, I/O, or network access; richer powers are
per-site capabilities the user grants. No cookies, no silent third-party
requests. v0 uses HMAC and plain TCP for local prototyping; TLS and
public-key signatures are required before real deployment (see SPEC §7).

## Roadmap

1. ~~Tok/Rust native server + client~~ done M2 (plain TCP); TLS, public-key registry next.
2. Networked registry service; name registration flow.
3. Client engine inside Pluto beside the HTML engine, sharing shell/GPU
   paint; Bright & Cool theme tokens.
4. Client-side sandboxed Tok execution; per-site capabilities (storage,
   cross-site fetch, timers).
5. HTML→HyperTok bridge converter (gist-browser) so the old web is readable
   from day one.
6. Signed peer caching of static trees.

## Status

M2 native server/client built local 2026-12-24 (markup+script ports,
interop both directions, 511 B, serve RSS 2,568 KiB) on top of pushed
M1 `d9ae181`; M2 not pushed — Erin's word. Registry/trust is Dr. Useful's
lane 3. TLS + public-key registry are M3.
