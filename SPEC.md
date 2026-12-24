# HyperTok Specification v0 (prototype)

HyperTok is a lean alternative web stack: its own registry, binary protocol,
component markup, and scripting subset, running over ordinary TCP/IP.
Routers, Wi-Fi, and Ethernet are untouched — everything above transport is
ours. There is no HTML, CSS cascade, DOM, JavaScript, HTTP, cookies, or DNS.

Design goals, in order: **cheap** (CPU/RAM/bandwidth), **safe by structure**
(age gating and capabilities are namespace/protocol rules, not filters),
**simple** (a page is a component tree plus state handlers), and
**bridgeable** (old-web content can be converted in; HyperTok never has to
emulate the old web to be useful).

This document specifies the prototype as built in `hypertok.py`. Items marked
*(roadmap)* are designed but not implemented in v0.

## 1. Names and registry

- A name is `<label>.tok` or `<label>.xxx`, label `[a-z0-9-]+`.
- The registry is HyperTok's own — no ICANN, no DNS. A record maps a name to
  host + port and is signed by the registry. Clients must verify the
  signature before connecting; a tampered record fails closed.
  (v0 uses HMAC as a stand-in; production uses a public-key signature so any
  client can verify without sharing a secret. *(roadmap)*)
- **`.xxx` is the adult namespace, enforced by the client.** A `.xxx` name
  resolves only when the client presents a valid age-verification token.
  Sites cannot opt out, mislabel, or hide behind a filter list: if it is
  adult content it lives under `.xxx`, and a client without a verified-adult
  identity simply cannot resolve it. This replaces today's guessing game of
  blocklists and self-declared age gates.
- Age tokens attest "this identity is 18+" without naming the person to the
  site. Issuance (ID check, payment-card check, government e-ID, etc.) is a
  policy layer above this spec; the protocol only carries the token.
- Identity is a keypair *(roadmap)*. There are no tracking cookies; a site
  sees a per-site pseudonymous key only if the user grants it.

## 2. Wire protocol

One TCP connection per site session (TLS wrap in deployment *(roadmap)*).
All integers are unsigned LEB128 varints unless noted.

### Frame

```
magic   2 bytes   "HT"
version 1 byte    1
type    1 byte
length  varint    payload length
payload length bytes
```

| Type | Name     | Direction       | Payload |
|-----:|----------|-----------------|---------|
| 1 | HELLO    | both            | client version string / server banner |
| 2 | RESOLVE  | client→registry | name, age token |
| 3 | RESOLVED | registry→client | host, port, signature |
| 4 | GET      | client→server   | empty (v0: one page per site) |
| 5 | TREE     | server→client   | encoded component tree |
| 6 | DIFF     | server→client   | encoded patch ops |
| 7 | EVENT    | client→server   | handler name, input map |
| 8 | ERROR    | either          | message string |
| 9 | PING     | either          | empty |
| 10| PONG     | either          | empty |

RESOLVE/RESOLVED are specified and implemented in the registry class; v0's
demo resolves in-process. A networked registry service is *(roadmap)*.

### Typed values

Tag byte, then: `0` null · `1` bool (1 byte) · `2` int (zigzag varint) ·
`3` float64 (big-endian) · `4` string (varint length + UTF-8) ·
`5` list (varint count + values).

### Component tree encoding

Each node: tag id (varint into the tag table; 255 + string for unknown tags,
so new components never break old clients), id string, prop count then
key/value pairs (sorted), text value, child count, children recursively.

Tag table v0: `page column row heading text button input list item image
link spacer`. Layout is explicit (`column`/`row` + `gap`); there is no
cascade, no selector matching, no specificity wars. Theme tokens (colours,
radius, font) are client-side: sites name intent, the user's theme decides
pixels. That is also an accessibility win — contrast and text size are the
reader's, not the site's.

### Diffs

After an EVENT, the server re-renders and sends only the change:

- `set_text(id, text)` · `set_prop(id, [key, value])` ·
  `replace_children(id, [nodes])` · `replace_root(node)` (fallback).

Ops are keyed by node id. A counter click is one `set_text` op — measured
under 40 bytes on the wire including framing (see README measurements).
Retained rendering on the client means unchanged subtrees are never
re-laid-out or repainted.

## 3. Markup (`.htok`)

```
page title="Counter" {
  column gap=12 {
    heading "HyperTok counter"
    text id=count "Count: {count}"
    row gap=8 {
      button id=inc on_click=inc "+1"
    }
    input id=new_item placeholder="New item"
    button id=add on_click=add "Add item"
    list id=items {
      for item in items { item "{item}" }
    }
  }
}
```

- A node is `tag prop=value ... "text" { children }`. Props and text are
  optional; braces nest. `//` comments.
- `{expr}` in text/props interpolates state or a `for` loop variable.
- `for x in xs { ... }` repeats children per list item.
- `on_click=<handler>` binds an event to a script handler. Other events
  (`on_input`, `on_submit`, …) follow the same shape *(roadmap)*.
- Unknown tags/props must be ignored gracefully by clients, never fatal.

## 4. Scripting (Tok subset, `.tok`)

```tok
state count: i64 = 0;
state items: [str] = ["first item"];

fn inc() { count += 1; }
fn add() {
    if input.new_item != "" {
        items.append(input.new_item);
    }
}
```

- `state name: type = literal;` declares session state. Types are Tok types
  (`i64`, `f64`, `str`, `bool`, `[T]`).
- `fn name() { ... }` declares an event handler. Statements: assignment,
  `+=`/`-=`, `list.append(x)`, `if`/`else`. Expressions: arithmetic,
  comparison, `&&`/`||`, `len()`, state names, `input.<id>` for form values.
- **Capability sandbox by construction:** no imports, no I/O, no network, no
  filesystem, no unbounded loops in v0. A handler can only mutate its own
  state. Anything richer (fetching another `.tok` site, storage, timers) is
  an explicit capability the client grants per site *(roadmap)* — the
  opposite of JavaScript's ambient authority.
- v0 executes handlers server-side per session. Client-side execution of the
  same subset (compiled Tok, sandboxed) is *(roadmap)* and changes nothing
  on the wire: EVENT/DIFF already abstracts where state lives.

## 5. Server and client

- Server: holds markup + script, one session state per connection, renders
  the tree, answers EVENT with DIFF. A production server is a single static
  Tok/Rust binary; v0 is a Python reference implementation.
- Client: resolves the name (enforcing the `.xxx` gate), connects, renders
  the retained tree, sends EVENTs, applies DIFFs. In Pluto, HyperTok is a
  second, small engine beside the HTML engine, sharing shell and GPU paint —
  it does not make Pluto heavy, because the heavy part of a browser is
  HTML/CSS/JS compatibility, which HyperTok does not carry.
- Peer caching of signed static trees (the good idea from ZeroNet, without
  its UX/speed problems) is *(roadmap)*: content is signed, so any peer can
  serve it and the client still verifies.

## 6. Bridge to the old web

Adoption needs a bridge, not a flag day: an HTML→HyperTok converter renders
old-web articles/pages as component trees (the gist-browser work is exactly
this), and HyperTok pages can link out. People come for faster, lighter,
safer — not for protocol purity.

## 7. Security model summary

- Signed registry records; fail closed on mismatch.
- `.xxx` age gate enforced at resolution, by the client.
- Scripting has no ambient authority; capabilities are granted per site.
- No cookies, no third-party requests by default: a page cannot silently
  phone home to trackers because there is no mechanism to load remote
  subresources without a declared capability.
- TLS transport and public-key signatures are required before any real
  deployment; v0 is a local prototype and must not be exposed as-is.

## 8. Versioning

Frame version byte + unknown-tag/unknown-prop tolerance. Breaking changes
bump the version; servers and clients negotiate via HELLO.
