# HyperTok Conformance Runner

Stdlib-only runner for the vector files in this directory
(`runner.py`, M1 lane C). Licence: GPL-3.0-or-later. It validates the
three vector schemas and executes every case that maps clearly onto
the Python reference (`hypertok.py` at the repo root), importing only
its public functions. Proposed/roadmap cases are executed where a
mapping exists so the report shows whether they *would* pass, but
they are bucketed as `proposed` and **never counted as passes**.

## Commands

Run all at once in one terminal, from anywhere:

```
cd ~/workspace/hypertok && python3 conformance/runner.py
```

Full per-id human report (default lists failures, skips, and
proposed-would-fail; `--verbose` lists every id with its reason):

```
cd ~/workspace/hypertok && python3 conformance/runner.py --verbose
```

Machine-readable report (per-id outcome/reason, counts by file,
status, and outcome, validation errors, exit code):

```
cd ~/workspace/hypertok && python3 conformance/runner.py --json
```

One vector file only, strict mode (active skips also fail), or
without executing proposed/roadmap cases:

```
cd ~/workspace/hypertok && python3 conformance/runner.py conformance/vectors_f1_f2.json
cd ~/workspace/hypertok && python3 conformance/runner.py --strict
cd ~/workspace/hypertok && python3 conformance/runner.py --no-proposed-exec
```

Runner's own tests (temp vector files against a stub reference, plus
an integration test over the real vector files):

```
cd ~/workspace/hypertok && python3 -m unittest tests.test_conformance -v
```

## Exit codes

- `0` — no active/implemented failure, no validation errors.
- `1` — at least one active/implemented case failed (or, with
  `--strict`, an active case was skipped for lack of a mapping).
- `2` — validation errors (bad JSON/schema, duplicate ids, declared
  `counts` disagreeing with the file) or no vector files found.

Proposed/roadmap outcomes never affect the exit code.

## Outcome buckets

| Bucket | Meaning |
|---|---|
| `pass` | active/implemented, executed, matched expectation |
| `fail` | active/implemented, executed, did not match (or schema-invalid) |
| `proposed` | proposed/roadmap; `would_pass` true/false when executed, `null` when no mapping exists |
| `skipped` | active/implemented with no executable mapping; reason always stated |
| `retired` | retired case, not executed |

## What gets executed, per schema

- **`vectors_f1_f2.json`** (sections `golden`/`tolerance`/`negative`):
  hex bytes decoded with `dec_varint`/`dec_value`/`dec_node`/
  `dec_ops`/`read_frame` (EVENT payloads via `dec_str`/`dec_varint`/
  `dec_value`), compared against `decoded`, and re-encoded
  byte-exact for golden cases. Negative cases must be rejected;
  acceptance includes trailing bytes a decoder leaves unconsumed.
  Diff negatives with `base_tree_hex` are applied to that tree and
  mutation is reported. When a rejection carries a symbolic
  `.code` (e.g. `ProtocolError`), it is checked against
  `expected_error`; otherwise the detail says the code was not
  verified. The counter DIFF frame's `<48` budget is checked.
- **`vectors_f3_f4.json`** (`parse`/`render`/`handler`/`check`):
  `parse_markup` tree comparison, `render_tree` against `state` or
  the script's initial state, `Script` handler runs in event order
  (final state / `error_contains` / `error_code` compared; event
  `repeat` above 10000 is refused by a runner guard, not executed),
  and `check` cases via `Site(source, script)` site-load
  cross-checks, filling a neutral default for whichever side the
  case does not pin.
- **`vectors_f6_f8.json`** (`negative`/`semantic`/`budget`, prose
  `given`/`when`/`expect`): only the counter-click DIFF budget
  (`diff_frame_bytes_lt`, measured by rendering the counter example,
  running `inc`, diffing, and framing) maps onto the reference.
  Permission/theme/bridge/gate behaviour has no executable mapping
  here, so those cases report `proposed` (or `skipped` if ever
  marked active) with that reason — never a silent pass.

## Validation

Per file: recognised schema, declared `counts` match the cases.
Per case: unique id (across all files run together), `status` in
`active|implemented|proposed|roadmap|retired`, `kind` in
`golden|negative|semantic|budget|parse|render|handler|check`,
non-empty `spec`, plus kind-specific required fields (lowercase
even-length `hex`, `decoded` on golden, `expected_error`/
`expected_code`/`connection` on wire negatives, `source`/`script`/
`events`/`expect` on markup cases, `given`/`when`/`expect` on
semantic cases).

## Known mapping limits (stated in per-id reasons, not hidden)

- Codec level only for frames: session-layer rejections (HELLO
  banner, non-empty GET/PING, allocated-but-wrong-role types) and
  the private EVENT-payload decoder's sortedness/duplicate/
  empty-handler checks are not exercised through public functions,
  so those proposed negatives report would-fail at codec level even
  where the session layer would refuse them.
- Numeric error codes (`expected_code`) and connection fate
  (`close`/`stay-open`) are not exposed by the reference codec;
  symbolic error names are verified when the exception carries
  `.code`, and the reason says so either way.
- If `hypertok.py` is mid-hardening and a public function is
  missing or the module fails to import, affected cases report
  `skipped`/`proposed` with that reason instead of crashing.
