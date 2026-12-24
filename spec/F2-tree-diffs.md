# HyperTok F2 — Component Tree Encoding and Diffs

Status: **FROZEN for M0** (2026-12-24). Lane A. Depends on
[F0](F0-terminology-threat.md) and [F1](F1-wire.md) (canonical primitives,
limits, errors). Vectors: `../conformance/vectors_f1_f2.json`.

F2 owns the bytes of TREE and DIFF payloads and the rules for applying a
diff. It does not own what tags/props *mean* (F3 markup/components), how
handlers mutate state (F4), or how a tree is painted (F7). A conforming
codec can round-trip a tree it does not understand; that is the point.

**Freeze decision:** node and diff encodings are the prototype's actual
bytes (`enc_node`/`enc_ops`), including diff op *names* as strings.
Plan A's numeric op codes are a v2 RFC (§7). F2 adds strictness only:
canonical checks, id uniqueness, limits, atomic/sequenced apply.

## 1. Node model

A node is `{tag, id, props, text, children}`:

- `tag`: component kind, §3. Non-empty.
- `id`: string, possibly empty. Non-empty ids are unique within the
  tree (§4) and address the node for diffs. Ids are stable addresses,
  not presentation; servers SHOULD keep an id on the same logical node
  across renders so diffs stay small.
- `props`: map of identifier → typed value (F1 §3.3). Meaning is F3's;
  F2 only requires canonical form and preservation.
- `text`: string or null. No other type is valid in the text slot.
- `children`: ordered list of nodes. Order is meaning (layout, reading
  order); codecs MUST NOT reorder.

The root of a TREE payload is one node, exactly consuming the payload
(F1 §2 trailing-bytes rule). By convention the root tag is `page`
(F3); F2 does not enforce it — a codec MUST accept any tag at the root.

## 2. Node encoding

```
node     = tag-id [tag-name] id props text children
tag-id   = varint                       ; §3
tag-name = string                       ; only if tag-id == 255
id       = string                       ; ≤128 B, identifier rules F1 §3.2
props    = varint count ‖ (key string ‖ typed value)*   ; count ≤64,
                                          keys ≤64 B, strictly ascending
text     = typed value                  ; MUST be tag 4 (string) or 0 (null),
                                          string ≤256 KiB
children = varint count ‖ node*         ; count ≤1,000
```

- All varints/strings/values canonical per F1 §3. Prop keys strictly
  ascending by UTF-8 bytes, duplicates `malformed` (F1 §3.4).
- Text encoded as any other value tag (int, bool, list, …) is
  `malformed`, even though the slot is a typed value. Encoders MUST
  emit null for "no text", never an empty-string substitute — `""` and
  null are distinct and round-trip distinctly.
- Depth: root is depth 1; depth >64 is `too_large`. Total nodes in one
  tree >10,000 is `too_large`. Both MUST be enforced during decode
  (count as you go), not after building an unbounded structure.
  Recursive decoders MUST bound recursion by the depth limit, not by
  stack size — a 10,000-deep tree is a negative vector, not a crash.
- Re-encoding a decoded tree MUST reproduce the identical bytes
  (canonical form is a fixed point), including unknown tags/props (§3).
  This is what lets peers/mirrors hash and re-serve trees (F5).

## 3. Tag registry and unknown tags (allocator: Lane A)

Tag ids are append-only, never reused or reordered:

| Id | Tag | Id | Tag |
|---:|---|---:|---|
| 0 | `page` | 6 | `input` |
| 1 | `column` | 7 | `list` |
| 2 | `row` | 8 | `item` |
| 3 | `heading` | 9 | `image` |
| 4 | `text` | 10 | `link` |
| 5 | `button` | 11 | `spacer` |
| 12–254 | future allocations (F3 requests from Lane A) | 255 | escape: tag name follows as string |

Unknown-tag tolerance — the encoding is self-delimiting (id, props,
text, children all have lengths/counts), so an old client can always
decode the *structure* of a node whose tag it doesn't know:

- **Tag id 12–254** (allocated after the receiver shipped): decode
  structurally, preserve the numeric id, re-encode it identically.
  Rendering is F7's placeholder rule; the node, its props, and its
  children MUST NOT be dropped from the tree model, and diffs may
  address it by id like any node. (The prototype misparses these ids
  as the 255 escape — known non-conformance, F1 §9.6, with a vector.)
- **Tag id 255 + name**: name is an identifier string, 1–64 bytes,
  non-empty. This is how unallocated/experimental components travel.
  Preserve the name exactly; render as placeholder. A 255 escape naming
  a *known* tag (e.g. `"button"`) is non-canonical — encoders MUST use
  the numeric id; decoders MUST reject it as `malformed`, so one tag
  has exactly one encoding.
- Unknown **props** on known or unknown tags: preserve, ignore
  semantically, re-encode identically. Prop *values* still must be
  valid v1 typed values (F1 §3.3) — an unknown prop cannot smuggle an
  unknown value tag past the decoder.
- A receiver MUST NOT reject a tree solely for unknown tags/props, and
  MUST NOT execute behaviour (handlers, links, loads) from a node whose
  tag it doesn't understand. Placeholder, never guess.

## 4. Node-id rules

- Non-empty ids MUST be unique within a tree, including across
  unknown-tag subtrees. Duplicate id = `malformed`, whole TREE/DIFF
  rejected. (Prototype accepts duplicates; `find_node` then returns the
  first — ambiguous addressing is exactly what this rule removes.)
- Empty id means unaddressable: diffs MUST NOT target it, and structural
  change to unaddressable nodes travels as `replace_children` on the
  nearest addressable ancestor or `replace_root` (§5).
- Ids are case-sensitive, compared byte-exact. No path syntax, no
  namespacing convention is frozen here; F3 may recommend, not require.

## 5. Diffs

### 5.1 Encoding

DIFF payload: `varint op-count ‖ op*`, op-count ≤10,000. Zero ops is
valid and means "nothing changed" — it is still the required answer to
a successful EVENT (F1 §6.4). Each op:

```
op = op-name string ‖ target-id string ‖ op-payload
```

| Op name | Target | Payload | Effect |
|---|---|---|---|
| `set_text` | node id, non-empty | typed value: string or null | replace node's text |
| `set_prop` | node id, non-empty | typed value: list of exactly `[key string, value]` | set one prop |
| `replace_children` | node id, non-empty | varint count ‖ node* (≤1,000) | replace node's children wholesale |
| `replace_root` | `""` (MUST be empty) | one node | replace the whole tree |

- Op names are the registry; new ops are allocated by Lane A,
  append-only, never renamed. (Numeric op codes: v2 RFC, §7.)
- `set_prop` payload list length ≠2, or first element not an identifier
  string ≤64 B, is `malformed`. Setting a prop to null sets it to null;
  v1 has **no prop-deletion op** — a server that must remove a prop
  uses `replace_children`/`replace_root` until an RFC allocates
  `remove_prop` (§7). Clients MUST NOT treat null as deletion.
- `replace_children`/`replace_root` subtrees obey all of §2–§4
  (canonical, limits, id uniqueness *within the resulting tree*, §5.3).
- Ops are applied **in order**; a later op may target a node created by
  an earlier op in the same diff. Servers SHOULD emit ops in an order
  that keeps every intermediate target resolvable, and SHOULD prefer
  the smallest sufficient op (`set_text` over `replace_children` over
  `replace_root`) — the 31 B counter diff is the reference point, and
  the click-path budget is <48 B on the wire (F0 §3.1).

### 5.2 Sequencing

There is no sequence number in v1, by design: TCP order + F1 §6's
one-outstanding-request rule make DIFF order unambiguous. Therefore:

- A DIFF is meaningful only as the answer to the outstanding EVENT,
  against the tree the client currently holds. Unsolicited DIFF is
  `malformed` (F1 §6.3).
- A client MUST NOT pipeline EVENTs; a server MUST answer EVENTs in
  arrival order, one DIFF (or ERROR) each. The *n*-th DIFF applies to
  the tree produced by the *(n−1)*-th — there is no other legal base.
- If a DIFF fails to apply (§5.3), client and server trees have
  diverged. The client MUST NOT guess, skip ops, or apply a prefix.
  Recovery is resync: discard the diff, send GET, replace the tree
  wholesale from the answering TREE. Servers MUST always honour a
  resync GET mid-session.
- Server-push (unsolicited updates, subscriptions) is not v1; it needs
  sequence numbers or request ids — RFC (§7), riding F1 R-F1-1.

### 5.3 Atomicity

Applying a diff is all-or-nothing:

1. Decode the whole payload canonically (F1 §3, §5.1). Any grammar,
   canonical, or limit violation rejects the entire diff before any
   mutation: `malformed`/`too_large`, stream-fatal per F1 §5.2.
2. Validate against a copy (or equivalent undo log): every target id
   resolves at its point in the sequence, every resulting tree obeys
   §4 id uniqueness and §2 limits. A target that doesn't resolve is
   `unknown_node`; a result that violates tree invariants is
   `diff_conflict`. Both are semantic errors (F1 §5.2): connection
   stays open, client tree is byte-identical to before the diff, and
   the client resyncs via GET (§5.2) before sending further EVENTs.
3. Only then commit: swap in the new tree as one step. Renderers see
   the old tree or the new tree, never an intermediate.
4. **Diff equivalence** (the property tests must prove): for any old/new
   tree pair a server diffs, `apply(old, diff(old,new))` equals `new`
   exactly — tags, ids, props, text, child order. A server whose diff
   doesn't satisfy this has a bug the client will surface as
   `diff_conflict` or visible divergence; `replace_root` is always a
   correct, if fat, fallback.

The prototype's `apply_ops` mutates in place and silently skips unknown
ids — known non-conformance (F1 §9.8). Silent skip is the one behaviour
this section exists to forbid: a skipped op is silent desync.

### 5.4 Unknown ops

An op name outside the §5.1 registry cannot be skipped — its payload
shape is unknown, so the rest of the payload cannot even be parsed.
The whole diff is rejected atomically (§5.3 step 1 class), the client
reports `diff_conflict` (detail naming the op), keeps its old tree,
and resyncs via GET. Connection stays open: the byte stream is intact,
only the semantics are newer than the client. This makes new ops a
deliberate compatibility decision (old clients resync-loop on every
EVENT that emits one), so op allocation requires an RFC showing the
op can't be expressed with existing ops, plus a server rule for when
it may be emitted. Same fail-closed-but-recoverable pattern as unknown
value tags, minus the close.

## 6. Worked reference points (measured, prototype)

- Counter initial tree: 257 B node encoding (golden vector
  `tree-counter`).
- Counter click: EVENT payload 4 B (`inc`, 0 inputs); answering DIFF
  frame 31 B total on the wire — one `set_text` op. Budget: <48 B.
- List add: `replace_children` on `#items` — structural change stays
  inside the addressed subtree, never a whole-tree resend.

## 7. Open RFCs (not v1)

- **R-F2-1 Numeric op codes** (plan A: `set_text=1, set_prop=2,
  replace_children=3, replace_root=4`): saves ~7–15 B/op; rides the
  F1 version bump (R-F1-1). Op-name strings stay the v1 registry.
- **R-F2-2 `remove_prop` / `insert_child` / `remove_child` ops**:
  finer structural edits than `replace_children`; each must pass the
  §5.4 compatibility bar. Measure against real bridge trees (F8)
  before allocating.
- **R-F2-3 Diff sequence/base-hash field**: explicit base identification
  for server-push and multi-request concurrency; only with R-F1-1.
- **R-F2-4 Tag allocations 12+**: F3 component set (card/badge and
  friends are Erin's cut); allocation is Lane A's, semantics F3's.
- **R-F2-5 Keyed child reconciliation**: stable keys for list items so
  reorders diff as moves, not replacements. Needs F3/F4 input on where
  keys come from; ids already cover the addressed-node case.

## 8. Conformance checklist (F2)

Golden trees/diffs byte-exact and re-encode identically; unknown tag
(id and escape) and unknown prop round-trip preserved; duplicate ids,
unsorted/duplicate props, non-string text, depth/node/children/props
limits at limit and limit+1; every op applied and diff-equivalence
property-tested; unknown op and unknown target reject atomically with
the old tree intact; zero-op diff accepted; resync-after-conflict
exercised end-to-end.
