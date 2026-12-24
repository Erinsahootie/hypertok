#!/usr/bin/env python3
"""Tests for conformance/runner.py. Stdlib only, GPL-3.0-or-later.

Runner-logic tests run against a tiny stub reference in a temp dir so
they stay deterministic while hypertok.py is being hardened; one
integration test runs the real vector files against the real reference
and asserts only invariants (totals, proposed never passes, no
validation errors), not exact pass counts.
"""
import importlib.util
import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location(
    "conformance_runner", ROOT / "conformance" / "runner.py")
runner = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(runner)

STUB_REFERENCE = '''
MAGIC, VERSION, DIFF = b"HT", 1, 6
FRAME_NAMES = {1: "HELLO", 5: "TREE", 6: "DIFF", 7: "EVENT", 8: "ERROR", 9: "PING"}
TAGS = ["page", "column", "row", "heading", "text", "button", "input",
        "list", "item", "image", "link", "spacer"]

def enc_varint(n):
    out = bytearray()
    while True:
        b = n & 0x7F; n >>= 7
        out.append(b | (0x80 if n else 0))
        if not n: return bytes(out)

def dec_varint(buf, pos):
    n = shift = 0
    while True:
        b = buf[pos]; pos += 1
        n |= (b & 0x7F) << shift; shift += 7
        if not b & 0x80: return n, pos

def enc_str(s):
    b = s.encode(); return enc_varint(len(b)) + b

def dec_str(buf, pos):
    n, pos = dec_varint(buf, pos)
    return buf[pos:pos + n].decode(), pos + n

def enc_value(v):
    if v is None: return b"\\x00"
    if isinstance(v, bool): return b"\\x01" + bytes([v])
    if isinstance(v, int): return b"\\x02" + enc_varint((v << 1) ^ (v >> 63))
    if isinstance(v, str): return b"\\x04" + enc_str(v)
    if isinstance(v, list):
        return b"\\x05" + enc_varint(len(v)) + b"".join(enc_value(x) for x in v)
    raise TypeError(type(v))

def dec_value(buf, pos):
    tag = buf[pos]; pos += 1
    if tag == 0: return None, pos
    if tag == 1: return bool(buf[pos]), pos + 1
    if tag == 2:
        n, pos = dec_varint(buf, pos); return (n >> 1) ^ -(n & 1), pos
    if tag == 4: return dec_str(buf, pos)
    if tag == 5:
        n, pos = dec_varint(buf, pos); out = []
        for _ in range(n):
            v, pos = dec_value(buf, pos); out.append(v)
        return out, pos
    raise ValueError(f"bad value tag {tag}")

def enc_frame(ftype, payload=b""):
    return MAGIC + bytes([VERSION, ftype]) + enc_varint(len(payload)) + payload

def read_frame(sock):
    head = sock.recv(4)
    if not head: return None
    if head[:2] != MAGIC: raise ValueError("bad magic")
    if head[2] != VERSION: raise ValueError("unsupported version")
    raw = sock.recv(1)
    while raw[-1] & 0x80: raw += sock.recv(1)
    length, _ = dec_varint(raw, 0)
    payload = sock.recv(length) if length else b""
    if len(payload) < length: raise ConnectionError("truncated frame")
    return head[3], payload, 4 + len(raw) + length

_NODE = {"tag": "spacer", "id": "", "props": {}, "text": None, "children": []}
def enc_node(node): return bytes([11, 0, 0, 0, 0])
def dec_node(buf, pos=0):
    if buf[pos:pos + 5] != bytes([11, 0, 0, 0, 0]): raise ValueError("bad node")
    return dict(_NODE), pos + 5
def enc_ops(ops): return enc_varint(len(ops))
def dec_ops(buf, pos=0):
    n, pos = dec_varint(buf, pos); return [], pos
def apply_ops(root, ops): return root
def diff_trees(old, new): return [("set_text", "count", "Count: 1")]

def parse_markup(src):
    if "trailing" in src: raise ValueError("trailing tokens in markup")
    return {"tag": "page", "id": "", "props": {"title": "Hi"}, "text": None,
            "children": [{"tag": "text", "id": "", "props": {},
                          "text": "hello", "children": []}]}

def render_tree(template, state): return template

class Script:
    def __init__(self, src): self.state = {"n": 0}
    def run(self, name, inputs):
        if name != "inc": raise KeyError(f"no handler {name}")
        self.state["n"] += 1

class Site:
    def __init__(self, markup, script): self.template = parse_markup(markup)
    def session(self): return Script(""), parse_markup("")
'''


def wire_case(**over):
    case = {"id": "f1-varint-001", "name": "varint-0", "kind": "golden",
            "status": "active", "spec": "F1 §3.1",
            "when": "decode varint bytes, then re-encode",
            "hex": "00", "decoded": 0}
    case.update(over)
    return case


class RunnerTestCase(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)
        (self.dir / "hypertok.py").write_text(STUB_REFERENCE)
        examples = self.dir / "examples"
        examples.mkdir()
        (examples / "counter.htok").write_text('page title="Counter" {}')
        (examples / "counter.tok").write_text("state count: i64 = 0;")

    def write_vectors(self, data, name="vectors_test.json"):
        path = self.dir / name
        path.write_text(json.dumps(data))
        return path

    def run_data(self, data, name="vectors_test.json", **kwargs):
        return runner.run_files([self.write_vectors(data, name)],
                                root=self.dir, **kwargs)

    @staticmethod
    def by_id(report):
        return {r["id"]: r for r in report["results"]}


class WireTests(RunnerTestCase):
    def test_golden_pass_and_fail(self):
        report = self.run_data({"vector_set": "t", "version": "1", "golden": [
            wire_case(),
            wire_case(id="f1-varint-002", hex="01", decoded=2),
        ]})
        results = self.by_id(report)
        self.assertEqual(results["f1-varint-001"]["outcome"], "pass")
        self.assertEqual(results["f1-varint-002"]["outcome"], "fail")
        self.assertEqual(runner.exit_code(report), 1)

    def test_negative_rejected_passes_accepted_fails(self):
        neg = {"kind": "negative", "expected_error": "malformed",
               "expected_code": 3, "connection": "close",
               "when": "decode frame bytes"}
        report = self.run_data({"negative": [
            wire_case(id="f1-frame-001", hex="5858010900", **neg),
            wire_case(id="f1-frame-002", hex="4854010900", **neg),
        ]})
        results = self.by_id(report)
        self.assertEqual(results["f1-frame-001"]["outcome"], "pass")
        self.assertEqual(results["f1-frame-002"]["outcome"], "fail")

    def test_negative_trailing_bytes_is_acceptance(self):
        report = self.run_data({"negative": [wire_case(
            id="f2-diff-001", kind="negative", hex="0000",
            when="decode diff bytes", expected_error="malformed",
            expected_code=3, connection="close")]})
        result = self.by_id(report)["f2-diff-001"]
        self.assertEqual(result["outcome"], "fail")
        self.assertIn("consumed 1/2", result["reason"])

    def test_proposed_never_passes_and_does_not_fail_exit(self):
        report = self.run_data({"golden": [
            wire_case(status="proposed"),                       # would pass
            wire_case(id="f1-varint-002", status="proposed",
                      hex="01", decoded=2),                     # would fail
        ]})
        results = self.by_id(report)
        self.assertEqual(results["f1-varint-001"]["outcome"], "proposed")
        self.assertTrue(results["f1-varint-001"]["would_pass"])
        self.assertEqual(results["f1-varint-002"]["outcome"], "proposed")
        self.assertFalse(results["f1-varint-002"]["would_pass"])
        self.assertEqual(report["summary"]["outcome:pass"] if
                         "outcome:pass" in report["summary"] else 0, 0)
        self.assertEqual(runner.exit_code(report), 0)

    def test_no_proposed_exec_flag(self):
        report = self.run_data({"golden": [wire_case(status="proposed")]},
                               execute_proposed=False)
        result = self.by_id(report)["f1-varint-001"]
        self.assertEqual(result["outcome"], "proposed")
        self.assertFalse(result["executed"])
        self.assertIsNone(result["would_pass"])

    def test_retired_not_executed(self):
        report = self.run_data({"golden": [wire_case(status="retired")]})
        self.assertEqual(self.by_id(report)["f1-varint-001"]["outcome"], "retired")
        self.assertEqual(runner.exit_code(report), 0)


class ValidationTests(RunnerTestCase):
    def test_duplicate_id_across_files(self):
        a = self.write_vectors({"golden": [wire_case()]}, "a.json")
        b = self.write_vectors({"golden": [wire_case()]}, "b.json")
        report = runner.run_files([a, b], root=self.dir)
        self.assertTrue(any("duplicate id" in e["problem"]
                            for e in report["validation_errors"]))
        self.assertEqual(runner.exit_code(report), 2)

    def test_bad_hex_status_kind_and_missing_fields(self):
        report = self.run_data({"golden": [
            wire_case(hex="0"),                                  # odd hex
            wire_case(id="x-2", status="maybe"),
            wire_case(id="x-3", kind="weird"),
            {"id": "x-4", "kind": "golden", "status": "active"},  # no spec/hex
        ]})
        problems = " ".join(e["problem"] for e in report["validation_errors"])
        for fragment in ("hex", "status", "kind", "spec"):
            self.assertIn(fragment, problems)
        self.assertEqual(runner.exit_code(report), 2)

    def test_counts_mismatch_is_validation_error(self):
        report = self.run_data({"counts": {"golden": 5, "active": 1},
                                "golden": [wire_case()]})
        self.assertTrue(any("counts.golden" in e["problem"]
                            for e in report["validation_errors"]))

    def test_unreadable_and_unknown_schema(self):
        bad = self.dir / "bad.json"
        bad.write_text("{not json")
        report = runner.run_files([bad], root=self.dir)
        self.assertEqual(runner.exit_code(report), 2)
        report = self.run_data({"hello": []}, "unknown.json")
        self.assertTrue(any("unrecognised schema" in e["problem"]
                            for e in report["validation_errors"]))


class MarkupTests(RunnerTestCase):
    TREE = {"tag": "page", "id": "", "props": {"title": "Hi"}, "text": None,
            "children": [{"tag": "text", "id": "", "props": {},
                          "text": "hello", "children": []}]}

    def test_parse_render_handler_pass_and_fail(self):
        report = self.run_data({"name": "t", "version": 1, "cases": [
            {"id": "f3-parse-1", "kind": "parse", "status": "implemented",
             "spec": "F3 §3", "source": "page {}", "expect": {"tree": self.TREE}},
            {"id": "f3-parse-2", "kind": "parse", "status": "implemented",
             "spec": "F3 §3", "source": "trailing",
             "expect": {"error_contains": "trailing tokens"}},
            {"id": "f4-handler-1", "kind": "handler", "status": "implemented",
             "spec": "F4 §5", "script": "state n: i64 = 0;",
             "events": [{"handler": "inc"}, {"handler": "inc"}],
             "expect": {"state": {"n": 2}}},
            {"id": "f4-handler-2", "kind": "handler", "status": "implemented",
             "spec": "F4 §5", "script": "state n: i64 = 0;",
             "events": [{"handler": "inc"}], "expect": {"state": {"n": 9}}},
        ]})
        results = self.by_id(report)
        self.assertEqual(results["f3-parse-1"]["outcome"], "pass")
        self.assertEqual(results["f3-parse-2"]["outcome"], "pass")
        self.assertEqual(results["f4-handler-1"]["outcome"], "pass")
        self.assertEqual(results["f4-handler-2"]["outcome"], "fail")

    def test_roadmap_and_check_bucketed_proposed(self):
        report = self.run_data({"cases": [
            {"id": "f3-roadmap-1", "kind": "parse", "status": "roadmap",
             "spec": "F3 §3", "source": "page {}", "expect": {"tree": self.TREE}},
            {"id": "f3-roadmap-2", "kind": "check", "status": "roadmap",
             "spec": "F3 §3", "source": "page {}",
             "expect": {"error_code": "E_MARKUP_DUP_ID"}},
            {"id": "f3-roadmap-3", "kind": "check", "status": "roadmap",
             "spec": "F3 §3", "source": "page {}",
             "expect": {"error_code": None}},
        ]})
        results = self.by_id(report)
        self.assertEqual(results["f3-roadmap-1"]["outcome"], "proposed")
        self.assertTrue(results["f3-roadmap-1"]["would_pass"])
        # Stub Site accepts everything: an expected checker error is a
        # would-fail, a valid site load is a would-pass.
        self.assertEqual(results["f3-roadmap-2"]["outcome"], "proposed")
        self.assertTrue(results["f3-roadmap-2"]["executed"])
        self.assertFalse(results["f3-roadmap-2"]["would_pass"])
        self.assertTrue(results["f3-roadmap-3"]["would_pass"])
        self.assertEqual(runner.exit_code(report), 0)

    def test_event_repeat_guard_skips(self):
        report = self.run_data({"cases": [
            {"id": "f4-fuel", "kind": "handler", "status": "roadmap",
             "spec": "F4 §7", "script": "state n: i64 = 0;",
             "events": [{"handler": "inc", "repeat": 200000}],
             "expect": {"error_code": "E_FUEL"}}]})
        result = self.by_id(report)["f4-fuel"]
        self.assertEqual(result["outcome"], "proposed")
        self.assertFalse(result["executed"])
        self.assertIn("repeat", result["reason"])


class SemanticTests(RunnerTestCase):
    def test_budget_pass_fail_and_prose_skip(self):
        report = self.run_data({"vector_set": "t", "version": "1", "cases": [
            {"id": "f2-budget-001", "kind": "budget", "status": "active",
             "spec": "README §4", "given": {}, "when": "click inc",
             "expect": {"diff_frame_bytes_lt": 48}},
            {"id": "f2-budget-002", "kind": "budget", "status": "active",
             "spec": "README §4", "given": {}, "when": "click inc",
             "expect": {"diff_frame_bytes_lt": 4}},
            {"id": "f6-cap-001", "kind": "negative", "status": "proposed",
             "spec": "F6 §4", "given": {}, "when": "request capture",
             "expect": {"decision": "deny"}},
            {"id": "f6-cap-002", "kind": "semantic", "status": "active",
             "spec": "F6 §4", "given": {}, "when": "request timers",
             "expect": {"decision": "allow"}},
        ]})
        results = self.by_id(report)
        self.assertEqual(results["f2-budget-001"]["outcome"], "pass")
        self.assertEqual(results["f2-budget-002"]["outcome"], "fail")
        self.assertEqual(results["f6-cap-001"]["outcome"], "proposed")
        self.assertFalse(results["f6-cap-001"]["executed"])
        self.assertEqual(results["f6-cap-002"]["outcome"], "skipped")
        self.assertIn("no executable mapping", results["f6-cap-002"]["reason"])
        self.assertEqual(runner.exit_code(report), 1)
        # Skipped alone only fails under --strict.
        only_skip = self.run_data({"cases": [
            {"id": "f6-cap-002", "kind": "semantic", "status": "active",
             "spec": "F6 §4", "given": {}, "when": "x",
             "expect": {"decision": "allow"}}]}, "skip.json")
        self.assertEqual(runner.exit_code(only_skip), 0)
        self.assertEqual(runner.exit_code(only_skip, strict=True), 1)


class CliTests(RunnerTestCase):
    def test_main_json_and_human(self):
        path = self.write_vectors({"golden": [wire_case()]})
        out = io.StringIO()
        with redirect_stdout(out):
            code = runner.main(["--root", str(self.dir), "--json", str(path)])
        self.assertEqual(code, 0)
        report = json.loads(out.getvalue())
        self.assertEqual(report["summary"]["outcome:pass"], 1)
        self.assertEqual(report["results"][0]["id"], "f1-varint-001")
        out = io.StringIO()
        with redirect_stdout(out):
            code = runner.main(["--root", str(self.dir), "--verbose", str(path)])
        self.assertEqual(code, 0)
        self.assertIn("PASS", out.getvalue())
        self.assertIn("f1-varint-001", out.getvalue())


class RealVectorsIntegrationTests(unittest.TestCase):
    def test_real_vector_files_invariants(self):
        files = sorted((ROOT / "conformance").glob("vectors_*.json"))
        self.assertEqual(len(files), 3)
        report = runner.run_files(files, root=ROOT)
        self.assertEqual(report["validation_errors"], [])
        self.assertEqual(report["summary"]["total"], 229)
        for result in report["results"]:
            if result["status"] in ("proposed", "roadmap"):
                self.assertEqual(result["outcome"], "proposed", result)
            self.assertTrue(result["reason"], result)
        self.assertIn(runner.exit_code(report), (0, 1))


if __name__ == "__main__":
    unittest.main()
