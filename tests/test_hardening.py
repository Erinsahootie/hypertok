"""M1 lane B hardening tests: strict decoder, atomic diff/handler,
markup/script parser limits and sandbox. Spec F1-F4."""
import copy, math, os, socket, sys, threading, time, unittest
sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
import hypertok as h

def node(tag="text", nid="", props=None, text=None, children=None):
    return {"tag": tag, "id": nid, "props": props or {},
            "text": text, "children": children or []}

class FakeSock:
    def __init__(self, data=b""):
        self.data, self.pos = data, 0
    def recv(self, n):
        chunk = self.data[self.pos:self.pos + n]
        self.pos += len(chunk)
        return chunk

class TestVarintValue(unittest.TestCase):
    def test_varint_canonical(self):
        for raw in (b"\x80\x00", b"\x80\x80\x00", b"\xff\x00"):
            with self.assertRaises(h.ProtocolError) as cm:
                h.dec_varint(raw, 0)
            self.assertEqual(cm.exception.code, "malformed")
    def test_varint_truncated_and_overflow(self):
        for raw in (b"", b"\x80", b"\xff" * 10, b"\xff" * 9 + b"\x02",
                    b"\x80" * 10 + b"\x01"):
            with self.assertRaises(ValueError):
                h.dec_varint(raw, 0)
        self.assertEqual(h.dec_varint(b"\xff" * 9 + b"\x01", 0)[0], 2 ** 64 - 1)
    def test_enc_varint_range(self):
        for bad in (-1, 2 ** 64, True, 1.5, "3"):
            with self.assertRaises(ValueError):
                h.enc_varint(bad)
    def test_bool_and_tag(self):
        for raw in (b"\x01\x02", b"\x01", b"\x06\x01a", b"\x07\x00", b"\x63\x00", b""):
            with self.assertRaises(h.ProtocolError):
                h.dec_value(raw, 0)
    def test_float_rules(self):
        for hexs in ("037ff8000000000000", "037ff0000000000000",
                     "03fff0000000000000", "038000000000000000", "03400a00"):
            with self.assertRaises(ValueError):
                h.dec_value(bytes.fromhex(hexs), 0)
        for bad in (math.nan, math.inf, -math.inf):
            with self.assertRaises(ValueError):
                h.enc_value(bad)
        self.assertEqual(h.enc_value(-0.0), h.enc_value(0.0))
    def test_int_range(self):
        self.assertEqual(h.dec_value(h.enc_value(h.I64_MIN), 0)[0], h.I64_MIN)
        self.assertEqual(h.dec_value(h.enc_value(h.I64_MAX), 0)[0], h.I64_MAX)
        for bad in (2 ** 63, -(2 ** 63) - 1):
            with self.assertRaises(ValueError):
                h.enc_value(bad)
    def test_string_rules(self):
        for raw in (b"\x04\x02\xff\xfe",      # invalid UTF-8
                    b"\x04\x02\xc0\x80",      # overlong NUL
                    b"\x04\x03\xed\xa0\x80",  # surrogate
                    b"\x04\x05ab"):           # truncated body
            with self.assertRaises(ValueError):
                h.dec_value(raw, 0)
        with self.assertRaises(h.ProtocolError) as cm:
            h.dec_value(b"\x04" + h.enc_varint(h.MAX_STRING + 1) + b"a", 0)
        self.assertEqual(cm.exception.code, "too_large")
        with self.assertRaises(ValueError):
            h.enc_value("x" * (h.MAX_STRING + 1))
        with self.assertRaises(ValueError):
            h.enc_str("\ud800")
    def test_list_limits(self):
        deep = cur = []
        for _ in range(70):
            nxt = []
            cur.append(nxt); cur = nxt
        with self.assertRaises(ValueError):
            h.enc_value(deep)
        raw = b"\x05\x01" * 65 + b"\x00"
        with self.assertRaises(h.ProtocolError) as cm:
            h.dec_value(raw, 0)
        self.assertEqual(cm.exception.code, "too_large")
        ok = b"\x05\x01" * 64 + b"\x00"
        h.dec_value(ok, 0)  # exactly at the limit decodes
        with self.assertRaises(h.ProtocolError):
            h.dec_value(b"\x05" + h.enc_varint(h.MAX_LIST + 1), 0)
        with self.assertRaises(ValueError):
            h.enc_value([0] * (h.MAX_LIST + 1))

class TestFrames(unittest.TestCase):
    def test_enc_frame_validation(self):
        for bad in (0, 256, -1, True):
            with self.assertRaises(ValueError):
                h.enc_frame(bad)
        with self.assertRaises(h.ProtocolError) as cm:
            h.enc_frame(h.PING, b"x" * (h.MAX_FRAME_PAYLOAD + 1))
        self.assertEqual(cm.exception.code, "too_large")
    def test_read_frame_header_cap_without_payload(self):
        # Declared length over cap: rejected from header alone (no payload sent).
        raw = b"HT\x01\x05" + h.enc_varint(h.MAX_FRAME_PAYLOAD + 1)
        with self.assertRaises(h.ProtocolError) as cm:
            h.read_frame(FakeSock(raw))
        self.assertEqual(cm.exception.code, "too_large")
    def test_read_frame_bad_headers(self):
        cases = [(b"XX\x01\x09\x00", "malformed"),
                 (b"HT\x02\x09\x00", "version_mismatch"),
                 (b"HT\x01\x00\x00", "malformed"),
                 (b"HT\x01\x09\x80\x00", "malformed"),   # non-canonical length
                 (b"HT\x01\x11\x00", "unsupported_frame"),  # 17 unallocated
                 (b"HT\x01\x7f\x00", "unsupported_frame")]  # 127 unallocated
        for raw, code in cases:
            with self.assertRaises(h.ProtocolError) as cm:
                h.read_frame(FakeSock(raw))
            self.assertEqual(cm.exception.code, code, raw.hex())
    def test_read_frame_experimental_ignored(self):
        raw = h.enc_frame(200, b"\x01\x02") + h.enc_frame(h.PING)
        ftype, payload, total = h.read_frame(FakeSock(raw))
        self.assertEqual((ftype, payload), (h.PING, b""))
        self.assertEqual(total, len(raw))
    def test_read_frame_allocated_returned(self):
        ftype, payload, _ = h.read_frame(FakeSock(h.enc_frame(11, b"abc")))
        self.assertEqual((ftype, payload), (11, b"abc"))
    def test_read_frame_truncation_and_clean_close(self):
        self.assertIsNone(h.read_frame(FakeSock(b"")))
        for raw in (b"H", b"HT\x01", b"HT\x01\x09", b"HT\x01\x09\x05ab"):
            with self.assertRaises(ConnectionError):
                h.read_frame(FakeSock(raw))

class TestNodeCodec(unittest.TestCase):
    def test_unknown_tag_id_preserved(self):
        raw = bytes.fromhex("0c0178000402686900")  # vector f2-node-008
        got, pos = h.dec_node(raw)
        self.assertEqual(got, {"tag_id": 12, "id": "x", "props": {},
                               "text": "hi", "children": []})
        self.assertEqual(pos, len(raw))
        self.assertEqual(h.enc_node(got), raw)
    def test_escape_tag_rules(self):
        ok = node("wibble", "x", text="hi")
        self.assertEqual(h.dec_node(h.enc_node(ok))[0], ok)
        for raw in (bytes.fromhex("ff0106627574746f6e01620004024f4b00"),  # known via escape
                    bytes.fromhex("ff01000162000000"),                      # empty name
                    h.enc_varint(256) + b"\x00\x00\x00\x00"):               # id > 255
            with self.assertRaises(ValueError):
                h.dec_node(raw)
    def test_duplicate_and_unsorted_props(self):
        # tag text, id x, 2 props: b=1, a=2 (unsorted); then a=1, a=2 (dup)
        for props in (b"\x02\x01b\x02\x02\x01a\x02\x04",
                      b"\x02\x01a\x02\x02\x01a\x02\x04"):
            with self.assertRaises(ValueError):
                h.dec_node(b"\x04\x01x" + props + b"\x00\x00")
    def test_duplicate_ids(self):
        tree = node("column", children=[node(nid="a"), node(nid="a")])
        with self.assertRaises(ValueError):
            h.enc_node(tree)
        raw = (b"\x01\x00\x00\x00\x02"           # column, 2 children
               b"\x04\x01a\x00\x00\x00" b"\x04\x01a\x00\x00\x00")
        with self.assertRaises(ValueError):
            h.dec_node(raw)
    def test_text_must_be_string_or_null(self):
        with self.assertRaises(ValueError):
            h.dec_node(b"\x04\x01x\x00\x02\x54\x00")  # text = int
        with self.assertRaises(ValueError):
            h.enc_node(node(text=42))
        self.assertEqual(h.dec_node(h.enc_node(node(text="")))[0]["text"], "")
    def test_identifier_limits(self):
        with self.assertRaises(h.ProtocolError) as cm:
            h.dec_node(b"\x04" + h.enc_str("i" * 129) + b"\x00\x00\x00")
        self.assertEqual(cm.exception.code, "too_large")
        with self.assertRaises(ValueError):
            h.dec_node(b"\x04\x03a\x00b\x00\x00\x00")  # NUL in id
        with self.assertRaises(ValueError):
            h.enc_node(node(props={"k" * 65: 1}))
        with self.assertRaises(ValueError):
            h.enc_node(node(nid="a\x01b"))
    def test_count_claims_rejected_before_body(self):
        with self.assertRaises(h.ProtocolError) as cm:  # 65 props claimed
            h.dec_node(b"\x04\x00" + h.enc_varint(65))
        self.assertEqual(cm.exception.code, "too_large")
        with self.assertRaises(h.ProtocolError) as cm:  # 1001 children claimed
            h.dec_node(b"\x01\x00\x00\x00" + h.enc_varint(1001))
        self.assertEqual(cm.exception.code, "too_large")
        with self.assertRaises(ValueError):
            h.enc_node(node("column", children=[node()] * 1001))
        with self.assertRaises(ValueError):
            h.enc_node(node(props={f"k{i}": i for i in range(65)}))
    def test_depth_limit(self):
        def nest_bytes(depth):
            raw = b"\x0b\x00\x00\x00\x00"  # spacer leaf
            for _ in range(depth - 1):
                raw = b"\x01\x00\x00\x00\x01" + raw
            return raw
        h.dec_node(nest_bytes(64))
        with self.assertRaises(h.ProtocolError) as cm:
            h.dec_node(nest_bytes(65))
        self.assertEqual(cm.exception.code, "too_large")
        deep = cur = node("column")
        for _ in range(70):
            kid = node("column"); cur["children"] = [kid]; cur = kid
        with self.assertRaises(ValueError):
            h.enc_node(deep)
    def test_truncated_node(self):
        full = h.enc_node(node("column", "r", {"gap": 8}, None, [node(text="x")]))
        for cut in range(len(full)):
            with self.assertRaises(ValueError):
                h.dec_node(full[:cut])

class TestDiffs(unittest.TestCase):
    def setUp(self):
        self.tree = node("column", "root", children=[
            node(nid="count", text="Count: 0"),
            node("list", "items", children=[node("item", text="a")])])
    def test_unknown_op_rejects_whole_diff(self):
        raw = bytes.fromhex("010874656c65706f727405636f756e74040178")
        with self.assertRaises(h.ProtocolError) as cm:
            h.dec_ops(raw)
        self.assertEqual(cm.exception.code, "diff_conflict")
        before = copy.deepcopy(self.tree)
        with self.assertRaises(h.ProtocolError):
            h.apply_ops(self.tree, [("set_text", "count", "x"),
                                    ("teleport", "count", "y")])
        self.assertEqual(self.tree, before)
    def test_apply_is_atomic(self):
        before = copy.deepcopy(self.tree)
        with self.assertRaises(h.ProtocolError) as cm:
            h.apply_ops(self.tree, [("set_text", "count", "Count: 9"),
                                    ("set_text", "missing", "x")])
        self.assertEqual(cm.exception.code, "unknown_node")
        self.assertEqual(self.tree, before)
        # replace_children that would duplicate an existing id: conflict, intact
        with self.assertRaises(h.ProtocolError) as cm:
            h.apply_ops(self.tree, [("replace_children", "items",
                                     [node("item", "count", text="dup")])])
        self.assertEqual(cm.exception.code, "diff_conflict")
        self.assertEqual(self.tree, before)
    def test_op_shapes(self):
        bad_ops = [[("set_text", "count", 42)],
                   [("set_text", "", "x")],
                   [("set_prop", "count", ["only-key"])],
                   [("set_prop", "count", [42, True])],
                   [("set_prop", "count", "disabled")],
                   [("replace_root", "root", node())],
                   [("replace_children", "items", "nope")]]
        for ops in bad_ops:
            with self.assertRaises(ValueError, msg=str(ops)):
                h.apply_ops(self.tree, ops)
            with self.assertRaises(ValueError, msg=str(ops)):
                h.enc_ops(ops)
        with self.assertRaises(h.ProtocolError):
            h.dec_ops(h.enc_varint(h.MAX_DIFF_OPS + 1))
    def test_later_op_targets_created_node_and_zero_ops(self):
        ops = [("replace_children", "items", [node("item", "i1", text="x")]),
               ("set_text", "i1", "y")]
        got = h.apply_ops(self.tree, h.dec_ops(h.enc_ops(ops))[0])
        self.assertEqual(h.find_node(got, "i1")["text"], "y")
        self.assertEqual(h.apply_ops(self.tree, []), self.tree)
        self.assertEqual(h.dec_ops(b"\x00")[0], [])
    def test_diff_equivalence_prop_removal(self):
        old = node("button", "b", {"disabled": True, "tone": "primary"}, "Go")
        new = node("button", "b", {"tone": "primary"}, "Go")
        self.assertEqual(h.apply_ops(old, h.diff_trees(old, new)), new)
    def test_golden_bytes_unchanged(self):
        ops = [("set_text", "count", "Count: 1")]
        self.assertEqual(len(h.enc_frame(h.DIFF, h.enc_ops(ops))), 31)
        self.assertEqual(h.enc_frame(h.EVENT, h.enc_str("inc") + b"\x00").hex(),
                         "485401070503696e6300")

class TestMarkup(unittest.TestCase):
    def test_comment_inside_string(self):
        tree = h.parse_markup('page { text "see https://example.tok // now" }')
        self.assertEqual(tree["children"][0]["text"],
                         "see https://example.tok // now")
        tree = h.parse_markup('// lead\npage { // inner\n text "x" } // tail')
        self.assertEqual(tree["children"][0]["text"], "x")
    def test_nested_for_render(self):
        tpl = h.parse_markup(
            'page { for row in rows { row { for cell in row { text "{cell}" } } } }')
        got = h.render_tree(tpl, {"rows": [[1, 2], [3]]})
        texts = [c["text"] for r in got["children"] for c in r["children"]]
        self.assertEqual(texts, ["1", "2", "3"])
    def test_errors_are_value_errors(self):
        bad = ["", "   ", "// only a comment", "page {", "page }", "page {} page {}",
               'page { text "unterminated }', "page { for x xs { text \"a\" } }",
               "page { for in xs { } }", "page { for x in { } }",
               "page { 123 }", "Page {}", "page { if true { text \"a\" } }",
               "page { text \"a\" gap=1 }",        # prop after text
               "page { button disabled \"Go\" }",   # bare prop
               "page { text id=1 \"a\" }",          # numeric id
               "page { text gap=1 gap=2 \"a\" }",   # duplicate prop
               "page { text id=a \"x\" text id=a \"y\" }",  # duplicate id
               "page { text gap=12abc \"a\" }",     # bad literal
               "page { text gap={n} \"a\" }",       # typed-interp roadmap
               "\ufeffpage {}", "page { text \"bad \\q escape\" }"]
        for src in bad:
            with self.assertRaises(ValueError, msg=src):
                h.parse_markup(src)
    def test_markup_limits(self):
        deep = "page { " + "column { " * 70 + "} " * 70 + "}"
        with self.assertRaises(ValueError):
            h.parse_markup(deep)
        nested_for = "page { " + "for x in xs { " * 70 + "} " * 70 + "}"
        with self.assertRaises(ValueError):
            h.parse_markup(nested_for)
        many_props = "page " + " ".join(f"p{i}={i}" for i in range(65)) + " {}"
        with self.assertRaises(ValueError):
            h.parse_markup(many_props)
    def test_render_errors_and_types(self):
        with self.assertRaises(ValueError):  # missing collection
            h.render_tree(h.parse_markup('page { for x in xs { text "{x}" } }'), {})
        with self.assertRaises(ValueError):  # string is not a collection
            h.render_tree(h.parse_markup('page { for x in xs { text "{x}" } }'),
                          {"xs": "abc"})
        with self.assertRaises(ValueError):  # missing interpolation name
            h.render_tree(h.parse_markup('page { text "{nope}" }'), {})
        with self.assertRaises(ValueError):  # list interpolation
            h.render_tree(h.parse_markup('page { text "{xs}" }'), {"xs": [1]})
        got = h.render_tree(h.parse_markup('page { text "{b} {f}" }'),
                            {"b": True, "f": 3.0})
        self.assertEqual(got["children"][0]["text"], "true 3.0")
        got = h.render_tree(h.parse_markup('page { text "" }'), {})
        self.assertEqual(got["children"][0]["text"], "")
        with self.assertRaises(ValueError):  # duplicate rendered ids via for
            h.render_tree(h.parse_markup(
                'page { for x in xs { text id=same "{x}" } }'), {"xs": [1, 2]})
        with self.assertRaises(ValueError):  # expansion over children cap
            h.render_tree(h.parse_markup(
                'page { for x in xs { item "{x}" } }'), {"xs": list(range(1001))})

class TestScript(unittest.TestCase):
    def run_script(self, src, handler="f", inputs=None):
        s = h.Script(src)
        s.run(handler, inputs or {})
        return s
    def test_no_eval_leak(self):
        for expr in ("s.upper()", "x.__class__", "x.real", "open('f')",
                     "__import__('os')", "len", "input", "x[0].bit_length()",
                     "true and false", "1; 2", "x = 1", "[x for x in y]"):
            with self.assertRaises(ValueError, msg=expr):
                h.eval_expr(expr, {"s": "a", "x": 1, "y": [1]}, {})
        for src in ("state n: i64 = 0; fn f() { n = open('x'); }",
                    "state s: str = 'a';".replace("'", '"') +
                    " fn f() { s = s.upper(); }",
                    "import os;", "state n: i64 = 0; fn f() { while true { } }",
                    "state n: i64 = 0; fn f() { for x in xs { n = 1; } }"):
            with self.assertRaises(ValueError, msg=src):
                h.Script(src)
    def test_logic_and_else(self):
        self.assertTrue(h.eval_expr("true && !false || false", {}, {}))
        self.assertFalse(h.eval_expr("false && (1 / 0 == 0)", {}, {}))
        self.assertTrue(h.eval_expr("true || (1 / 0 == 0)", {}, {}))
        s = self.run_script(
            "state n: i64 = 0; fn f() { if n > 0 { n = 1; } else { n = 2; } }")
        self.assertEqual(s.state["n"], 2)
        s = self.run_script(
            "state n: i64 = 5; fn f() { if n > 0 { if n > 3 { n = 9; } "
            "else { n = 7; } } else { n = 2; } }")
        self.assertEqual(s.state["n"], 9)
        with self.assertRaises(ValueError):
            h.eval_expr("1 < 2 < 3", {}, {})
        with self.assertRaises(ValueError):
            h.eval_expr("1 && true", {}, {})
        with self.assertRaises(ValueError):
            h.eval_expr("!1", {}, {})
    def test_strings_with_comment_and_braces(self):
        s = self.run_script(
            'state s: str = ""; fn f() { s = "a // b; } { c"; }')
        self.assertEqual(s.state["s"], "a // b; } { c")
    def test_arithmetic_rules(self):
        self.assertEqual(h.eval_expr("-7 / 2", {}, {}), -3)
        self.assertEqual(h.eval_expr("-7 % 2", {}, {}), -1)
        self.assertEqual(h.eval_expr("7 % -2", {}, {}), 1)
        self.assertEqual(h.eval_expr("1 + 0.5", {}, {}), 1.5)
        for expr, code in (("9223372036854775807 + 1", "E_OVERFLOW"),
                           ("1 / 0", "E_DIV_ZERO"), ("1 % 0", "E_DIV_ZERO"),
                           ("true + 1", "E_SCRIPT_TYPE"),
                           ('"a" - "b"', "E_SCRIPT_TYPE"),
                           ("xs[-1]", "E_BOUNDS"), ("xs[5]", "E_BOUNDS")):
            with self.assertRaises(h.ScriptError) as cm:
                h.eval_expr(expr, {"xs": [1, 2]}, {})
            self.assertEqual(cm.exception.code, code, expr)
        s = self.run_script(
            "state n: i64 = 10; fn f() { n *= 3; n /= 4; n %= 5; }")
        self.assertEqual(s.state["n"], 2)
    def test_state_types_and_decls(self):
        bad = ["state n: i64 = 0; state n: i64 = 1;",
               "state n: i64 = 0; fn n() { }",
               "state n: i64 = 0; fn f(x) { n = 1; }",
               "state n: i64 = 1 + 2;",
               "state n: i64 = \"x\";",
               "state persist n: i64 = 0;",
               "state n: i64 = 0; fn f() { m = 1; }",
               "state n: i64 = 0; fn f() { n = m; }",
               "state xs: [str] = [1];",
               "state __x: i64 = 0;"]
        for src in bad:
            with self.assertRaises(ValueError, msg=src):
                h.Script(src)
        s = self.run_script("state f: f64 = 1; fn g() { f = 2; }", "g")
        self.assertEqual(s.state["f"], 2.0)
        self.assertIsInstance(s.state["f"], float)
        with self.assertRaises(ValueError):  # append wrong element type
            self.run_script('state xs: [str] = []; fn f() { xs.append(1); }')
        with self.assertRaises(ValueError):  # assign wrong type, rolled back
            s2 = h.Script('state n: i64 = 3; fn f() { n = "x"; }')
            s2.run("f", {})
        self.assertEqual(s2.state["n"], 3)
    def test_atomic_rollback(self):
        s = h.Script("state n: i64 = 1; state xs: [i64] = [1];"
                     " fn f() { n = 99; xs.append(2); n = n / 0; }")
        with self.assertRaises(h.ScriptError):
            s.run("f", {})
        self.assertEqual(s.state, {"n": 1, "xs": [1]})
    def test_fuel_cap(self):
        body = " ".join("n += 1;" for _ in range(200))
        s = h.Script(f"state n: i64 = 0; fn f() {{ {body} }}")
        s.fuel_limit = 50
        with self.assertRaises(h.ScriptError) as cm:
            s.run("f", {})
        self.assertEqual(cm.exception.code, "E_FUEL")
        self.assertEqual(s.state["n"], 0)  # rolled back
        # string-growth bomb is fuel/memory bounded, not unbounded
        s = h.Script('state s: str = "x"; fn f() { s = s + s; }')
        for _ in range(30):
            try:
                s.run("f", {})
            except h.ScriptError:
                break
        self.assertLessEqual(len(s.state["s"]), h.MAX_STATE_STRING)
    def test_inputs(self):
        s = h.Script('state s: str = ""; fn f() { s = input.name; }')
        with self.assertRaises(h.ScriptError) as cm:
            s.run("f", {})
        self.assertEqual(cm.exception.code, "E_INPUT_TYPE")
        s.run("f", {"name": "erin"})
        self.assertEqual(s.state["s"], "erin")
        with self.assertRaises(KeyError):
            s.run("nope", {})
        with self.assertRaises(ValueError):
            s.run("f", {"name": object()})
    def test_len_and_index(self):
        self.assertEqual(h.eval_expr("len(xs) + xs[1]", {"xs": [10, 20]}, {}), 22)
        self.assertEqual(h.eval_expr('len("héllo")', {}, {}), 5)

class TestSiteChecks(unittest.TestCase):
    def test_cross_checks(self):
        with self.assertRaises(ValueError):  # unbound handler
            h.Site('page { button id=b on_click=nope "x" }',
                   "state n: i64 = 0; fn f() { n = 1; }")
        with self.assertRaises(ValueError):  # input with no field node
            h.Site('page { button id=b on_click=f "x" }',
                   'state s: str = ""; fn f() { s = input.ghost; }')
        with self.assertRaises(ValueError):  # undeclared interpolation
            h.Site('page { text "{ghost}" }', "state n: i64 = 0;")
        with self.assertRaises(ValueError):  # for over non-list
            h.Site('page { for x in n { text "{x}" } }', "state n: i64 = 0;")

MARKUP = """
page title="T" {
  column {
    text id=count "Count: {count}"
    input id=name placeholder="Name"
    button id=inc on_click=inc "+1"
    button id=boom on_click=boom "Boom"
    button id=save on_click=save "Save"
  }
}
"""
SCRIPT = """
state count: i64 = 0;
state saved: str = "";
fn inc() { count += 1; }
fn boom() { count = 99; count = count / 0; }
fn save() { saved = input.name; }
fn hidden() { count = 42; }
"""

def start_server():
    box = {}
    threading.Thread(target=h.serve, args=(h.Site(MARKUP, SCRIPT),),
                     kwargs={"ready": lambda p: box.update(p=p)},
                     daemon=True).start()
    while "p" not in box:
        time.sleep(0.01)
    return box["p"]

class TestSessionWire(unittest.TestCase):
    def raw_client(self):
        sock = socket.create_connection(("127.0.0.1", start_server()))
        self.addCleanup(sock.close)
        sock.sendall(h.enc_frame(h.HELLO))
        ftype, _, _ = h.read_frame(sock)
        self.assertEqual(ftype, h.HELLO)
        return sock
    def recv_error(self, sock):
        ftype, payload, _ = h.read_frame(sock)
        self.assertEqual(ftype, h.ERROR)
        return h.dec_str(payload, 0)[0]
    def test_handler_not_in_tree_rejected_stays_open(self):
        sock = self.raw_client()
        sock.sendall(h.enc_frame(h.EVENT, h.enc_str("hidden") + b"\x00"))
        self.assertTrue(self.recv_error(sock).startswith("handler_unknown:"))
        sock.sendall(h.enc_frame(h.PING))
        self.assertEqual(h.read_frame(sock)[0], h.PONG)
    def test_allocated_and_experimental_frames(self):
        sock = self.raw_client()
        sock.sendall(h.enc_frame(11, b"abc"))  # MANIFEST: wrong role here
        self.assertTrue(self.recv_error(sock).startswith("unsupported_frame:"))
        sock.sendall(h.enc_frame(200, b"skip me") + h.enc_frame(h.PING))
        self.assertEqual(h.read_frame(sock)[0], h.PONG)
    def test_malformed_closes(self):
        for frame in (h.enc_frame(h.GET, b"x"),                    # GET payload
                      h.enc_frame(h.PING, b"x"),                   # PING payload
                      h.enc_frame(h.HELLO),                        # second HELLO
                      h.enc_frame(h.EVENT, h.enc_str("inc") + b"\x00zz")):  # trailing
            sock = self.raw_client()
            sock.sendall(frame)
            self.assertTrue(self.recv_error(sock).startswith("malformed:"), frame.hex())
            self.assertEqual(sock.recv(1), b"")  # stream-fatal: closed
            sock.close()
    def test_event_input_order_and_type(self):
        sock = self.raw_client()
        payload = (h.enc_str("save") + b"\x02"
                   + h.enc_str("z") + h.enc_value(1)
                   + h.enc_str("a") + h.enc_value(2))  # unsorted keys
        sock.sendall(h.enc_frame(h.EVENT, payload))
        self.assertTrue(self.recv_error(sock).startswith("malformed:"))
        sock = self.raw_client()
        payload = h.enc_str("save") + b"\x01" + h.enc_str("name") + h.enc_value(7)
        sock.sendall(h.enc_frame(h.EVENT, payload))
        self.assertIn("E_INPUT_TYPE", self.recv_error(sock))
        sock.sendall(h.enc_frame(h.PING))  # semantic error: still open
        self.assertEqual(h.read_frame(sock)[0], h.PONG)
    def test_handler_trap_rolls_back_over_wire(self):
        c = h.Client("127.0.0.1", start_server())
        self.addCleanup(c.close)
        c.open()
        c.click("inc")
        with self.assertRaises(RuntimeError):
            c.click("boom")
        self.assertEqual(h.find_node(c.tree, "count")["text"], "Count: 1")
        c.click("inc")  # server state also still 1, so this lands on 2
        self.assertEqual(h.find_node(c.tree, "count")["text"], "Count: 2")
    def test_client_sorts_event_inputs(self):
        c = h.Client("127.0.0.1", start_server())
        self.addCleanup(c.close)
        c.open()
        c.inputs["zzz_unknown"] = 1      # inserted first, sorts last; ignored
        c.inputs["name"] = "erin"
        c.click("save")                  # canonical order or server rejects
        c.click("inc")
        self.assertEqual(h.find_node(c.tree, "count")["text"], "Count: 1")

if __name__ == "__main__":
    unittest.main()
