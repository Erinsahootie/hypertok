#!/usr/bin/env python3
"""HyperTok prototype v0 — a lean alternative web stack.

Reference implementation in Python stdlib only. The wire protocol, markup,
and scripting subset are language-agnostic by design; a Tok/Rust port is the
intended production path (see SPEC.md). Nothing here depends on HTML, CSS,
JavaScript, HTTP, or DNS. Transport is plain TCP (TLS is a deployment wrap).
"""
import hashlib, hmac, json, re, socket, struct, sys, threading

# ---------------------------------------------------------------- protocol
# Frame: magic "HT" | version u8 | type u8 | payload-len varint | payload
MAGIC, VERSION = b"HT", 1
HELLO, RESOLVE, RESOLVED, GET, TREE, DIFF, EVENT, ERROR, PING, PONG = range(1, 11)
FRAME_NAMES = {v: k for k, v in list(globals().items()) if k.isupper() and isinstance(v, int)}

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
    return buf[pos:pos+n].decode(), pos + n

# Typed value: tag u8  0 null 1 bool 2 int(zigzag varint) 3 float64 4 str 5 list
def enc_value(v):
    if v is None: return b"\x00"
    if isinstance(v, bool): return b"\x01" + bytes([v])
    if isinstance(v, int): return b"\x02" + enc_varint((v << 1) ^ (v >> 63))
    if isinstance(v, float): return b"\x03" + struct.pack(">d", v)
    if isinstance(v, str): return b"\x04" + enc_str(v)
    if isinstance(v, list): return b"\x05" + enc_varint(len(v)) + b"".join(enc_value(x) for x in v)
    raise TypeError(type(v))

def dec_value(buf, pos):
    tag = buf[pos]; pos += 1
    if tag == 0: return None, pos
    if tag == 1: return bool(buf[pos]), pos + 1
    if tag == 2:
        n, pos = dec_varint(buf, pos); return (n >> 1) ^ -(n & 1), pos
    if tag == 3: return struct.unpack(">d", buf[pos:pos+8])[0], pos + 8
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
    """Returns (type, payload, total_wire_bytes) or None on clean close."""
    head = _recvn(sock, 4)
    if not head: return None
    if head[:2] != MAGIC: raise ValueError("bad magic — not HyperTok")
    if head[2] != VERSION: raise ValueError(f"unsupported version {head[2]}")
    ftype, first = head[3], _recvn(sock, 1)
    raw, pos = first, 0
    while raw[-1] & 0x80: raw += _recvn(sock, 1)
    length, _ = dec_varint(raw, 0)
    payload = _recvn(sock, length) if length else b""
    return ftype, payload, 4 + len(raw) + length

def _recvn(sock, n):
    buf = b""
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            if buf: raise ConnectionError("truncated frame")
            return b""
        buf += chunk
    return buf

# ------------------------------------------------------------ component tree
# Node = {"tag": str, "id": str, "props": {k: value}, "text": str|None,
#         "children": [Node]}
TAGS = ["page","column","row","heading","text","button","input","list","item","image","link","spacer"]

def enc_node(node):
    out = bytearray()
    out += enc_varint(TAGS.index(node["tag"]) if node["tag"] in TAGS else 255)
    if node["tag"] not in TAGS: out += enc_str(node["tag"])
    out += enc_str(node.get("id", ""))
    props = node.get("props", {})
    out += enc_varint(len(props))
    for k in sorted(props): out += enc_str(k) + enc_value(props[k])
    text = node.get("text")
    out += enc_value(text)
    kids = node.get("children", [])
    out += enc_varint(len(kids))
    for c in kids: out += enc_node(c)
    return bytes(out)

def dec_node(buf, pos=0):
    ti, pos = dec_varint(buf, pos)
    tag = TAGS[ti] if ti < len(TAGS) else None
    if tag is None: tag, pos = dec_str(buf, pos)
    nid, pos = dec_str(buf, pos)
    nprops, pos = dec_varint(buf, pos); props = {}
    for _ in range(nprops):
        k, pos = dec_str(buf, pos); v, pos = dec_value(buf, pos); props[k] = v
    text, pos = dec_value(buf, pos)
    nkids, pos = dec_varint(buf, pos); kids = []
    for _ in range(nkids):
        c, pos = dec_node(buf, pos); kids.append(c)
    return {"tag": tag, "id": nid, "props": props, "text": text, "children": kids}, pos

def find_node(node, nid):
    if node.get("id") == nid: return node
    for c in node.get("children", []):
        hit = find_node(c, nid)
        if hit: return hit
    return None

def diff_trees(old, new, path=""):
    """Patch ops: (op, id, value). Ops: set_text, set_prop, replace_children.
    Keyed by node id; unkeyed structural change falls back to replace_children
    on the nearest keyed ancestor. Deliberately tiny — this is the point."""
    ops = []
    def walk(o, n):
        if o is None or n is None or o["tag"] != n["tag"]:
            return False
        if o.get("text") != n.get("text"):
            if not n.get("id"): return False
            ops.append(("set_text", n["id"], n.get("text")))
        for k, v in n.get("props", {}).items():
            if o.get("props", {}).get(k) != v:
                if not n.get("id"): return False
                ops.append(("set_prop", n["id"], [k, v]))
        oc, nc = o.get("children", []), n.get("children", [])
        if len(oc) != len(nc):
            if not n.get("id"): return False
            ops.append(("replace_children", n["id"], nc)); return True
        for a, b in zip(oc, nc):
            if not walk(a, b):
                if not n.get("id"): return False
                ops.append(("replace_children", n["id"], nc)); return True
        return True
    if not walk(old, new):
        return [("replace_root", "", new)]
    return ops

def enc_ops(ops):
    out = bytearray(enc_varint(len(ops)))
    for op, nid, val in ops:
        out += enc_str(op) + enc_str(nid)
        if op == "replace_children":
            out += enc_varint(len(val))
            for c in val: out += enc_node(c)
        elif op == "replace_root":
            out += enc_node(val)
        else:
            out += enc_value(val)
    return bytes(out)

def dec_ops(buf, pos=0):
    n, pos = dec_varint(buf, pos); ops = []
    for _ in range(n):
        op, pos = dec_str(buf, pos); nid, pos = dec_str(buf, pos)
        if op == "replace_children":
            k, pos = dec_varint(buf, pos); kids = []
            for _ in range(k):
                c, pos = dec_node(buf, pos); kids.append(c)
            ops.append((op, nid, kids))
        elif op == "replace_root":
            node, pos = dec_node(buf, pos); ops.append((op, nid, node))
        else:
            v, pos = dec_value(buf, pos); ops.append((op, nid, v))
    return ops, pos

def apply_ops(root, ops):
    for op, nid, val in ops:
        if op == "replace_root": root = val; continue
        node = find_node(root, nid)
        if node is None: continue
        if op == "set_text": node["text"] = val
        elif op == "set_prop": node["props"][val[0]] = val[1]
        elif op == "replace_children": node["children"] = val
    return root

# ------------------------------------------------------------------- markup
# .htok:  tag [id=x] [prop=value ...] ["text"] [{ children | for v in xs {..} }]
TOKEN_RE = re.compile(r'"(?:[^"\\]|\\.)*"|[{}=]|[^\s{}="]+')

def parse_markup(src):
    toks = TOKEN_RE.findall(re.sub(r"//[^\n]*", "", src))
    pos = 0
    def peek(): return toks[pos] if pos < len(toks) else None
    def take():
        nonlocal pos; t = toks[pos]; pos += 1; return t
    def parse_node():
        tag = take()
        node = {"tag": tag, "id": "", "props": {}, "text": None, "children": []}
        while peek() not in (None, "{", "}"):
            t = peek()
            if t.startswith('"'):
                take(); node["text"] = json.loads(t); break
            if pos + 1 < len(toks) and toks[pos + 1] == "=":
                take(); take(); v = take()
                val = json.loads(v) if v.startswith('"') else _literal(v)
                if t == "id": node["id"] = str(val)
                else: node["props"][t] = val
            else:
                break  # next sibling tag
        if peek() == "{":
            take()
            while peek() != "}":
                if peek() == "for":
                    take(); var = take(); assert take() == "in"; coll = take()
                    assert take() == "{"
                    body = []
                    while peek() != "}": body.append(parse_node())
                    take()
                    node["children"].append({"tag": "__for__", "id": "", "props": {},
                                             "text": None, "var": var, "coll": coll,
                                             "children": body})
                else:
                    node["children"].append(parse_node())
            take()
        return node
    root = parse_node()
    if pos != len(toks): raise ValueError("trailing tokens in markup")
    return root

def _literal(v):
    if v in ("true", "false"): return v == "true"
    try: return int(v)
    except ValueError: pass
    try: return float(v)
    except ValueError: return v

def render_tree(template, state):
    """Expand {expr} text, for-loops, and prop expressions against state."""
    def interp(s, scope):
        return re.sub(r"\{([^{}]+)\}", lambda m: str(eval_expr(m.group(1).strip(), state, scope)), s)
    def walk(node, scope):
        if node["tag"] == "__for__":
            out = []
            for item in state.get(node["coll"], []):
                s2 = dict(scope, **{node["var"]: item})
                out += [walk(c, s2) for c in node["children"]]
            return out
        props = {}
        for k, v in node["props"].items():
            props[k] = interp(v, scope) if isinstance(v, str) and "{" in v else v
        kids = []
        for c in node["children"]: kids += walk(c, scope) if c["tag"] == "__for__" else [walk(c, scope)]
        return {"tag": node["tag"], "id": node["id"], "props": props,
                "text": interp(node["text"], scope) if node["text"] else None,
                "children": kids}
    return walk(template, {})

# ------------------------------------------------------------- Tok scripting
# Subset: state decls, fn handlers, assignment/+=/-=, list.append, if/else,
# expressions over state + input.<id>. No imports, no I/O, no loops over
# unbounded data — handlers must terminate fast (capability sandbox by design).
class Script:
    def __init__(self, src):
        self.state, self.handlers = {}, {}
        src = re.sub(r"//[^\n]*", "", src)
        for m in re.finditer(r"state\s+(\w+)(?:\s*:\s*[^=;]+)?\s*=\s*([^;]+);", src):
            self.state[m.group(1)] = eval_expr(m.group(2).strip(), {}, {})
        for m in re.finditer(r"fn\s+(\w+)\s*\(\)\s*\{", src):
            body, depth, i = [], 1, m.end()
            while depth:
                c = src[i]; depth += (c == "{") - (c == "}")
                if depth: body.append(c)
                i += 1
            self.handlers[m.group(1)] = "".join(body)

    def run(self, name, inputs):
        if name not in self.handlers: raise KeyError(f"no handler {name}")
        _exec_block(self.handlers[name], self.state, inputs)

def _exec_block(src, state, inputs):
    for stmt in _split_stmts(src):
        stmt = stmt.strip()
        if not stmt: continue
        m = re.match(r"if\s+(.+?)\s*\{(.*)\}\s*(?:else\s*\{(.*)\})?$", stmt, re.S)
        if m:
            branch = m.group(2) if eval_expr(m.group(1), state, inputs) else (m.group(3) or "")
            _exec_block(branch, state, inputs); continue
        m = re.match(r"(\w+)\.append\((.+)\)$", stmt, re.S)
        if m:
            state[m.group(1)].append(eval_expr(m.group(2), state, inputs)); continue
        m = re.match(r"(\w+)\s*(\+|-)?=\s*(.+)$", stmt, re.S)
        if m:
            val = eval_expr(m.group(3), state, inputs)
            if m.group(2) == "+": state[m.group(1)] += val
            elif m.group(2) == "-": state[m.group(1)] -= val
            else: state[m.group(1)] = val
            continue
        raise ValueError(f"unsupported statement: {stmt!r}")

def _split_stmts(src):
    out, depth, cur = [], 0, ""
    for c in src:
        cur += c
        depth += (c == "{") - (c == "}")
        if depth == 0 and c in ";}":
            out.append(cur.rstrip(";")); cur = ""
    if cur.strip(): out.append(cur)
    # re-join "} else {" splits
    merged = []
    for s in out:
        if merged and s.strip().startswith("else"):
            merged[-1] += s
        else: merged.append(s)
    return merged

_EXPR_OK = re.compile(r"^[\w\s\.\+\-\*/%<>=!\(\)\[\],\"']+$")
def eval_expr(expr, state, inputs):
    if not _EXPR_OK.match(expr): raise ValueError(f"bad expression {expr!r}")
    env = dict(state)
    if isinstance(inputs, dict) and inputs and all(not k.startswith("input") for k in inputs):
        # render scope (loop vars) or handler inputs — expose both ways
        env.update(inputs)
    env["input"] = _Inputs(inputs if isinstance(inputs, dict) else {})
    env["len"] = len
    return eval(expr.replace("&&", " and ").replace("||", " or ")
                .replace("true", "True").replace("false", "False"),
                {"__builtins__": {}}, env)

class _Inputs:
    def __init__(self, d): self._d = d
    def __getattr__(self, k): return self._d.get(k, "")

# ------------------------------------------------------------------ registry
# Own namespace, no DNS/ICANN. Records are HMAC-signed by the registry key
# (prototype stand-in for a public-key signature). .xxx names resolve only
# with a valid age-verification token; the browser enforces, sites can't opt out.
class Registry:
    def __init__(self, secret=b"hypertok-dev-secret"):
        self.secret, self.records = secret, {}
    def _sign(self, name, host, port):
        return hmac.new(self.secret, f"{name}|{host}|{port}".encode(), hashlib.sha256).hexdigest()
    def register(self, name, host, port):
        if not re.fullmatch(r"[a-z0-9-]+\.(tok|xxx)", name):
            raise ValueError("names are <label>.tok or <label>.xxx")
        self.records[name] = {"host": host, "port": port, "sig": self._sign(name, host, port)}
        return self.records[name]
    def issue_age_token(self, subject):
        mac = hmac.new(self.secret, f"age18:{subject}".encode(), hashlib.sha256).hexdigest()
        return f"{subject}.{mac}"
    def age_token_ok(self, token):
        if not token or "." not in token: return False
        subject, mac = token.rsplit(".", 1)
        return hmac.compare_digest(mac, hmac.new(self.secret, f"age18:{subject}".encode(), hashlib.sha256).hexdigest())
    def resolve(self, name, age_token=""):
        rec = self.records.get(name)
        if not rec: raise KeyError(f"unknown name {name}")
        if rec["sig"] != self._sign(name, rec["host"], rec["port"]):
            raise ValueError("record signature mismatch")
        if name.endswith(".xxx") and not self.age_token_ok(age_token):
            raise PermissionError(f"{name} is .xxx — age-verified identity token required")
        return rec["host"], rec["port"]

# -------------------------------------------------------------------- server
class Site:
    def __init__(self, markup_src, script_src):
        self.template = parse_markup(markup_src)
        self.script_src = script_src
    def session(self):
        script = Script(self.script_src)
        return script, render_tree(self.template, script.state)

def serve(site, host="127.0.0.1", port=0, ready=None):
    srv = socket.socket(); srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind((host, port)); srv.listen(8)
    if ready: ready(srv.getsockname()[1])
    while True:
        conn, _ = srv.accept()
        threading.Thread(target=_session, args=(site, conn), daemon=True).start()

def _session(site, conn):
    try:
        script, tree = site.session()
        while True:
            frame = read_frame(conn)
            if frame is None: break
            ftype, payload, _ = frame
            if ftype == HELLO:
                conn.sendall(enc_frame(HELLO, enc_str("hypertok/1")))
            elif ftype == GET:
                conn.sendall(enc_frame(TREE, enc_node(tree)))
            elif ftype == EVENT:
                pos = 0
                handler, pos = dec_str(payload, pos)
                n, pos = dec_varint(payload, pos); inputs = {}
                for _ in range(n):
                    k, pos = dec_str(payload, pos); v, pos = dec_value(payload, pos)
                    inputs[k] = v
                try:
                    script.run(handler, inputs)
                except Exception as e:
                    conn.sendall(enc_frame(ERROR, enc_str(str(e)))); continue
                new = render_tree(site.template, script.state)
                ops = diff_trees(tree, new); tree = new
                conn.sendall(enc_frame(DIFF, enc_ops(ops)))
            elif ftype == PING:
                conn.sendall(enc_frame(PONG))
            else:
                conn.sendall(enc_frame(ERROR, enc_str(f"unknown frame {ftype}")))
    except (ConnectionError, ValueError):
        pass
    finally:
        conn.close()

# -------------------------------------------------------------------- client
class Client:
    def __init__(self, host, port):
        self.sock = socket.create_connection((host, port))
        self.tree, self.wire_bytes, self.inputs = None, 0, {}
    def _send(self, ftype, payload=b""):
        data = enc_frame(ftype, payload); self.wire_bytes += len(data)
        self.sock.sendall(data)
    def _recv(self):
        ftype, payload, n = read_frame(self.sock); self.wire_bytes += n
        if ftype == ERROR: raise RuntimeError(dec_str(payload, 0)[0])
        return ftype, payload
    def open(self):
        self._send(HELLO); self._recv()
        self._send(GET)
        ftype, payload = self._recv()
        assert ftype == TREE
        self.tree, _ = dec_node(payload)
        return self.tree
    def click(self, node_id):
        node = find_node(self.tree, node_id)
        if node is None: raise KeyError(f"no node #{node_id}")
        handler = node["props"].get("on_click")
        if not handler: raise ValueError(f"#{node_id} has no on_click")
        payload = enc_str(handler) + enc_varint(len(self.inputs))
        for k, v in self.inputs.items(): payload += enc_str(k) + enc_value(v)
        self._send(EVENT, payload)
        ftype, payload = self._recv()
        assert ftype == DIFF
        ops, _ = dec_ops(payload)
        self.tree = apply_ops(self.tree, ops)
        return ops
    def close(self): self.sock.close()

def render_text(node, depth=0):
    label = node["tag"] + (f" #{node['id']}" if node["id"] else "")
    if node["text"]: label += f"  {node['text']!r}"
    lines = ["  " * depth + label]
    for c in node["children"]: lines += render_text(c, depth + 1)
    return lines

def main(argv):
    if len(argv) >= 2 and argv[1] == "serve":
        markup = open(argv[2]).read(); script = open(argv[3]).read()
        port = int(argv[4]) if len(argv) > 4 else 7788
        print(f"serving on 127.0.0.1:{port} (Ctrl-C to stop)")
        serve(Site(markup, script), port=port,
              ready=lambda p: print(f"ready {p}", flush=True))
    elif len(argv) >= 2 and argv[1] == "demo":
        return demo()
    else:
        print(__doc__); print("usage: hypertok.py serve <page.htok> <page.tok> [port] | demo")
    return 0

def demo():
    """In-process end-to-end: registry gate, counter clicks, list add, sizes."""
    import os, resource, time
    here = os.path.dirname(os.path.abspath(__file__))
    markup = open(os.path.join(here, "examples/counter.htok")).read()
    script = open(os.path.join(here, "examples/counter.tok")).read()
    reg = Registry()
    reg.register("counter.tok", "127.0.0.1", 0)
    reg.register("adults.xxx", "127.0.0.1", 0)
    try:
        reg.resolve("adults.xxx"); gate = "FAILED (resolved without token)"
    except PermissionError:
        gate = "blocked without age token, ok with token: " + str(
            bool(reg.resolve("adults.xxx", reg.issue_age_token("erin"))))
    port_box = {}
    threading.Thread(target=serve, args=(Site(markup, script),),
                     kwargs={"ready": lambda p: port_box.update(p=p)}, daemon=True).start()
    while "p" not in port_box: time.sleep(0.01)
    c = Client("127.0.0.1", port_box["p"]); c.open()
    print("\n".join(render_text(c.tree)))
    start = c.wire_bytes
    for _ in range(3): c.click("inc")
    c.inputs["new_item"] = "ship hypertok"; c.click("add")
    print("\nafter 3 clicks + 1 add:")
    print("\n".join(render_text(c.tree)))
    print(f"\nregistry .xxx gate: {gate}")
    print(f"wire bytes total (hello+tree+4 events+diffs): {c.wire_bytes}")
    print(f"wire bytes for 4 interactions: {c.wire_bytes - start}")
    rss_kb = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    print(f"process RSS (server+client+interpreter, one process): {rss_kb/1024:.1f} MiB")
    c.close()
    return 0

if __name__ == "__main__":
    sys.exit(main(sys.argv))
