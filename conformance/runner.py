#!/usr/bin/env python3
"""HyperTok conformance runner (M1 lane C). Stdlib only, GPL-3.0-or-later.

Validates the three vector-file schemas in this directory and executes
every case that maps clearly onto the Python reference (``hypertok.py``
at the repo root), importing only its public functions:

  vectors_f1_f2.json  sections golden/tolerance/negative, hex wire bytes
  vectors_f3_f4.json  cases kind parse/render/handler/check,
                      status implemented/roadmap
  vectors_f6_f8.json  cases kind negative/semantic/budget,
                      status active/proposed (prose given/when/expect)

Outcome buckets -- proposed/roadmap cases are NEVER counted as passes:

  pass      active/implemented case executed and matched its expectation
  fail      active/implemented case executed and did not match
            (or failed schema validation)
  proposed  proposed/roadmap case; executed where a mapping exists so
            the report shows would_pass true/false, but bucketed apart
  skipped   active case with no executable mapping in the reference
            (reason always stated; --strict makes this exit nonzero)
  retired   retired case, not executed

Exit status: 0 when no active case failed and no validation errors;
1 on active failures (or active skips under --strict); 2 on validation
errors / unreadable files. See RUNNER.md for full commands.
"""
import argparse
import copy
import importlib.util
import json
import re
import sys
from collections import Counter
from pathlib import Path

ACTIVE_STATUSES = {"active", "implemented"}
PROPOSED_STATUSES = {"proposed", "roadmap"}
ALL_STATUSES = ACTIVE_STATUSES | PROPOSED_STATUSES | {"retired"}
ALL_KINDS = {"golden", "negative", "semantic", "budget",
             "parse", "render", "handler", "check"}
HEX_RE = re.compile(r"^(?:[0-9a-f]{2})*$")
MAX_EVENT_REPEAT = 10000  # guard: never run a vector that loops unboundedly


class Skip(Exception):
    """Case cannot be executed against the reference; reason is reported."""


# ------------------------------------------------------------------ reference
_ref_cache = {}


def load_reference(root):
    """Import hypertok.py from *root* by path; return (module, error)."""
    root = Path(root).resolve()
    if root in _ref_cache:
        return _ref_cache[root]
    path = root / "hypertok.py"
    if not path.is_file():
        result = (None, f"reference not found: {path}")
    else:
        try:
            spec = importlib.util.spec_from_file_location(
                f"hypertok_ref_{abs(hash(str(root)))}", path)
            module = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(module)
            result = (module, None)
        except Exception as exc:  # reference mid-hardening: report, don't die
            result = (None, f"reference import failed: {type(exc).__name__}: {exc}")
    _ref_cache[root] = result
    return result


class Ref:
    """Public-function-only access to the reference; missing = Skip."""

    def __init__(self, module, error):
        self.module, self.error = module, error

    def get(self, name):
        if self.module is None:
            raise Skip(self.error or "reference unavailable")
        fn = getattr(self.module, name, None)
        if fn is None or name.startswith("_"):
            raise Skip(f"reference has no public {name}()")
        return fn


class FakeSock:
    """Socket stand-in feeding fixed bytes to read_frame()."""

    def __init__(self, data):
        self.data, self.pos = data, 0

    def recv(self, n):
        chunk = self.data[self.pos:self.pos + n]
        self.pos += len(chunk)
        return chunk

    @property
    def remaining(self):
        return len(self.data) - self.pos


# ------------------------------------------------------------------ equality
def values_equal(actual, expected):
    """Type-aware equality: bool is not int; int/float compare by value."""
    if isinstance(actual, bool) or isinstance(expected, bool):
        return type(actual) is type(expected) and actual == expected
    if isinstance(actual, (int, float)) and isinstance(expected, (int, float)):
        return actual == expected
    if isinstance(actual, list) and isinstance(expected, list):
        return len(actual) == len(expected) and all(
            values_equal(a, e) for a, e in zip(actual, expected))
    if isinstance(actual, dict) and isinstance(expected, dict):
        return actual.keys() == expected.keys() and all(
            values_equal(actual[k], expected[k]) for k in expected)
    return type(actual) is type(expected) and actual == expected


def project_tree(actual, expected):
    """Project an actual node onto the keys the vector pins, recursively."""
    if not isinstance(actual, dict) or not isinstance(expected, dict):
        return actual
    out = {}
    for key, exp in expected.items():
        if key == "children" and isinstance(exp, list):
            kids = actual.get("children", [])
            out[key] = [project_tree(kids[i], exp[i]) if i < len(kids) else None
                        for i in range(max(len(kids), len(exp)))]
        else:
            out[key] = actual.get(key)
    return out


def short(value, limit=220):
    text = repr(value)
    return text if len(text) <= limit else text[:limit] + "..."


# ------------------------------------------------------------------ validation
def _is_int(v):
    return isinstance(v, int) and not isinstance(v, bool)


def validate_case(case, schema):
    """Return a list of schema-ish problems for one normalised case."""
    problems = []
    cid = case.get("id")
    if not isinstance(cid, str) or not cid:
        problems.append("id missing or not a non-empty string")
    if case.get("status") not in ALL_STATUSES:
        problems.append(f"status {case.get('status')!r} not in {sorted(ALL_STATUSES)}")
    if case.get("kind") not in ALL_KINDS:
        problems.append(f"kind {case.get('kind')!r} not in {sorted(ALL_KINDS)}")
    if not isinstance(case.get("spec"), str) or not case.get("spec"):
        problems.append("spec missing or not a non-empty string")
    kind = case.get("kind")
    if schema == "wire":
        hexv = case.get("hex")
        if not isinstance(hexv, str) or not HEX_RE.match(hexv):
            problems.append("hex missing or not lowercase even-length hex")
        if case.get("_section") in ("golden", "tolerance") and "decoded" not in case:
            problems.append("golden/tolerance case missing decoded")
        if kind == "negative":
            if not isinstance(case.get("expected_error"), str) or not case.get("expected_error"):
                problems.append("negative case missing expected_error")
            if not _is_int(case.get("expected_code")):
                problems.append("negative case missing integer expected_code")
            if case.get("connection") not in ("close", "stay-open"):
                problems.append("negative case connection must be close|stay-open")
            base = case.get("base_tree_hex")
            if base is not None and (not isinstance(base, str) or not HEX_RE.match(base)):
                problems.append("base_tree_hex is not lowercase even-length hex")
    elif schema == "markup":
        if not isinstance(case.get("expect"), dict) or not case.get("expect"):
            problems.append("expect missing or not a non-empty object")
        if kind in ("parse", "render") and not isinstance(case.get("source"), str):
            problems.append(f"{kind} case missing source string")
        if kind == "handler":
            if not isinstance(case.get("script"), str):
                problems.append("handler case missing script string")
            events = case.get("events")
            if not isinstance(events, list) or not all(
                    isinstance(e, dict) and isinstance(e.get("handler"), str)
                    for e in events):
                problems.append("handler case events must be [{handler: str, ...}]")
    elif schema == "semantic":
        if "given" not in case:
            problems.append("semantic case missing given")
        if not isinstance(case.get("when"), str) or not case.get("when"):
            problems.append("semantic case missing when string")
        if not isinstance(case.get("expect"), dict) or not case.get("expect"):
            problems.append("expect missing or not a non-empty object")
    return problems


def normalise(data):
    """Detect schema; return (schema, cases, file_problems, meta).

    Each case gains ``_section`` (wire section or kind)."""
    if not isinstance(data, dict):
        return None, [], ["top level is not a JSON object"], {}
    meta = {k: data[k] for k in ("vector_set", "name", "version") if k in data}
    if any(isinstance(data.get(s), list) for s in ("golden", "tolerance", "negative")):
        cases, problems = [], []
        for section in ("golden", "tolerance", "negative"):
            entries = data.get(section, [])
            if not isinstance(entries, list):
                problems.append(f"section {section} is not a list")
                continue
            for entry in entries:
                if isinstance(entry, dict):
                    cases.append({**entry, "_section": section})
                else:
                    problems.append(f"section {section} has a non-object case")
        return "wire", cases, problems, meta
    if isinstance(data.get("cases"), list):
        cases = [{**c, "_section": c.get("kind")} if isinstance(c, dict) else c
                 for c in data["cases"]]
        kinds = {c.get("kind") for c in cases if isinstance(c, dict)}
        schema = "markup" if kinds & {"parse", "render", "handler", "check"} else "semantic"
        return schema, cases, [], meta
    return None, [], ["unrecognised schema: no golden/tolerance/negative "
                       "sections and no cases list"], meta


def check_counts(data, cases):
    """Verify a declared counts block against the actual cases, if present."""
    declared = data.get("counts") if isinstance(data, dict) else None
    if not isinstance(declared, dict):
        return []
    actual = Counter()
    actual["total"] = len(cases)
    for case in cases:
        # Declared counts key on section (wire) and status; kind would
        # collide with section names (tolerance cases are kind=golden).
        actual[case.get("_section")] += 1
        actual[case.get("status")] += 1
    return [f"counts.{key} declares {value} but file has {actual.get(key, 0)}"
            for key, value in declared.items()
            if _is_int(value) and actual.get(key, 0) != value]


# ------------------------------------------------------------------ wire cases
def wire_target(case):
    """What the hex bytes are, from the case's `when` text."""
    when = str(case.get("when", ""))
    for target in ("varint", "value", "node", "diff", "event-payload", "frame"):
        if f"decode {target}" in when:
            return target
    return None


def decode_event_payload(ref, data):
    dec_event = getattr(ref.module, "dec_event", None)
    if dec_event is not None:
        handler, inputs = dec_event(data)
        return handler, inputs, len(data)
    dec_str, dec_varint, dec_value = ref.get("dec_str"), ref.get("dec_varint"), ref.get("dec_value")
    handler, pos = dec_str(data, 0)
    count, pos = dec_varint(data, pos)
    inputs = {}
    for _ in range(count):
        key, pos = dec_str(data, pos)
        inputs[key], pos = dec_value(data, pos)
    return handler, inputs, pos


def encode_event_payload(ref, handler, inputs):
    enc_str, enc_varint, enc_value = ref.get("enc_str"), ref.get("enc_varint"), ref.get("enc_value")
    out = enc_str(handler) + enc_varint(len(inputs))
    for key in sorted(inputs):
        out += enc_str(key) + enc_value(inputs[key])
    return out


def exec_wire_golden(ref, case, data):
    """Decode, compare against `decoded`, re-encode byte-exact. -> (ok, detail)"""
    target, decoded = wire_target(case), case.get("decoded")
    if target is None:
        raise Skip(f"no decoder mapping for when={case.get('when')!r}")
    if target == "varint":
        value, pos = ref.get("dec_varint")(data, 0)
        ok = pos == len(data) and values_equal(value, decoded) \
            and ref.get("enc_varint")(value) == data
        return ok, f"decoded {value!r}, consumed {pos}/{len(data)}"
    if target == "value":
        value, pos = ref.get("dec_value")(data, 0)
        expected = decoded
        if isinstance(expected, str) and isinstance(value, int):
            try:
                expected = int(expected)  # i64 bounds are strings in JSON
            except ValueError:
                pass
        ok = pos == len(data) and values_equal(value, expected) \
            and ref.get("enc_value")(value) == data
        return ok, f"decoded {short(value)}, consumed {pos}/{len(data)}"
    if target == "node":
        node, pos = ref.get("dec_node")(data, 0)
        checks = [pos == len(data), ref.get("enc_node")(node) == data]
        if isinstance(decoded, dict) and "tag" in decoded:
            checks.append(values_equal(project_tree(node, decoded), decoded))
        elif isinstance(decoded, dict):
            if "root_tag" in decoded:
                checks.append(node.get("tag") == decoded["root_tag"])
            if "bytes" in decoded:
                checks.append(len(data) == decoded["bytes"])
            if "tag_id" in decoded:  # tolerance: future tag id preserved
                checks.append(node.get("tag_id") == decoded["tag_id"]
                              and node.get("id") == decoded.get("id")
                              and node.get("text") == decoded.get("text"))
        return all(checks), f"decoded tag={node.get('tag')!r} id={node.get('id')!r}, consumed {pos}/{len(data)}"
    if target == "diff":
        ops, pos = ref.get("dec_ops")(data, 0)
        summary = [{"op": op, "id": nid} for op, nid, _ in ops]
        ok = pos == len(data) and ref.get("enc_ops")(ops) == data \
            and values_equal(summary, decoded)
        return ok, f"decoded ops {short(summary)}, consumed {pos}/{len(data)}"
    if target == "event-payload":
        handler, inputs, pos = decode_event_payload(ref, data)
        ok = pos == len(data) and values_equal(
            {"handler": handler, "inputs": inputs}, decoded) \
            and encode_event_payload(ref, handler, inputs) == data
        return ok, f"decoded handler={handler!r} inputs={short(inputs)}, consumed {pos}/{len(data)}"
    # frame
    sock = FakeSock(data)
    frame = ref.get("read_frame")(sock)
    if frame is None:
        # Experimental-frame tolerance: read_frame skips the frame and
        # keeps reading; hitting clean close with every byte consumed
        # is exactly "ignore, stay open, no reply" at the codec level.
        if isinstance(decoded, dict) and decoded.get("action") == "ignore" \
                and data and sock.remaining == 0:
            return True, (f"experimental frame type={decoded.get('type')} "
                          "skipped/ignored by read_frame, all bytes consumed, "
                          "connection stayed open to clean close")
        return False, "read_frame returned None (clean close) for golden frame"
    ftype, payload, total = frame
    checks = [total == len(data), sock.remaining == 0,
              ref.get("enc_frame")(ftype, payload) == data]
    detail = f"frame type={ftype} payload={len(payload)}B total={total}B"
    if isinstance(decoded, dict):
        if "type" in decoded:
            checks.append(ftype == decoded["type"])
        if "name" in decoded:
            names = getattr(ref.module, "FRAME_NAMES", {}) or {}
            checks.append(names.get(ftype) == decoded["name"])
        if "bytes" in decoded:
            checks.append(len(data) == decoded["bytes"])
        if "payload_bytes" in decoded:
            checks.append(len(payload) == decoded["payload_bytes"])
        if decoded.get("budget") == "<48":
            checks.append(len(data) < 48)
            detail += f", budget <48B: {len(data)}B"
        if "payload" in decoded:
            if decoded["payload"] == "":
                checks.append(payload == b"")
            else:
                text, pos = ref.get("dec_str")(payload, 0)
                checks.append(pos == len(payload) and text == decoded["payload"])
        if "handler" in decoded:
            handler, _inputs, pos = decode_event_payload(ref, payload)
            checks.append(pos == len(payload) and handler == decoded["handler"])
        if "error" in decoded:  # ERROR payload is "<error_name>: <detail>"
            text, pos = ref.get("dec_str")(payload, 0)
            checks.append(pos == len(payload)
                          and text.split(":", 1)[0].strip() == decoded["error"])
            detail += f", error payload {short(text, 80)} (code {decoded.get('code')} not exposed by reference)"
        if "action" in decoded:
            checks.append(False)
            detail += (f"; action {decoded['action']!r} is server behaviour, "
                       "codec alone accepts the frame")
    return all(checks), detail


def exec_wire_negative(ref, case, data):
    """Reference must reject. Acceptance -- including trailing bytes the
    decoder leaves unconsumed -- is a failure. -> (ok, detail)"""
    target = wire_target(case)
    if target is None:
        raise Skip(f"no decoder mapping for when={case.get('when')!r}")
    expected = f"{case.get('expected_error')} ({case.get('expected_code')}), connection {case.get('connection')}"
    try:
        if target == "varint":
            value, pos = ref.get("dec_varint")(data, 0)
            accepted = f"accepted {value!r}, consumed {pos}/{len(data)}"
            rejected = pos != len(data)
        elif target == "value":
            value, pos = ref.get("dec_value")(data, 0)
            accepted = f"accepted {short(value)}, consumed {pos}/{len(data)}"
            rejected = pos != len(data)
        elif target == "node":
            node, pos = ref.get("dec_node")(data, 0)
            accepted = f"accepted tag={node.get('tag')!r}, consumed {pos}/{len(data)}"
            rejected = pos != len(data)
        elif target == "diff":
            ops, pos = ref.get("dec_ops")(data, 0)
            accepted = f"accepted ops {short([(o, i) for o, i, _ in ops])}, consumed {pos}/{len(data)}"
            rejected = pos != len(data)
            if not rejected and case.get("base_tree_hex"):
                base, _ = ref.get("dec_node")(bytes.fromhex(case["base_tree_hex"]), 0)
                before = copy.deepcopy(base)
                ref.get("apply_ops")(base, ops)
                accepted += "; applied to base tree, tree " + (
                    "unchanged" if base == before else "MUTATED")
        elif target == "event-payload":
            handler, inputs, pos = decode_event_payload(ref, data)
            accepted = f"accepted handler={handler!r} inputs={short(inputs)}, consumed {pos}/{len(data)}"
            rejected = pos != len(data)
        else:  # frame; also structurally decode TREE/DIFF/EVENT payloads
            sock = FakeSock(data)
            frame = ref.get("read_frame")(sock)
            if frame is None:
                return False, f"expected reject {expected}; read_frame returned None"
            ftype, payload, total = frame
            accepted = f"accepted frame type={ftype} payload={len(payload)}B"
            rejected = sock.remaining != 0
            if rejected:
                accepted += f", {sock.remaining} trailing byte(s) after frame"
            else:
                names = getattr(ref.module, "FRAME_NAMES", {}) or {}
                payload_pos = None
                if names.get(ftype) == "TREE":
                    _node, payload_pos = ref.get("dec_node")(payload, 0)
                elif names.get(ftype) == "DIFF":
                    _ops, payload_pos = ref.get("dec_ops")(payload, 0)
                elif names.get(ftype) == "EVENT":
                    _h, _i, payload_pos = decode_event_payload(ref, payload)
                if payload_pos is not None and payload_pos != len(payload):
                    rejected = True
                    accepted += f", payload consumed {payload_pos}/{len(payload)} (trailing bytes)"
    except Skip:
        raise
    except Exception as exc:
        code = getattr(exc, "code", None)
        if isinstance(code, str):
            ok = code == case.get("expected_error")
            detail = (f"rejected with {type(exc).__name__} code={code}: {exc}; "
                      f"expected {expected}")
        else:
            ok = True
            detail = (f"rejected with {type(exc).__name__}: {exc}; expected {expected} "
                      "(error name/code not exposed by reference, not verified)")
        if case.get("base_tree_hex"):
            detail += "; base tree untouched (decode/apply raised)"
        return ok, detail
    # No exception: rejected only if bytes were left unconsumed -- but that
    # is the runner noticing trailing bytes, i.e. the reference accepted.
    note = ""
    if target == "event-payload":
        note = (" (no public EVENT-payload decoder in reference; decoded "
                "manually via dec_str/dec_varint/dec_value, so sortedness/"
                "duplicate/empty-handler checks in any private/session "
                "decoder are not exercised)")
    elif target == "frame":
        note = " (codec level only; session-layer rejection not exercised)"
    return False, f"expected reject {expected}; reference {accepted}{note}"


# ------------------------------------------------------------------ markup/script
def exec_markup(ref, case):
    """parse/render/handler against parse_markup/render_tree/Script."""
    kind, expect = case.get("kind"), case.get("expect", {})
    if kind == "check":
        # Site load runs the authoring/site cross-checks (how_to_run:
        # "run authoring checker / site load cross-checks"). Neutral
        # defaults fill whichever side the case does not pin.
        source = case.get("source") or "page {}"
        script_src = case.get("script") or "state _conformance: i64 = 0;"
        try:
            ref.get("Site")(source, script_src)
        except Skip:
            raise
        except Exception as exc:
            code = getattr(exc, "code", None)
            if expect.get("error_code") is None:
                return False, f"expected valid site load; raised {type(exc).__name__}: {exc}"
            if isinstance(code, str):
                return code == expect["error_code"], \
                    f"site load raised code={code}: {exc}; expected {expect['error_code']}"
            return True, (f"site load rejected: {type(exc).__name__}: {exc}; "
                          f"expected code {expect['error_code']} "
                          "(symbolic code not exposed by reference)")
        if expect.get("error_code") is None:
            return True, "site load accepted (valid, as expected)"
        return False, f"expected site-load error {expect['error_code']}; site loaded OK"
    if "tag_ids" in expect:
        tags = getattr(ref.module, "TAGS", None)
        if tags is None:
            raise Skip("reference exposes no TAGS table")
        actual = {name: (tags.index(name) if name in tags else None)
                  for name in expect["tag_ids"]}
        return values_equal(actual, expect["tag_ids"]), \
            f"tag ids in reference TAGS: {short(actual)}"
    script_obj = None
    error = None
    try:
        if kind == "parse":
            tree = ref.get("parse_markup")(case["source"])
            return _compare_tree(tree, expect)
        if kind == "render":
            if isinstance(case.get("state"), dict):
                state = copy.deepcopy(case["state"])
            elif isinstance(case.get("script"), str):
                state = ref.get("Script")(case["script"]).state
            else:
                raise Skip("render case has neither state nor script")
            tree = ref.get("render_tree")(ref.get("parse_markup")(case["source"]), state)
            return _compare_tree(tree, expect)
        if kind == "handler":
            script_obj = ref.get("Script")(case["script"])
            for event in case.get("events", []):
                repeat = event.get("repeat", 1)
                if not _is_int(repeat) or repeat < 0 or repeat > MAX_EVENT_REPEAT:
                    raise Skip(f"event repeat {repeat!r} outside runner guard "
                               f"0..{MAX_EVENT_REPEAT}; not executed")
                for _ in range(repeat):
                    script_obj.run(event["handler"], event.get("inputs", {}))
            return _compare_handler(script_obj, expect, error=None)
    except Skip:
        raise
    except Exception as exc:
        error = exc
    # An exception was raised: it satisfies error_contains / error_code
    # expectations, and any pinned final state must still match.
    if "error_contains" in expect:
        ok = expect["error_contains"] in str(error)
        detail = f"raised {type(error).__name__}: {error}"
        if "state" in expect and script_obj is not None:
            state_ok = values_equal(script_obj.state, expect["state"])
            ok = ok and state_ok
            detail += f"; state {short(script_obj.state)}"
        return ok, detail
    if "error_code" in expect:
        code = getattr(error, "code", None)
        if isinstance(code, str):
            ok = code == expect["error_code"]
            detail = (f"raised {type(error).__name__} code={code}: {error}; "
                      f"expected code {expect['error_code']}")
        else:
            ok = True
            detail = (f"raised {type(error).__name__}: {error}; expected code "
                      f"{expect['error_code']} (symbolic code not exposed by reference)")
        if "state" in expect and script_obj is not None:
            ok = ok and values_equal(script_obj.state, expect["state"])
            detail += f"; state {short(script_obj.state)}"
        return ok, detail
    return False, f"raised {type(error).__name__}: {error}"


def _compare_tree(tree, expect):
    if "tree" not in expect:
        raise Skip(f"no tree expectation to compare (expect keys {sorted(expect)})")
    projected = project_tree(tree, expect["tree"])
    if values_equal(projected, expect["tree"]):
        return True, "tree matches exactly"
    return False, f"tree differs: got {short(projected, 300)} want {short(expect['tree'], 300)}"


def _compare_handler(script_obj, expect, error):
    if "error_contains" in expect or "error_code" in expect:
        want = expect.get("error_contains") or expect.get("error_code")
        return False, f"expected error {want!r}; handler completed, state {short(script_obj.state)}"
    checks, detail = [], f"final state {short(script_obj.state)}"
    if "state" in expect:
        checks.append(values_equal(script_obj.state, expect["state"]))
        if not checks[-1]:
            detail += f", want {short(expect['state'])}"
    if "log" in expect:
        checks.append(False)
        detail += f"; expected log {short(expect['log'])} but reference has no log capability"
    if not checks:
        raise Skip(f"no state/log expectation to compare (expect keys {sorted(expect)})")
    return all(checks), detail


# ------------------------------------------------------------------ semantic/budget
def exec_semantic(ref, case, root):
    """Only the counter DIFF budget maps clearly onto the reference;
    prose permission/theme/bridge behaviour has no executable mapping."""
    expect = case.get("expect", {})
    limit = expect.get("diff_frame_bytes_lt")
    if case.get("kind") == "budget" and _is_int(limit):
        examples = Path(root) / "examples"
        markup, script_src = examples / "counter.htok", examples / "counter.tok"
        if not (markup.is_file() and script_src.is_file()):
            raise Skip(f"counter example not found under {examples}")
        site = ref.get("Site")(markup.read_text(), script_src.read_text())
        script, tree = site.session()
        script.run("inc", {})
        new_tree = ref.get("render_tree")(site.template, script.state)
        ops = ref.get("diff_trees")(tree, new_tree)
        frame = ref.get("enc_frame")(getattr(ref.module, "DIFF", 6),
                                     ref.get("enc_ops")(ops))
        return len(frame) < limit, \
            f"counter-click DIFF frame {len(frame)}B incl. framing, budget <{limit}B, ops {short([(o, i) for o, i, _ in ops])}"
    raise Skip("prose semantic/budget expectation; no executable mapping "
               "in the Python reference (owning lane behaviour)")


# ------------------------------------------------------------------ driver
def execute_case(ref, schema, case, root):
    """Return (executed, ok_or_None, detail). Skip -> not executed."""
    try:
        if schema == "wire":
            data = bytes.fromhex(case["hex"])
            if case.get("kind") == "negative":
                ok, detail = exec_wire_negative(ref, case, data)
            else:
                ok, detail = exec_wire_golden(ref, case, data)
        elif schema == "markup":
            ok, detail = exec_markup(ref, case)
        elif schema == "semantic":
            ok, detail = exec_semantic(ref, case, root)
        else:
            raise Skip(f"unknown schema {schema!r}")
    except Skip as exc:
        return False, None, str(exc)
    except Exception as exc:  # decoder raised where acceptance was expected etc.
        return True, False, f"raised {type(exc).__name__}: {exc}"
    return True, ok, detail


def run_files(paths, root=None, execute_proposed=True):
    """Run vector files; return the full report dict (JSON-serialisable)."""
    if root is None:
        root = Path(__file__).resolve().parent.parent
    root = Path(root)
    ref = Ref(*load_reference(root))
    report = {"root": str(root), "files": [], "results": [],
              "validation_errors": [], "summary": {}}
    seen_ids = {}
    for path in paths:
        path = Path(path)
        file_info = {"path": str(path), "schema": None, "meta": {},
                     "counts": {}, "by_status_outcome": {}}
        report["files"].append(file_info)
        try:
            data = json.loads(path.read_text())
        except Exception as exc:
            report["validation_errors"].append(
                {"file": str(path), "id": None,
                 "problem": f"unreadable JSON: {type(exc).__name__}: {exc}"})
            continue
        schema, cases, problems, meta = normalise(data)
        file_info.update(schema=schema, meta=meta)
        for problem in problems + check_counts(data, cases):
            report["validation_errors"].append(
                {"file": str(path), "id": None, "problem": problem})
        counts = Counter()
        for case in cases:
            if not isinstance(case, dict):
                report["validation_errors"].append(
                    {"file": str(path), "id": None, "problem": "case is not an object"})
                continue
            cid, status, kind = case.get("id"), case.get("status"), case.get("kind")
            case_problems = validate_case(case, schema)
            if isinstance(cid, str) and cid:
                if cid in seen_ids:
                    case_problems.append(f"duplicate id (first in {seen_ids[cid]})")
                else:
                    seen_ids[cid] = str(path)
            for problem in case_problems:
                report["validation_errors"].append(
                    {"file": str(path), "id": cid, "problem": problem})
            counts["total"] += 1
            counts[f"status:{status}"] += 1
            counts[f"kind:{kind}"] += 1
            if status == "retired":
                outcome, executed, would_pass = "retired", False, None
                reason = "retired case; not executed"
            elif case_problems:
                outcome = "fail" if status in ACTIVE_STATUSES else "proposed"
                executed, would_pass = False, False
                reason = "schema validation: " + "; ".join(case_problems)
            elif status in PROPOSED_STATUSES and not execute_proposed:
                outcome, executed, would_pass = "proposed", False, None
                reason = "proposed/roadmap; execution disabled by flag"
            else:
                executed, ok, detail = execute_case(ref, schema, case, root)
                reason = detail
                if status in PROPOSED_STATUSES:
                    outcome, would_pass = "proposed", ok if executed else None
                    reason = (f"proposed/roadmap, not counted as pass; "
                              f"{'would pass' if ok else 'would fail' if executed else 'not executed'}: {detail}")
                elif not executed:
                    outcome, would_pass = "skipped", None
                else:
                    outcome, would_pass = ("pass" if ok else "fail"), ok
            counts[f"outcome:{outcome}"] += 1
            key = f"{status}/{outcome}"
            file_info["by_status_outcome"][key] = \
                file_info["by_status_outcome"].get(key, 0) + 1
            report["results"].append({
                "file": str(path), "id": cid, "kind": kind, "status": status,
                "section": case.get("_section"), "outcome": outcome,
                "executed": executed, "would_pass": would_pass,
                "reason": reason})
        file_info["counts"] = dict(sorted(counts.items()))
    summary = Counter()
    for result in report["results"]:
        summary["total"] += 1
        summary[f"outcome:{result['outcome']}"] += 1
        summary[f"status:{result['status']}"] += 1
        if result["outcome"] == "proposed":
            if result["would_pass"] is True:
                summary["proposed_would_pass"] += 1
            elif result["would_pass"] is False:
                summary["proposed_would_fail"] += 1
            else:
                summary["proposed_not_executed"] += 1
    summary["validation_errors"] = len(report["validation_errors"])
    report["summary"] = dict(sorted(summary.items()))
    return report


def exit_code(report, strict=False):
    if report["validation_errors"]:
        return 2
    if any(r["outcome"] == "fail" for r in report["results"]):
        return 1
    if strict and any(r["outcome"] == "skipped" for r in report["results"]):
        return 1
    return 0


def format_human(report, verbose=False):
    lines = []
    for file_info in report["files"]:
        counts = file_info["counts"]
        lines.append(f"{file_info['path']} [{file_info['schema']}] "
                     f"total={counts.get('total', 0)}")
        for key in sorted(file_info["by_status_outcome"]):
            lines.append(f"  {key}: {file_info['by_status_outcome'][key]}")
    summary = report["summary"]
    lines.append(
        "TOTAL {total}: pass={p} fail={f} proposed={pr} "
        "(would_pass={wp} would_fail={wf} not_executed={ne}) "
        "skipped={s} retired={r} validation_errors={v}".format(
            total=summary.get("total", 0), p=summary.get("outcome:pass", 0),
            f=summary.get("outcome:fail", 0), pr=summary.get("outcome:proposed", 0),
            wp=summary.get("proposed_would_pass", 0),
            wf=summary.get("proposed_would_fail", 0),
            ne=summary.get("proposed_not_executed", 0),
            s=summary.get("outcome:skipped", 0), r=summary.get("outcome:retired", 0),
            v=summary.get("validation_errors", 0)))
    for error in report["validation_errors"]:
        lines.append(f"VALIDATION {error['file']} {error['id']}: {error['problem']}")
    for result in report["results"]:
        interesting = result["outcome"] in ("fail", "skipped") or (
            result["outcome"] == "proposed" and result["would_pass"] is False)
        if verbose or interesting:
            lines.append(f"{result['outcome'].upper():8} {result['id']} "
                         f"[{result['status']}/{result['kind']}] {result['reason']}")
    return "\n".join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="HyperTok conformance runner (see conformance/RUNNER.md)")
    parser.add_argument("files", nargs="*", help="vector JSON files "
                        "(default: conformance/vectors_*.json beside this runner)")
    parser.add_argument("--root", help="repo root containing hypertok.py "
                        "(default: parent of the conformance directory)")
    parser.add_argument("--json", action="store_true",
                        help="print the full machine-readable report as JSON")
    parser.add_argument("--verbose", action="store_true",
                        help="human report lists every case id, not just "
                             "failures/skips/proposed-would-fail")
    parser.add_argument("--no-proposed-exec", action="store_true",
                        help="do not execute proposed/roadmap cases at all")
    parser.add_argument("--strict", action="store_true",
                        help="exit nonzero also when an active case is skipped")
    args = parser.parse_args(argv)
    here = Path(__file__).resolve().parent
    files = args.files or sorted(str(p) for p in here.glob("vectors_*.json"))
    if not files:
        print("no vector files found", file=sys.stderr)
        return 2
    report = run_files(files, root=args.root,
                       execute_proposed=not args.no_proposed_exec)
    code = exit_code(report, strict=args.strict)
    report["exit_code"] = code
    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
    else:
        print(format_human(report, verbose=args.verbose))
        print(f"exit {code} ({'OK' if code == 0 else 'FAILURE'})")
    return code


if __name__ == "__main__":
    sys.exit(main())
