import os, sys, threading, time, unittest
sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
import hypertok as h

HERE = os.path.dirname(os.path.abspath(__file__))
MARKUP = open(os.path.join(HERE, "../examples/counter.htok")).read()
SCRIPT = open(os.path.join(HERE, "../examples/counter.tok")).read()

class TestProtocol(unittest.TestCase):
    def test_value_roundtrip(self):
        for v in [None, True, False, 0, -123456, 2**40, 3.25, "héllo", [1, "a", [True]]]:
            got, pos = h.dec_value(h.enc_value(v), 0)
            self.assertEqual(got, v)
    def test_node_roundtrip(self):
        site = h.Site(MARKUP, SCRIPT)
        _, tree = site.session()
        got, _ = h.dec_node(h.enc_node(tree))
        self.assertEqual(got, tree)
    def test_binary_smaller_than_json(self):
        import json
        _, tree = h.Site(MARKUP, SCRIPT).session()
        self.assertLess(len(h.enc_node(tree)), len(json.dumps(tree).encode()))

class TestMarkupScript(unittest.TestCase):
    def test_render_and_handlers(self):
        site = h.Site(MARKUP, SCRIPT)
        script, tree = site.session()
        self.assertEqual(h.find_node(tree, "count")["text"], "Count: 0")
        script.run("inc", {}); script.run("inc", {}); script.run("dec", {})
        tree = h.render_tree(site.template, script.state)
        self.assertEqual(h.find_node(tree, "count")["text"], "Count: 1")
        script.run("add", {"new_item": "x"})
        script.run("add", {"new_item": ""})  # empty rejected by handler
        self.assertEqual(script.state["items"], ["first item", "x"])
    def test_diff_is_small(self):
        site = h.Site(MARKUP, SCRIPT)
        script, tree = site.session()
        script.run("inc", {})
        new = h.render_tree(site.template, script.state)
        ops = h.diff_trees(tree, new)
        self.assertEqual(ops, [("set_text", "count", "Count: 1")])
        self.assertLess(len(h.enc_frame(h.DIFF, h.enc_ops(ops))), 40)
        self.assertEqual(h.apply_ops(tree, ops), new)

class TestRegistry(unittest.TestCase):
    def test_xxx_gate(self):
        r = h.Registry()
        r.register("counter.tok", "127.0.0.1", 7788)
        r.register("adults.xxx", "127.0.0.1", 7789)
        self.assertEqual(r.resolve("counter.tok"), ("127.0.0.1", 7788))
        with self.assertRaises(PermissionError): r.resolve("adults.xxx")
        with self.assertRaises(PermissionError): r.resolve("adults.xxx", "erin.forged")
        self.assertEqual(r.resolve("adults.xxx", r.issue_age_token("erin")),
                         ("127.0.0.1", 7789))
    def test_bad_names_and_tamper(self):
        r = h.Registry()
        with self.assertRaises(ValueError): r.register("evil.com", "1.2.3.4", 80)
        r.register("counter.tok", "127.0.0.1", 7788)
        r.records["counter.tok"]["host"] = "6.6.6.6"
        with self.assertRaises(ValueError): r.resolve("counter.tok")

class TestEndToEnd(unittest.TestCase):
    def test_counter_and_list_over_wire(self):
        box = {}
        threading.Thread(target=h.serve, args=(h.Site(MARKUP, SCRIPT),),
                         kwargs={"ready": lambda p: box.update(p=p)},
                         daemon=True).start()
        while "p" not in box: time.sleep(0.01)
        c = h.Client("127.0.0.1", box["p"]); c.open()
        for _ in range(3): c.click("inc")
        self.assertEqual(h.find_node(c.tree, "count")["text"], "Count: 3")
        c.inputs["new_item"] = "ship it"; c.click("add")
        items = h.find_node(c.tree, "items")["children"]
        self.assertEqual([i["text"] for i in items], ["first item", "ship it"])
        self.assertLess(c.wire_bytes, 1000)  # whole session, both directions
        c.close()

if __name__ == "__main__":
    unittest.main()
