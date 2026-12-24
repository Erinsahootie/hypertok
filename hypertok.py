#!/usr/bin/env python3
"""HyperTok prototype — a lean alternative web stack (M1 lane B hardening).

Reference implementation in Python stdlib only. The wire protocol, markup,
and scripting subset are language-agnostic by design; a Tok/Rust port is the
intended production path (see SPEC.md). Nothing here depends on HTML, CSS,
JavaScript, HTTP, or DNS. Transport is plain TCP (TLS is a deployment wrap).

Decoding is strict/canonical per spec/F1-wire.md + F2-tree-diffs.md: limits
are enforced before allocation where a length/count is claimed, malformed
input raises ProtocolError (a ValueError carrying an F1 error-code name),
diffs and handlers apply atomically, and scripts run on a whitelist
parser/evaluator — there is no eval() anywhere. Valid v0 inputs keep their
exact wire bytes.
"""
import copy, hashlib, hmac, json, math, re, socket, struct, sys, threading

# ------------------------------------------------------------------- limits
# F1 §7 / F2 §2 / F3 §8 / F4 §7 starting values.
MAX_FRAME_PAYLOAD = 1_048_576          # 1 MiB
MAX_STRING = 262_144                   # 256 KiB
MAX_LIST = 10_000
MAX_VALUE_DEPTH = 64
MAX_NODES = 10_000
MAX_DEPTH = 64
MAX_PROPS = 64
MAX_CHILDREN = 1_000
MAX_ID = 128
MAX_PROP_KEY = 64
MAX_HANDLER = 64
MAX_TAG_NAME = 64
MAX_EVENT_INPUTS = 64
MAX_DIFF_OPS = 10_000
MAX_ERROR = 1_024
MAX_HELLO = 64
MAX_MARKUP_SOURCE = 4 * 1_048_576
MAX_SCRIPT_SOURCE = 1_048_576
MAX_STATE_STRING = 262_144
MAX_STATE_LIST = 100_000
DEFAULT_FUEL = 100_000
I64_MIN, I64_MAX, U64_MAX = -(2 ** 63), 2 ** 63 - 1, 2 ** 64 - 1

class ProtocolError(ValueError):
    """Wire/tree violation; .code is an F1 §5.1 error name."""
    def __init__(self, code, detail=""):
        self.code = code
        super().__init__(f"{code}: {detail}" if detail else code)

class ScriptError(ValueError):
    """Script load/trap error; .code is an F4 §8 symbolic code."""
    def __init__(self, code, detail=""):
        self.code = code
        super().__init__(f"{code}: {detail}" if detail else code)

def _malformed(detail): return ProtocolError("malformed", detail)
def _too_large(detail): return ProtocolError("too_large", detail)

# ---------------------------------------------------------------- protocol
# Frame: magic "HT" | version u8 | type u8 | payload-len varint | payload
MAGIC, VERSION = b"HT", 1
HELLO, RESOLVE, RESOLVED, GET, TREE, DIFF, EVENT, ERROR, PING, PONG = range(1, 11)
FRAME_NAMES = {1: "HELLO", 2: "RESOLVE", 3: "RESOLVED", 4: "GET", 5: "TREE",
               6: "DIFF", 7: "EVENT", 8: "ERROR", 9: "PING", 10: "PONG"}
# F1 §4 allocated types whose payloads freeze in later F-documents. On a
# site session they are unsupported_frame (semantic, stay open).
_ALLOCATED_FRAMES = frozenset({2, 3, 11, 12, 13, 14, 15, 16,
                               32, 33, 34, 64, 65, 66, 67})

def enc_varint(n):
    if isinstance(n, bool) or not isinstance(n, int) or not 0 <= n <= U64_MAX:
        raise _malformed(f"varint out of u64 range: {n!r}")
    out = bytearray()
    while True:
        b = n & 0x7F; n >>= 7
        out.append(b | (0x80 if n else 0))
        if not n: return bytes(out)

def dec_varint(buf, pos):
    """Canonical unsigned LEB128: minimal length, <=10 bytes, <=u64 (F1 §3.1)."""
    if not isinstance(pos, int) or pos < 0 or pos >= len(buf):
        raise _malformed("truncated varint")
    start, n, shift = pos, 0, 0
    while True:
        if pos >= len(buf):
            raise _malformed("truncated varint")
        if pos - start >= 10:
            raise _malformed("varint longer than 10 bytes")
        b = buf[pos]; pos += 1
        if pos - start == 10 and b != 0x01:
            raise _malformed("varint overflows u64")
        n |= (b & 0x7F) << shift; shift += 7
        if not b & 0x80:
            break
    if len(enc_varint(n)) != pos - start:
        raise _malformed("non-canonical (non-minimal) varint")
    return n, pos

def _check_ident(s, max_len, what):
    """Identifier string rules (F1 §3.2): byte cap, no NUL/C0 controls."""
    if not isinstance(s, str):
        raise _malformed(f"{what} is not a string")
    if len(s.encode("utf-8", "surrogatepass")) > max_len:
        raise _too_large(f"{what} over {max_len} bytes")
    if any(ord(c) < 0x20 for c in s):
        raise _malformed(f"{what} contains NUL/C0 control")
    return s

def enc_str(s):
    if not isinstance(s, str):
        raise _malformed(f"expected string, got {type(s).__name__}")
    try:
        b = s.encode("utf-8")
    except UnicodeEncodeError:
        raise _malformed("string is not valid Unicode (surrogates)")
    if len(b) > MAX_STRING:
        raise _too_large(f"string over {MAX_STRING} bytes")
    return enc_varint(len(b)) + b

def dec_str(buf, pos, max_len=MAX_STRING, ident=False, what="string"):
    n, pos = dec_varint(buf, pos)
    if n > max_len:
        raise _too_large(f"{what} length {n} over cap {max_len}")
    if pos + n > len(buf):
        raise _malformed(f"truncated {what}")
    raw = buf[pos:pos + n]
    try:
        s = raw.decode("utf-8")  # strict: rejects overlong/surrogate forms
    except UnicodeDecodeError:
        raise _malformed(f"invalid UTF-8 in {what}")
    if ident:
        _check_ident(s, max_len, what)
    return s, pos + n

# Typed value: tag u8  0 null 1 bool 2 int(zigzag varint) 3 float64 4 str 5 list
def enc_value(v, _depth=0):
    if v is None: return b"\x00"
    if isinstance(v, bool): return b"\x01" + bytes([v])
    if isinstance(v, int):
        if not I64_MIN <= v <= I64_MAX:
            raise _malformed(f"int out of i64 range: {v}")
        return b"\x02" + enc_varint((v << 1) ^ (v >> 63))
    if isinstance(v, float):
        if not math.isfinite(v):
            raise _malformed("NaN/Inf are not encodable in v1")
        if v == 0: v = 0.0  # canonical +0.0, never -0.0 (F1 §3.3)
        return b"\x03" + struct.pack(">d", v)
    if isinstance(v, str): return b"\x04" + enc_str(v)
    if isinstance(v, list):
        if _depth >= MAX_VALUE_DEPTH:
            raise _too_large("value nesting over 64")
        if len(v) > MAX_LIST:
            raise _too_large(f"list over {MAX_LIST} elements")
        return (b"\x05" + enc_varint(len(v))
                + b"".join(enc_value(x, _depth + 1) for x in v))
    raise TypeError(f"unencodable value type {type(v).__name__}")

def dec_value(buf, pos, _depth=0):
    if pos < 0 or pos >= len(buf):
        raise _malformed("truncated value")
    tag = buf[pos]; pos += 1
    if tag == 0: return None, pos
    if tag == 1:
        if pos >= len(buf): raise _malformed("truncated bool")
        if buf[pos] not in (0, 1): raise _malformed(f"bad bool byte {buf[pos]}")
        return bool(buf[pos]), pos + 1
    if tag == 2:
        n, pos = dec_varint(buf, pos); return (n >> 1) ^ -(n & 1), pos
    if tag == 3:
        if pos + 8 > len(buf): raise _malformed("truncated float")
        raw = buf[pos:pos + 8]
        v = struct.unpack(">d", raw)[0]
        if not math.isfinite(v): raise _malformed("NaN/Inf float in v1")
        if raw == b"\x80" + b"\x00" * 7: raise _malformed("-0.0 is non-canonical")
        return v, pos + 8
    if tag == 4: return dec_str(buf, pos)
    if tag == 5:
        if _depth >= MAX_VALUE_DEPTH:
            raise _too_large("value nesting over 64")
        n, pos = dec_varint(buf, pos)
        if n > MAX_LIST:
            raise _too_large(f"list count {n} over cap {MAX_LIST}")
        out = []
        for _ in range(n):
            v, pos = dec_value(buf, pos, _depth + 1); out.append(v)
        return out, pos
    raise _malformed(f"bad value tag {tag}")

def enc_frame(ftype, payload=b""):
    if isinstance(ftype, bool) or not isinstance(ftype, int) or not 1 <= ftype <= 255:
        raise _malformed(f"bad frame type {ftype!r}")
    if not isinstance(payload, (bytes, bytearray)):
        raise TypeError("payload must be bytes")
    if len(payload) > MAX_FRAME_PAYLOAD:
        raise _too_large(f"frame payload over {MAX_FRAME_PAYLOAD} bytes")
    return MAGIC + bytes([VERSION, ftype]) + enc_varint(len(payload)) + bytes(payload)

def read_frame(sock):
    """Returns (type, payload, total_wire_bytes) or None on clean close.

    Experimental types 128-255 are skipped by length and reading continues
    (F1 §8: ignore, stay open, no reply); their bytes still count toward
    the returned total. Unallocated types 17-127 raise unsupported_frame;
    allocated-but-unfrozen types are returned for the session layer to
    reject semantically. A declared length over the cap is rejected from
    the header alone, without reading the payload."""
    skipped = 0
    while True:
        head = _recvn(sock, 4)
        if not head:
            return None
        if head[:2] != MAGIC: raise _malformed("bad magic — not HyperTok")
        if head[2] != VERSION:
            raise ProtocolError("version_mismatch", f"unsupported version {head[2]}")
        ftype = head[3]
        if ftype == 0:
            raise _malformed("frame type 0 is invalid")
        raw = b""
        while True:
            byte = _recvn(sock, 1)
            if not byte:
                raise ConnectionError("truncated frame")
            raw += byte
            if len(raw) > 10:
                raise _malformed("frame length varint longer than 10 bytes")
            if not byte[0] & 0x80:
                break
        length, _ = dec_varint(raw, 0)  # canonical + u64 checks
        if length > MAX_FRAME_PAYLOAD:
            raise _too_large(f"frame payload {length} over cap {MAX_FRAME_PAYLOAD}")
        payload = _recvn(sock, length) if length else b""
        if length and len(payload) < length:
            raise ConnectionError("truncated frame")
        total = 4 + len(raw) + length
        if ftype >= 128:  # experimental: ignore, stay open
            skipped += total
            continue
        if 17 <= ftype <= 127 and ftype not in _ALLOCATED_FRAMES:
            raise ProtocolError("unsupported_frame", f"unknown frame type {ftype}")
        return ftype, payload, skipped + total

def _recvn(sock, n):
    buf = b""
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            if buf: raise ConnectionError("truncated frame")
            return b""
        buf += chunk
    return buf

def _exact(pos, payload, what="payload"):
    if pos != len(payload):
        raise _malformed(f"trailing bytes in {what}")

# ------------------------------------------------------------ component tree
# Node = {"tag": str, "id": str, "props": {k: value}, "text": str|None,
#         "children": [Node]}
# A future tag id 12-254 decodes as {"tag_id": int, "id": ..., ...} with no
# "tag" key (F2 §3, conformance vector f2-node-008) and re-encodes exactly.
TAGS = ["page","column","row","heading","text","button","input","list","item","image","link","spacer"]

def _validate_value(v, depth=0):
    """Local (already-decoded) value must be a valid v1 typed value."""
    if v is None or isinstance(v, bool):
        return
    if isinstance(v, int):
        if not I64_MIN <= v <= I64_MAX: raise _malformed("int out of i64 range")
        return
    if isinstance(v, float):
        if not math.isfinite(v): raise _malformed("NaN/Inf value")
        return
    if isinstance(v, str):
        if len(v.encode("utf-8", "surrogatepass")) > MAX_STRING:
            raise _too_large("string value over cap")
        try: v.encode("utf-8")
        except UnicodeEncodeError: raise _malformed("string has surrogates")
        return
    if isinstance(v, list):
        if depth >= MAX_VALUE_DEPTH: raise _too_large("value nesting over 64")
        if len(v) > MAX_LIST: raise _too_large("list over cap")
        for x in v: _validate_value(x, depth + 1)
        return
    raise _malformed(f"bad value type {type(v).__name__}")

def _validate_tree(root):
    """Tree invariants (F2 §2-§4), iterative so depth is bounded by the
    limit, not the Python stack. Returns total node count."""
    ids, count, stack = set(), 0, [(root, 1)]
    while stack:
        node, depth = stack.pop()
        if depth > MAX_DEPTH: raise _too_large("tree depth over 64")
        if not isinstance(node, dict): raise _malformed("node is not an object")
        count += 1
        if count > MAX_NODES: raise _too_large("tree over 10000 nodes")
        tag, tag_id = node.get("tag"), node.get("tag_id")
        if tag_id is not None:
            if (isinstance(tag_id, bool) or not isinstance(tag_id, int)
                    or not 12 <= tag_id <= 254):
                raise _malformed(f"bad preserved tag_id {tag_id!r}")
            if tag is not None and tag in TAGS:
                raise _malformed("tag/tag_id disagree")
        elif not isinstance(tag, str) or not tag:
            raise _malformed("node tag missing/empty")
        elif tag not in TAGS:
            _check_ident(tag, MAX_TAG_NAME, "tag name")
        nid = node.get("id", "")
        _check_ident(nid, MAX_ID, "node id")
        if nid:
            if nid in ids: raise _malformed(f"duplicate node id {nid!r}")
            ids.add(nid)
        props = node.get("props", {})
        if not isinstance(props, dict): raise _malformed("props is not an object")
        if len(props) > MAX_PROPS: raise _too_large("props over 64 per node")
        for k, v in props.items():
            _check_ident(k, MAX_PROP_KEY, "prop key")
            _validate_value(v)
        text = node.get("text")
        if text is not None and not isinstance(text, str):
            raise _malformed("node text must be string or null")
        if isinstance(text, str):
            _validate_value(text)
        kids = node.get("children", [])
        if not isinstance(kids, list): raise _malformed("children is not a list")
        if len(kids) > MAX_CHILDREN: raise _too_large("children over 1000 per node")
        stack.extend((c, depth + 1) for c in kids)
    return count

def enc_node(node):
    _validate_tree(node)
    return _enc_node(node)

def _enc_node(node):
    out = bytearray()
    tag_id = node.get("tag_id")
    if tag_id is not None:
        out += enc_varint(tag_id)
    elif node["tag"] in TAGS:
        out += enc_varint(TAGS.index(node["tag"]))
    else:
        out += enc_varint(255) + enc_str(node["tag"])
    out += enc_str(node.get("id", ""))
    props = node.get("props", {})
    out += enc_varint(len(props))
    for k in sorted(props, key=lambda s: s.encode("utf-8")):
        out += enc_str(k) + enc_value(props[k])
    out += enc_value(node.get("text"))
    kids = node.get("children", [])
    out += enc_varint(len(kids))
    for c in kids: out += _enc_node(c)
    return bytes(out)

def dec_node(buf, pos=0):
    ctx = {"count": 0, "ids": set()}
    return _dec_node(buf, pos, 1, ctx)

def _dec_node(buf, pos, depth, ctx):
    if depth > MAX_DEPTH: raise _too_large("tree depth over 64")
    ctx["count"] += 1
    if ctx["count"] > MAX_NODES: raise _too_large("tree over 10000 nodes")
    ti, pos = dec_varint(buf, pos)
    if ti < len(TAGS):
        head = {"tag": TAGS[ti]}
    elif ti == 255:
        name, pos = dec_str(buf, pos, MAX_TAG_NAME, ident=True, what="tag name")
        if not name: raise _malformed("empty unknown-tag name")
        if name in TAGS:
            raise _malformed(f"known tag {name!r} must use its numeric id")
        head = {"tag": name}
    elif ti <= 254:
        head = {"tag_id": ti}  # future allocation: preserve, placeholder
    else:
        raise _malformed(f"tag id {ti} out of range")
    nid, pos = dec_str(buf, pos, MAX_ID, ident=True, what="node id")
    if nid:
        if nid in ctx["ids"]: raise _malformed(f"duplicate node id {nid!r}")
        ctx["ids"].add(nid)
    nprops, pos = dec_varint(buf, pos)
    if nprops > MAX_PROPS: raise _too_large("props over 64 per node")
    props, prev = {}, None
    for _ in range(nprops):
        k, pos = dec_str(buf, pos, MAX_PROP_KEY, ident=True, what="prop key")
        kb = k.encode("utf-8")
        if prev is not None and kb <= prev:
            raise _malformed("prop keys not strictly ascending (dup/unsorted)")
        prev = kb
        v, pos = dec_value(buf, pos); props[k] = v
    if pos >= len(buf): raise _malformed("truncated node text")
    if buf[pos] not in (0, 4):
        raise _malformed("node text must be string or null")
    text, pos = dec_value(buf, pos)
    nkids, pos = dec_varint(buf, pos)
    if nkids > MAX_CHILDREN: raise _too_large("children over 1000 per node")
    kids = []
    for _ in range(nkids):
        c, pos = _dec_node(buf, pos, depth + 1, ctx); kids.append(c)
    node = dict(head, id=nid, props=props, text=text, children=kids)
    return node, pos

def find_node(node, nid):
    stack = [node]
    while stack:
        cur = stack.pop()
        if not isinstance(cur, dict): continue
        if cur.get("id") == nid: return cur
        stack.extend(reversed(cur.get("children", []) or []))
    return None

def diff_trees(old, new, path=""):
    """Patch ops: (op, id, value). Ops: set_text, set_prop, replace_children.
    Keyed by node id; unkeyed structural change falls back to replace_children
    on the nearest keyed ancestor. Deliberately tiny — this is the point."""
    _validate_tree(old); _validate_tree(new)
    ops = []
    def walk(o, n):
        if o.get("tag") != n.get("tag") or o.get("tag_id") != n.get("tag_id"):
            return False
        if o.get("id", "") != n.get("id", ""):
            return False
        if o.get("text") != n.get("text"):
            if not n.get("id"): return False
            ops.append(("set_text", n["id"], n.get("text")))
        if set(o.get("props", {})) - set(n.get("props", {})):
            return False  # no prop-deletion op in v1: structural fallback
        for k, v in n.get("props", {}).items():
            if o.get("props", {}).get(k) != v:
                if not n.get("id"): return False
                ops.append(("set_prop", n["id"], [k, copy.deepcopy(v)]))
        oc, nc = o.get("children", []), n.get("children", [])
        if len(oc) != len(nc):
            if not n.get("id"): return False
            ops.append(("replace_children", n["id"], copy.deepcopy(nc))); return True
        for a, b in zip(oc, nc):
            if not walk(a, b):
                if not n.get("id"): return False
                ops.append(("replace_children", n["id"], copy.deepcopy(nc))); return True
        return True
    if not walk(old, new):
        return [("replace_root", "", copy.deepcopy(new))]
    return ops

_OPS = frozenset({"set_text", "set_prop", "replace_children", "replace_root"})

def _check_op_shape(op, nid, val):
    if op not in _OPS:
        raise ProtocolError("diff_conflict", f"unknown diff op {op!r}")
    if op == "replace_root":
        if nid != "": raise _malformed("replace_root target must be empty")
        _validate_tree(val)
    else:
        if not nid: raise _malformed(f"{op} target id must be non-empty")
        _check_ident(nid, MAX_ID, "diff target id")
        if op == "set_text":
            if val is not None and not isinstance(val, str):
                raise _malformed("set_text value must be string or null")
            _validate_value(val)
        elif op == "set_prop":
            if not isinstance(val, list) or len(val) != 2:
                raise _malformed("set_prop payload must be [key, value]")
            _check_ident(val[0], MAX_PROP_KEY, "prop key")
            _validate_value(val[1])
        elif op == "replace_children":
            if not isinstance(val, list): raise _malformed("replace_children needs a list")
            if len(val) > MAX_CHILDREN: raise _too_large("children over 1000")
            # ids unique across the whole forest, not just per subtree
            seen = set()
            for c in val:
                _validate_tree(c)
                stack = [c]
                while stack:
                    cur = stack.pop()
                    if cur.get("id"):
                        if cur["id"] in seen:
                            raise _malformed(f"duplicate node id {cur['id']!r}")
                        seen.add(cur["id"])
                    stack.extend(cur.get("children", []))

def enc_ops(ops):
    if not isinstance(ops, (list, tuple)): raise _malformed("ops must be a list")
    if len(ops) > MAX_DIFF_OPS: raise _too_large("diff over 10000 ops")
    out = bytearray(enc_varint(len(ops)))
    for entry in ops:
        if not isinstance(entry, (list, tuple)) or len(entry) != 3:
            raise _malformed("op must be (op, id, value)")
        op, nid, val = entry
        if not isinstance(op, str) or not isinstance(nid, str):
            raise _malformed("op name/target must be strings")
        _check_op_shape(op, nid, val)
        out += enc_str(op) + enc_str(nid)
        if op == "replace_children":
            out += enc_varint(len(val))
            for c in val: out += _enc_node(c)
        elif op == "replace_root":
            out += _enc_node(val)
        else:
            out += enc_value(val)
    return bytes(out)

def dec_ops(buf, pos=0):
    n, pos = dec_varint(buf, pos)
    if n > MAX_DIFF_OPS: raise _too_large("diff over 10000 ops")
    ops, budget = [], {"count": 0}
    for _ in range(n):
        op, pos = dec_str(buf, pos, MAX_TAG_NAME, ident=True, what="diff op name")
        if op not in _OPS:
            # Payload shape unknown: whole diff rejected atomically (F2 §5.4).
            raise ProtocolError("diff_conflict", f"unknown diff op {op!r}")
        nid, pos = dec_str(buf, pos, MAX_ID, ident=True, what="diff target id")
        if op == "replace_children":
            k, pos = dec_varint(buf, pos)
            if k > MAX_CHILDREN: raise _too_large("children over 1000")
            ctx = {"count": budget["count"], "ids": set()}
            kids = []
            for _ in range(k):
                c, pos = _dec_node(buf, pos, 2, ctx); kids.append(c)
            budget["count"] = ctx["count"]
            ops.append((op, nid, kids))
        elif op == "replace_root":
            ctx = {"count": budget["count"], "ids": set()}
            node, pos = _dec_node(buf, pos, 1, ctx)
            budget["count"] = ctx["count"]
            ops.append((op, nid, node))
        else:
            v, pos = dec_value(buf, pos); ops.append((op, nid, v))
        _check_op_shape(*ops[-1])
    return ops, pos

def apply_ops(root, ops):
    """Atomic apply (F2 §5.3): validate/apply on a deep copy; on any error
    the caller's tree is byte-identical to before. Unknown targets raise
    unknown_node, unknown ops diff_conflict — never a silent skip."""
    _validate_tree(root)
    if not isinstance(ops, (list, tuple)): raise _malformed("ops must be a list")
    if len(ops) > MAX_DIFF_OPS: raise _too_large("diff over 10000 ops")
    work = copy.deepcopy(root)
    for entry in ops:
        if not isinstance(entry, (list, tuple)) or len(entry) != 3:
            raise _malformed("op must be (op, id, value)")
        op, nid, val = entry
        if not isinstance(op, str) or not isinstance(nid, str):
            raise _malformed("op name/target must be strings")
        _check_op_shape(op, nid, val)
        val = copy.deepcopy(val)
        if op == "replace_root":
            work = val
        else:
            node = find_node(work, nid)
            if node is None:
                raise ProtocolError("unknown_node", f"no node #{nid}")
            if op == "set_text": node["text"] = val
            elif op == "set_prop":
                node.setdefault("props", {})[val[0]] = val[1]
            elif op == "replace_children": node["children"] = val
        try:
            _validate_tree(work)
        except ProtocolError as e:
            if e.code == "too_large": raise
            raise ProtocolError("diff_conflict", str(e)) from e
    return work

# ------------------------------------------------- expression parser (F4 §3.3)
# Whitelist grammar only: literals, names, input.<id>, len(), indexing,
# arithmetic/comparison/logic. No attribute access besides input.<id>, no
# method calls, no other calls, no dunder names — structurally, not by
# filtering an eval() string.
_RESERVED = frozenset({"for", "in", "if", "else", "true", "false", "state",
                       "fn", "persist", "shared", "input", "len", "while",
                       "log", "now", "rand_i64", "kv_get", "kv_put", "kv_del",
                       "identity", "after", "fetch"})
_IDENT_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*\Z")
_MAX_EXPR_TOKENS = 512
_MAX_EXPR_DEPTH = 64

def _scan_string(src, i):
    """JSON-style double-quoted string at src[i]=='"'. Returns (value, next)."""
    j = i + 1
    while j < len(src):
        c = src[j]
        if c == "\\":
            j += 2; continue
        if c == '"':
            raw = src[i:j + 1]
            try:
                v = json.loads(raw)
            except ValueError:
                raise ValueError(f"bad string literal {raw!r}")
            if any(0xD800 <= ord(ch) <= 0xDFFF for ch in v):
                raise ValueError("lone surrogate in string literal")
            return v, j + 1
        if ord(c) < 0x20:
            raise ValueError("unescaped control character in string literal")
        j += 1
    raise ValueError("unterminated string literal")

def _lex_script(src):
    toks, i, n = [], 0, len(src)
    while i < n:
        c = src[i]
        if c in " \t\r\n":
            i += 1; continue
        if src.startswith("//", i):  # comment, only outside strings
            j = src.find("\n", i); i = n if j < 0 else j + 1; continue
        if c == '"':
            v, i = _scan_string(src, i); toks.append(("str", v)); continue
        if c.isdigit():
            m = re.match(r"\d+(?:\.\d+)?(?:[eE][+-]?\d+)?", src[i:])
            text = m.group(0); i += len(text)
            if "." in text or "e" in text or "E" in text:
                v = float(text)
                if not math.isfinite(v): raise ValueError("float literal out of range")
                toks.append(("float", v))
            else:
                v = int(text)
                if v > 2 ** 63: raise ValueError("int literal out of i64 range")
                toks.append(("int", v))
            continue
        if c.isalpha() or c == "_":
            m = re.match(r"[A-Za-z_][A-Za-z0-9_]*", src[i:])
            toks.append(("ident", m.group(0))); i += len(m.group(0)); continue
        two = src[i:i + 2]
        if two in ("==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%="):
            toks.append(("sym", two)); i += 2; continue
        if c in "=<>+-*/%!()[]{},;:.": 
            toks.append(("sym", c)); i += 1; continue
        raise ValueError(f"unexpected character {c!r} in script")
    toks.append(("eof", None))
    return toks

class _Parser:
    def __init__(self, toks):
        self.toks, self.pos = toks, 0
    def peek(self, ahead=0):
        return self.toks[min(self.pos + ahead, len(self.toks) - 1)]
    def take(self):
        t = self.toks[self.pos]
        if self.pos < len(self.toks) - 1: self.pos += 1
        return t
    def at_sym(self, s): return self.peek() == ("sym", s)
    def eat_sym(self, s):
        if self.at_sym(s): self.take(); return True
        return False
    def expect_sym(self, s):
        if not self.eat_sym(s):
            raise ValueError(f"expected {s!r}, got {self.peek()[1]!r}")
    def expect_ident(self, what="name"):
        kind, v = self.take()
        if kind != "ident":
            raise ValueError(f"expected {what}, got {v!r}")
        return v

def _check_name(name, what="name"):
    if not _IDENT_RE.match(name or "") or name.startswith("__"):
        raise ValueError(f"bad {what} {name!r}")
    if name in _RESERVED:
        raise ValueError(f"{name!r} is reserved and cannot be a {what}")

def _parse_expr(p, depth=0):
    if depth > _MAX_EXPR_DEPTH: raise ValueError("expression nested too deep")
    return _parse_or(p, depth)

def _parse_or(p, depth):
    left = _parse_and(p, depth)
    while p.eat_sym("||"):
        left = ("bin", "||", left, _parse_and(p, depth))
    return left

def _parse_and(p, depth):
    left = _parse_cmp(p, depth)
    while p.eat_sym("&&"):
        left = ("bin", "&&", left, _parse_cmp(p, depth))
    return left

def _parse_cmp(p, depth):
    left = _parse_add(p, depth)
    kind, v = p.peek()
    if kind == "sym" and v in ("==", "!=", "<", "<=", ">", ">="):
        p.take()
        right = _parse_add(p, depth)
        k2, v2 = p.peek()
        if k2 == "sym" and v2 in ("==", "!=", "<", "<=", ">", ">="):
            raise ValueError("comparison is non-associative (a < b < c)")
        return ("bin", v, left, right)
    return left

def _parse_add(p, depth):
    left = _parse_mul(p, depth)
    while True:
        if p.eat_sym("+"): left = ("bin", "+", left, _parse_mul(p, depth))
        elif p.eat_sym("-"): left = ("bin", "-", left, _parse_mul(p, depth))
        else: return left

def _parse_mul(p, depth):
    left = _parse_unary(p, depth)
    while True:
        matched = False
        for op in ("*", "/", "%"):
            if p.eat_sym(op):
                left = ("bin", op, left, _parse_unary(p, depth)); matched = True
        if not matched: return left

def _parse_unary(p, depth):
    if depth > _MAX_EXPR_DEPTH: raise ValueError("expression nested too deep")
    if p.eat_sym("!"): return ("un", "!", _parse_unary(p, depth + 1))
    if p.eat_sym("-"):
        kind, v = p.peek()
        if kind == "int":  # allows -9223372036854775808
            p.take(); return ("lit", -v)
        if kind == "float":
            p.take(); return ("lit", -v if v else 0.0)
        return ("un", "-", _parse_unary(p, depth + 1))
    return _parse_postfix(p, depth)

def _parse_postfix(p, depth):
    node = _parse_primary(p, depth)
    while p.eat_sym("["):
        idx = _parse_expr(p, depth + 1)
        p.expect_sym("]")
        node = ("idx", node, idx)
    return node

def _parse_primary(p, depth):
    kind, v = p.take()
    if kind in ("int", "float", "str"):
        if kind == "int" and v > I64_MAX:
            raise ValueError("int literal out of i64 range")
        return ("lit", v)
    if (kind, v) == ("sym", "("):
        node = _parse_expr(p, depth + 1); p.expect_sym(")"); return node
    if (kind, v) == ("sym", "["):
        items = []
        if not p.at_sym("]"):
            while True:
                items.append(_parse_expr(p, depth + 1))
                if len(items) > MAX_LIST: raise ValueError("list literal too long")
                if not p.eat_sym(","): break
        p.expect_sym("]")
        return ("list", items)
    if kind == "ident":
        if v in ("true", "false"):
            return ("lit", v == "true")
        if v == "input":
            p.expect_sym(".")
            field = p.expect_ident("input field name")
            _check_name(field, "input field name")
            return ("input", field)
        if v == "len":
            p.expect_sym("(")
            arg = _parse_expr(p, depth + 1); p.expect_sym(")")
            return ("len", arg)
        _check_name(v)
        if p.at_sym("."):
            raise ValueError(
                f"attribute access {v}.… is not in the subset "
                "(only input.<id> and list.append in statements)")
        if p.at_sym("("):
            raise ValueError(f"call to {v}() is not in the subset (only len())")
        return ("name", v)
    raise ValueError(f"unexpected {v!r} in expression")

def _expr_names(node, names, inputs):
    kind = node[0]
    if kind == "name": names.add(node[1])
    elif kind == "input": inputs.add(node[1])
    elif kind == "list":
        for x in node[1]: _expr_names(x, names, inputs)
    elif kind in ("un", "len"): _expr_names(node[-1], names, inputs)
    elif kind == "bin":
        _expr_names(node[2], names, inputs); _expr_names(node[3], names, inputs)
    elif kind == "idx":
        _expr_names(node[1], names, inputs); _expr_names(node[2], names, inputs)

class _Fuel:
    def __init__(self, limit=DEFAULT_FUEL):
        self.left = limit
    def burn(self, n=1):
        self.left -= n
        if self.left < 0:
            raise ScriptError("E_FUEL", "fuel exhausted")

def _is_int(v): return isinstance(v, int) and not isinstance(v, bool)
def _is_num(v): return _is_int(v) or isinstance(v, float)

def _type_err(msg): return ScriptError("E_SCRIPT_TYPE", msg)

def _checked_i64(v):
    if not I64_MIN <= v <= I64_MAX:
        raise ScriptError("E_OVERFLOW", "i64 overflow")
    return v

def _checked_float(v):
    if not math.isfinite(v):
        raise ScriptError("E_OVERFLOW", "float result is NaN/Inf")
    return 0.0 if v == 0 else v

def _arith(op, l, r, fuel):
    if op == "+" and isinstance(l, str) and isinstance(r, str):
        out = l + r
        if len(out.encode("utf-8")) > MAX_STATE_STRING:
            raise ScriptError("E_MEMORY", "string over 256 KiB")
        fuel.burn(1 + len(out) // 16)
        return out
    if not (_is_num(l) and _is_num(r)):
        raise _type_err(f"operator {op} needs numbers"
                        + (" or strings" if op == "+" else "")
                        + f", got {type(l).__name__} and {type(r).__name__}")
    if isinstance(l, float) or isinstance(r, float):
        a, b = float(l), float(r)
        if op == "+": return _checked_float(a + b)
        if op == "-": return _checked_float(a - b)
        if op == "*": return _checked_float(a * b)
        if op == "/":
            if b == 0: raise ScriptError("E_DIV_ZERO", "division by zero")
            return _checked_float(a / b)
        if op == "%":
            if b == 0: raise ScriptError("E_DIV_ZERO", "remainder by zero")
            return _checked_float(math.fmod(a, b))
    if op == "+": return _checked_i64(l + r)
    if op == "-": return _checked_i64(l - r)
    if op == "*": return _checked_i64(l * r)
    if op in ("/", "%"):
        if r == 0: raise ScriptError("E_DIV_ZERO", "division by zero")
        q = abs(l) // abs(r)
        if (l < 0) != (r < 0): q = -q  # truncate toward zero
        return _checked_i64(q) if op == "/" else l - q * r
    raise _type_err(f"bad operator {op}")

def _values_equal(l, r):
    if isinstance(l, bool) or isinstance(r, bool):
        return isinstance(l, bool) and isinstance(r, bool) and l == r
    if _is_num(l) and _is_num(r): return l == r
    if isinstance(l, str) and isinstance(r, str): return l == r
    if isinstance(l, list) and isinstance(r, list):
        return len(l) == len(r) and all(_values_equal(a, b) for a, b in zip(l, r))
    if l is None and r is None: return True
    raise _type_err(f"cannot compare {type(l).__name__} with {type(r).__name__}")

def _eval(node, state, scope, inputs, fuel):
    fuel.burn()
    kind = node[0]
    if kind == "lit": return node[1]
    if kind == "list":
        if len(node[1]) > MAX_STATE_LIST:
            raise ScriptError("E_MEMORY", "list too long")
        return [_eval(x, state, scope, inputs, fuel) for x in node[1]]
    if kind == "name":
        if scope is not None and node[1] in scope: return scope[node[1]]
        if state is not None and node[1] in state: return state[node[1]]
        raise _type_err(f"undeclared name {node[1]!r}")
    if kind == "input":
        if inputs is None or node[1] not in inputs:
            raise ScriptError("E_INPUT_TYPE", f"missing input.{node[1]}")
        return inputs[node[1]]
    if kind == "len":
        v = _eval(node[1], state, scope, inputs, fuel)
        if isinstance(v, (str, list)): return len(v)
        raise _type_err(f"len() needs str or list, got {type(v).__name__}")
    if kind == "idx":
        base = _eval(node[1], state, scope, inputs, fuel)
        idx = _eval(node[2], state, scope, inputs, fuel)
        if not _is_int(idx): raise _type_err("index must be i64")
        if not isinstance(base, (str, list)):
            raise _type_err(f"cannot index {type(base).__name__}")
        if idx < 0 or idx >= len(base):
            raise ScriptError("E_BOUNDS", f"index {idx} out of range")
        return base[idx]
    if kind == "un":
        v = _eval(node[2], state, scope, inputs, fuel)
        if node[1] == "!":
            if not isinstance(v, bool): raise _type_err("! needs bool")
            return not v
        if _is_int(v): return _checked_i64(-v)
        if isinstance(v, float): return _checked_float(-v)
        raise _type_err("unary - needs a number")
    if kind == "bin":
        op = node[1]
        if op in ("&&", "||"):
            l = _eval(node[2], state, scope, inputs, fuel)
            if not isinstance(l, bool): raise _type_err(f"{op} needs bool operands")
            if op == "&&" and not l: return False
            if op == "||" and l: return True
            r = _eval(node[3], state, scope, inputs, fuel)
            if not isinstance(r, bool): raise _type_err(f"{op} needs bool operands")
            return r
        l = _eval(node[2], state, scope, inputs, fuel)
        r = _eval(node[3], state, scope, inputs, fuel)
        if op in ("+", "-", "*", "/", "%"):
            return _arith(op, l, r, fuel)
        if op in ("==", "!="):
            eq = _values_equal(l, r)
            return eq if op == "==" else not eq
        if not ((_is_num(l) and _is_num(r)) or (isinstance(l, str) and isinstance(r, str))):
            raise _type_err(f"operator {op} needs two numbers or two strings")
        return {"<": l < r, "<=": l <= r, ">": l > r, ">=": l >= r}[op]
    raise _type_err(f"bad expression node {kind!r}")

def eval_expr(expr, state, inputs):
    """Evaluate an F4 expression against state + scope/input dict.

    `inputs` doubles as render scope (loop variables shadow state) and as
    the input.<id> map, as in v0 — but through the whitelist parser, so
    method calls, dunders, and attribute access (except input.x) fail."""
    if not isinstance(expr, str) or len(expr) > 65_536:
        raise ValueError("expression missing or too long")
    toks = _lex_script(expr)
    if len(toks) > _MAX_EXPR_TOKENS:
        raise ValueError("expression too long")
    p = _Parser(toks)
    node = _parse_expr(p)
    if p.peek()[0] != "eof":
        raise ValueError(f"trailing tokens in expression {expr!r}")
    return _eval(node, state or {}, inputs or {}, inputs or {}, _Fuel())

class _Inputs:
    """Legacy helper; missing fields now raise instead of reading ''."""
    def __init__(self, d): self._d = d
    def __getattr__(self, k):
        if k in self._d: return self._d[k]
        raise AttributeError(f"missing input.{k}")

# ------------------------------------------------------------- Tok scripting
# Subset (F4 S1): state decls, fn handlers, assignment/compound, list.append,
# if/else, expressions over state + input.<id>. No imports, no I/O, no loops
# (for is S2-reserved and rejected), no method calls besides append.
# Handlers are atomic: they run on a copy and commit only on success.

def _parse_type(p):
    if p.eat_sym("["):
        inner = _parse_type(p); p.expect_sym("]")
        return ("list", inner)
    name = p.expect_ident("type name")
    if name not in ("i64", "f64", "str", "bool"):
        raise ValueError(f"unknown type {name!r}")
    return (name,)

def _parse_literal(p):
    kind, v = p.take()
    if kind == "str": return v
    if kind == "float": return v
    if kind == "int":
        if v > I64_MAX: raise ValueError("int literal out of i64 range")
        return v
    if (kind, v) == ("sym", "-"):
        k2, v2 = p.take()
        if k2 == "int": return -v2
        if k2 == "float": return -v2 if v2 else 0.0
        raise ValueError("bad negative literal")
    if kind == "ident" and v in ("true", "false"):
        return v == "true"
    if (kind, v) == ("sym", "["):
        items = []
        if not p.at_sym("]"):
            while True:
                items.append(_parse_literal(p))
                if len(items) > MAX_STATE_LIST:
                    raise ValueError("state list literal too long")
                if not p.eat_sym(","): break
        p.expect_sym("]")
        return items
    raise ValueError("state initialiser must be a literal")

def _infer_type(v):
    if isinstance(v, bool): return ("bool",)
    if _is_int(v): return ("i64",)
    if isinstance(v, float): return ("f64",)
    if isinstance(v, str): return ("str",)
    if isinstance(v, list):
        elem = _infer_type(v[0]) if v else None
        for x in v[1:]:
            if _infer_type(x) != elem and not (
                    elem == ("f64",) and _infer_type(x) == ("i64",)):
                raise _type_err("list literal is not homogeneous")
            if elem == ("i64",) and _infer_type(x) == ("f64",):
                elem = ("f64",)
        return ("list", elem)
    raise _type_err(f"bad state value type {type(v).__name__}")

def _coerce_to_type(v, typ, what="value"):
    """Check v against declared/inferred type; widen i64->f64. Returns the
    value to store (deep-copied for lists so state never aliases inputs)."""
    if typ is None:
        _validate_state_value(v)
        return copy.deepcopy(v)
    name = typ[0]
    if name == "i64":
        if not _is_int(v): raise _type_err(f"{what} must be i64")
        return _checked_i64(v)
    if name == "f64":
        if not _is_num(v): raise _type_err(f"{what} must be f64")
        return _checked_float(float(v))
    if name == "str":
        if not isinstance(v, str): raise _type_err(f"{what} must be str")
        if len(v.encode("utf-8")) > MAX_STATE_STRING:
            raise ScriptError("E_MEMORY", "string over 256 KiB")
        return v
    if name == "bool":
        if not isinstance(v, bool): raise _type_err(f"{what} must be bool")
        return v
    if name == "list":
        if not isinstance(v, list): raise _type_err(f"{what} must be a list")
        if len(v) > MAX_STATE_LIST:
            raise ScriptError("E_MEMORY", "list over 100000 elements")
        return [_coerce_to_type(x, typ[1], what + " element") for x in v]
    raise _type_err(f"bad type {typ!r}")

def _validate_state_value(v, depth=0):
    if isinstance(v, bool) or isinstance(v, str):
        if isinstance(v, str) and len(v.encode("utf-8")) > MAX_STATE_STRING:
            raise ScriptError("E_MEMORY", "string over 256 KiB")
        return
    if _is_int(v): _checked_i64(v); return
    if isinstance(v, float): _checked_float(v); return
    if isinstance(v, list):
        if depth > MAX_VALUE_DEPTH: raise ScriptError("E_MEMORY", "list nested too deep")
        if len(v) > MAX_STATE_LIST: raise ScriptError("E_MEMORY", "list too long")
        for x in v: _validate_state_value(x, depth + 1)
        return
    raise _type_err(f"bad state value type {type(v).__name__}")

def _parse_block(p, depth=0):
    if depth > 64: raise ValueError("blocks nested too deep")
    p.expect_sym("{")
    stmts = []
    while not p.at_sym("}"):
        if p.peek()[0] == "eof": raise ValueError("unterminated block")
        stmts.append(_parse_stmt(p, depth))
        if len(stmts) > 100_000: raise ValueError("too many statements")
    p.take()
    return stmts

def _parse_stmt(p, depth):
    kind, v = p.peek()
    if kind == "ident" and v == "if":
        p.take()
        cond = _parse_expr(p)
        then = _parse_block(p, depth + 1)
        other = []
        if p.peek() == ("ident", "else"):
            p.take()
            if p.peek() == ("ident", "if"):
                raise ValueError("else if is not in the subset; nest if inside else { }")
            other = _parse_block(p, depth + 1)
        return ("if", cond, then, other)
    if kind == "ident" and v in ("for", "while"):
        raise ValueError(f"unsupported statement: {v} is not in the HyperTok S1 subset"
                         + (" (for is S2-reserved)" if v == "for" else ""))
    if kind != "ident":
        raise ValueError(f"unsupported statement starting with {v!r}")
    name = p.take()[1]
    _check_name(name, "statement target")
    if p.eat_sym("."):
        method = p.expect_ident("method name")
        if method != "append":
            raise ValueError(f"method {method}() is not in the subset (only append)")
        p.expect_sym("(")
        arg = _parse_expr(p); p.expect_sym(")"); p.expect_sym(";")
        return ("append", name, arg)
    k2, op = p.take()
    if k2 == "sym" and op in ("=", "+=", "-=", "*=", "/=", "%="):
        expr = _parse_expr(p); p.expect_sym(";")
        return ("assign", name, None if op == "=" else op[0], expr)
    if (k2, op) == ("sym", "("):
        raise ValueError(f"call to {name}() is not in the subset")
    raise ValueError(f"unsupported statement: {name} {op!r} …")

def _stmt_names(stmts, targets, names, inputs):
    for s in stmts:
        if s[0] == "assign":
            targets.add(s[1]); _expr_names(s[3], names, inputs)
        elif s[0] == "append":
            targets.add(s[1]); _expr_names(s[2], names, inputs)
        elif s[0] == "if":
            _expr_names(s[1], names, inputs)
            _stmt_names(s[2], targets, names, inputs)
            _stmt_names(s[3], targets, names, inputs)

class Script:
    def __init__(self, src):
        if not isinstance(src, str) or len(src.encode("utf-8")) > MAX_SCRIPT_SOURCE:
            raise ValueError("script missing or over 1 MiB")
        if src.startswith("\ufeff"):
            raise ValueError("BOM is not allowed in script source")
        self.state, self.state_types, self.handlers = {}, {}, {}
        self.fuel_limit = DEFAULT_FUEL
        p = _Parser(_lex_script(src))
        while p.peek()[0] != "eof":
            kind, v = p.peek()
            if (kind, v) == ("ident", "state"):
                p.take()
                if p.peek() in (("ident", "persist"), ("ident", "shared")):
                    raise ValueError(f"state {p.peek()[1]} is reserved (S3/S4), not S1")
                name = p.expect_ident("state name"); _check_name(name, "state name")
                if name in self.state or name in self.handlers:
                    raise ValueError(f"duplicate declaration {name!r}")
                declared = None
                if p.eat_sym(":"):
                    declared = _parse_type(p)
                p.expect_sym("=")
                value = _parse_literal(p); p.expect_sym(";")
                typ = declared or _infer_type(value)
                self.state[name] = _coerce_to_type(value, typ, f"state {name}")
                self.state_types[name] = typ
            elif (kind, v) == ("ident", "fn"):
                p.take()
                name = p.expect_ident("handler name"); _check_name(name, "handler name")
                if name in self.handlers or name in self.state:
                    raise ValueError(f"duplicate declaration {name!r}")
                p.expect_sym("(")
                if not p.eat_sym(")"):
                    raise ValueError("handlers take no parameters in the subset")
                self.handlers[name] = _parse_block(p)
            else:
                raise ValueError(f"unsupported top-level construct {v!r} "
                                 "(only state and fn; no imports)")
        # Static name checks (F4 §3.5/§4): every target/read is declared.
        self.input_refs = set()
        for name, stmts in self.handlers.items():
            targets, names, inputs = set(), set(), set()
            _stmt_names(stmts, targets, names, inputs)
            self.input_refs |= inputs
            for t in sorted(targets):
                if t not in self.state:
                    raise _type_err(f"handler {name}: assignment to undeclared {t!r}")
            for n in sorted(names):
                if n not in self.state:
                    raise _type_err(f"handler {name}: undeclared name {n!r}")

    def run(self, name, inputs):
        """Run one handler atomically: on any trap, state is unchanged."""
        if name not in self.handlers:
            raise KeyError(f"no handler {name}")
        inputs = self._check_inputs(inputs)
        work = copy.deepcopy(self.state)
        fuel = _Fuel(self.fuel_limit)
        _exec_stmts(self.handlers[name], work, self.state_types, inputs, fuel)
        for k, v in work.items():
            work[k] = _coerce_to_type(v, self.state_types[k], f"state {k}")
        try:
            size = len(enc_value([work[k] for k in sorted(work)]))
        except ProtocolError as e:
            raise ScriptError("E_MEMORY", str(e)) from e
        if size > 1_048_576:
            raise ScriptError("E_MEMORY", "session state over 1 MiB serialised")
        self.state = work

    @staticmethod
    def _check_inputs(inputs):
        if inputs is None: inputs = {}
        if not isinstance(inputs, dict):
            raise ScriptError("E_INPUT_TYPE", "inputs must be a map")
        if len(inputs) > MAX_EVENT_INPUTS:
            raise ScriptError("E_INPUT_TYPE", "too many inputs")
        out = {}
        for k, v in inputs.items():
            if not isinstance(k, str):
                raise ScriptError("E_INPUT_TYPE", "input key is not a string")
            _check_ident(k, MAX_PROP_KEY, "input key")
            try:
                _validate_value(v)
            except ProtocolError as e:
                raise ScriptError("E_INPUT_TYPE", str(e)) from e
            out[k] = copy.deepcopy(v)
        return out

def _exec_stmts(stmts, state, types, inputs, fuel):
    for s in stmts:
        fuel.burn()
        if s[0] == "if":
            cond = _eval(s[1], state, None, inputs, fuel)
            if not isinstance(cond, bool):
                raise _type_err("if condition must be bool")
            _exec_stmts(s[2] if cond else s[3], state, types, inputs, fuel)
        elif s[0] == "append":
            _, name, expr = s
            if name not in state:
                raise _type_err(f"append to undeclared {name!r}")
            cur = state[name]
            if not isinstance(cur, list):
                raise _type_err(f"{name} is not a list")
            if len(cur) >= MAX_STATE_LIST:
                raise ScriptError("E_MEMORY", "list over 100000 elements")
            val = _eval(expr, state, None, inputs, fuel)
            typ = (types or {}).get(name)
            if typ and typ[0] == "list" and typ[1] is not None:
                val = _coerce_to_type(val, typ[1], f"{name} element")
            else:
                _validate_state_value(val)
                val = copy.deepcopy(val)
            fuel.burn(1 + (len(val) // 16 if isinstance(val, (str, list)) else 0))
            cur.append(val)
        elif s[0] == "assign":
            _, name, op, expr = s
            if name not in state:
                raise _type_err(f"assignment to undeclared {name!r}")
            val = _eval(expr, state, None, inputs, fuel)
            if op is not None:
                val = _arith(op, state[name], val, fuel)
            typ = (types or {}).get(name)
            state[name] = _coerce_to_type(val, typ, f"state {name}")
        else:
            raise _type_err(f"bad statement {s[0]!r}")

def _exec_block(src, state, inputs):
    """Legacy helper: parse+run a statement block against a state dict,
    atomically (the dict is only mutated on success)."""
    p = _Parser(_lex_script(src))
    stmts = []
    while p.peek()[0] != "eof":
        stmts.append(_parse_stmt(p, 0))
    work = copy.deepcopy(state)
    types = {k: _infer_type(v) for k, v in work.items()}
    _exec_stmts(stmts, work, types, Script._check_inputs(inputs), _Fuel())
    state.clear(); state.update(work)


# ------------------------------------------------------------------- markup
# .htok:  tag [id=x] [prop=value ...] ["text"] [{ children | for v in xs {..} }]
# Lexer is string-aware: // inside a string is data, not a comment (F3 §2).
_TAG_RE = re.compile(r"[a-z][a-z0-9-]*\Z")
_KNOWN_PROPS = frozenset({
    "id", "label", "tone", "disabled", "key", "live", "grow", "title",
    "max_width", "gap", "align", "justify", "padding", "wrap", "stack",
    "level", "size", "error_for", "on_click", "on_submit", "on_input",
    "on_change", "type", "placeholder", "value", "autocomplete", "readonly",
    "scroll", "src", "alt", "width", "height", "href", "cite", "checked",
    "rows", "max"})

def _lex_markup(src):
    toks, i, n = [], 0, len(src)
    while i < n:
        c = src[i]
        if c in " \t\r\n":
            i += 1; continue
        if src.startswith("//", i):
            j = src.find("\n", i); i = n if j < 0 else j + 1; continue
        if c == '"':
            v, i = _scan_string(src, i); toks.append(("str", v)); continue
        if c in "{}=":
            toks.append((c, c)); i += 1; continue
        j = i
        while j < n and src[j] not in ' \t\r\n{}="':
            j += 1
        toks.append(("word", src[i:j])); i = j
        if len(toks) > 1_000_000:
            raise ValueError("markup has too many tokens")
    return toks

def parse_markup(src):
    if not isinstance(src, str):
        raise ValueError("markup source must be text")
    if src.startswith("\ufeff"):
        raise ValueError("BOM is not allowed in markup source")
    if len(src.encode("utf-8")) > MAX_MARKUP_SOURCE:
        raise ValueError("markup source over 4 MiB")
    toks = _lex_markup(src)
    pos, count, ids = 0, [0], set()

    def peek(ahead=0):
        j = pos + ahead
        return toks[j] if j < len(toks) else (None, None)
    def take():
        nonlocal pos
        if pos >= len(toks):
            raise ValueError("unexpected end of markup")
        t = toks[pos]; pos += 1; return t
    def expect(kind, what):
        k, v = take()
        if k != kind:
            raise ValueError(f"expected {what}, got {v!r}")
        return v

    def parse_children(depth, fdepth=0):
        """Children/for blocks up to and including the closing '}'."""
        children = []
        while True:
            k, v = peek()
            if k is None:
                raise ValueError("unterminated children block (missing })")
            if k == "}":
                take(); return children
            if (k, v) == ("word", "for"):
                children.append(parse_for(depth, fdepth))
            elif k == "word" and v in ("for", "in", "if", "else", "true", "false"):
                raise ValueError(f"{v!r} is reserved and cannot be a tag here")
            else:
                children.append(parse_node(depth))
            if len(children) > MAX_CHILDREN:
                raise ValueError("children over 1000 per node")

    def parse_for(depth, fdepth=0):
        if fdepth > MAX_DEPTH:
            raise ValueError('for blocks nested over 64 deep')
        take()  # for
        k, var = take()
        if k != "word":
            raise ValueError("for needs a variable name")
        _check_name(var, "for variable")
        if take() != ("word", "in"):
            raise ValueError("for must be: for <var> in <collection> { ... }")
        k, coll = take()
        if k != "word":
            raise ValueError("for collection must be a state name")
        _check_name(coll, "for collection")
        expect("{", "'{' after for header")
        body = parse_children(depth, fdepth + 1)  # nested for recurses
        return {"tag": "__for__", "id": "", "props": {}, "text": None,
                "var": var, "coll": coll, "children": body}

    def parse_node(depth):
        if depth > MAX_DEPTH:
            raise ValueError("markup nested over 64 deep")
        count[0] += 1
        if count[0] > MAX_NODES:
            raise ValueError("markup over 10000 nodes")
        k, tag = take()
        if k != "word" or not _TAG_RE.match(tag or ""):
            raise ValueError(f"expected a tag name, got {tag!r}")
        if tag in ("for", "in", "if", "else", "true", "false"):
            raise ValueError(f"{tag!r} is reserved and cannot be a tag")
        node = {"tag": tag, "id": "", "props": {}, "text": None, "children": []}
        seen_props = set()
        while True:
            k, v = peek()
            if k == "str":
                take(); node["text"] = v
                k2, v2 = peek()
                if k2 == "word" and peek(1)[0] == "=":
                    raise ValueError("props must come before text")
                break
            if k == "word" and peek(1)[0] == "=":
                take(); take()
                if v in seen_props:
                    raise ValueError(f"duplicate prop {v!r} on <{tag}>")
                seen_props.add(v)
                if not _IDENT_RE.match(v):
                    raise ValueError(f"bad prop name {v!r}")
                if len(seen_props) > MAX_PROPS:
                    raise ValueError("props over 64 per node")
                vk, vv = take()
                if vk == "str":
                    val = vv
                elif vk == "word":
                    val = _literal(vv)
                elif vk == "{":
                    raise ValueError("typed-interp prop values {expr} are "
                                     "roadmap (F3 §6.3), not v1 markup")
                else:
                    raise ValueError(f"prop {v!r} needs a value")
                if v == "id":
                    if not isinstance(val, str) or not _IDENT_RE.match(val):
                        raise ValueError(f"id must be an identifier, got {val!r}")
                    _check_ident(val, MAX_ID, "node id")
                    if val in ids:
                        raise ValueError(f"duplicate id {val!r} in markup")
                    ids.add(val); node["id"] = val
                else:
                    _check_ident(v, MAX_PROP_KEY, "prop key")
                    node["props"][v] = val
                continue
            if k == "word" and v in _KNOWN_PROPS and v not in TAGS:
                raise ValueError(f"bare prop {v!r}: write {v}=true "
                                 "(props need =value)")
            break  # '{', '}', EOF, or next sibling tag
        if peek()[0] == "{":
            take()
            node["children"] = parse_children(depth + 1)
        return node

    if not toks:
        raise ValueError("empty markup")
    root = parse_node(1)
    if pos != len(toks):
        raise ValueError("trailing tokens in markup")
    return root

def _literal(v):
    if v in ("true", "false"): return v == "true"
    if re.fullmatch(r"-?\d+", v):
        n = int(v)
        if not I64_MIN <= n <= I64_MAX:
            raise ValueError(f"int prop value out of i64 range: {v}")
        return n
    if re.fullmatch(r"-?\d+\.\d+(?:[eE][+-]?\d+)?", v):
        f = float(v)
        if not math.isfinite(f):
            raise ValueError(f"float prop value out of range: {v}")
        return f
    if re.fullmatch(r"[A-Za-z_][A-Za-z0-9_.\-]*", v):
        return v  # bare ident: enum / handler / id name
    raise ValueError(f"bad prop value {v!r}")

def _interp_text(s, state, scope, fuel):
    def repl(m):
        fuel.burn()
        v = eval_expr(m.group(1).strip(), state, scope)
        if isinstance(v, bool): return "true" if v else "false"
        if isinstance(v, str): return v
        if _is_int(v): return str(v)
        if isinstance(v, float): return repr(_checked_float(v))
        raise ValueError(f"cannot interpolate {type(v).__name__} into text")
    out = re.sub(r"\{([^{}]+)\}", repl, s)
    if len(out.encode("utf-8")) > MAX_STRING:
        raise ValueError("rendered text over 256 KiB")
    return out

def render_tree(template, state):
    """Expand {expr} text, for-loops, and prop expressions against state.
    Expansion is capped (nodes/depth/children/ids) and missing names or
    non-list for-collections are errors, never silent empties."""
    if not isinstance(template, dict) or not isinstance(state, dict):
        raise ValueError("render needs a template tree and a state map")
    fuel, budget, ids = _Fuel(), [0], set()

    def expand(node, scope, depth, nest=0):
        fuel.burn()
        if nest > 128:
            raise ValueError('template nested too deep')
        if not isinstance(node, dict):
            raise ValueError("template node is not an object")
        if node.get("tag") == "__for__":
            coll_name = node.get("coll")
            if scope and coll_name in scope:
                coll = scope[coll_name]
            elif coll_name in state:
                coll = state[coll_name]
            else:
                raise ValueError(f"for collection {coll_name!r} is not declared state")
            if not isinstance(coll, list):
                raise ValueError(f"for collection {coll_name!r} is not a list")
            out = []
            for item in coll:
                fuel.burn()
                s2 = dict(scope or {}, **{node["var"]: item})
                for c in node.get("children", []):
                    out += expand(c, s2, depth, nest + 1)
                if len(out) > MAX_CHILDREN:
                    raise ValueError("rendered children over 1000 per node")
            return out
        if depth > MAX_DEPTH:
            raise ValueError("rendered tree over 64 deep")
        budget[0] += 1
        if budget[0] > MAX_NODES:
            raise ValueError("rendered tree over 10000 nodes")
        nid = node.get("id", "")
        if nid:
            if nid in ids:
                raise ValueError(f"duplicate rendered id {nid!r}")
            ids.add(nid)
        props = {}
        for k, v in node.get("props", {}).items():
            props[k] = _interp_text(v, state, scope, fuel) \
                if isinstance(v, str) and "{" in v else copy.deepcopy(v)
        if len(props) > MAX_PROPS:
            raise ValueError("props over 64 per node")
        kids = []
        for c in node.get("children", []):
            kids += expand(c, scope, depth + 1, nest + 1)
            if len(kids) > MAX_CHILDREN:
                raise ValueError("rendered children over 1000 per node")
        text = node.get("text")
        rendered = {"id": nid, "props": props,
                    "text": _interp_text(text, state, scope, fuel)
                            if isinstance(text, str) else text,
                    "children": kids}
        if node.get("tag_id") is not None:
            return [dict({"tag_id": node["tag_id"]}, **rendered)]
        if not node.get("tag"):
            raise ValueError("template node has no tag")
        return [dict({"tag": node["tag"]}, **rendered)]

    roots = expand(template, {}, 1)
    if len(roots) != 1:
        raise ValueError("template root must render to exactly one node")
    _validate_tree(roots[0])
    return roots[0]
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
_FIELD_TAGS = {"input": str, "textarea": str, "select": str, "checkbox": bool}

def _tree_handlers(tree):
    out, stack = set(), [tree]
    while stack:
        node = stack.pop()
        for k, v in node.get("props", {}).items():
            if k.startswith("on_") and isinstance(v, str):
                out.add(v)
        stack.extend(node.get("children", []))
    return out

def _tree_fields(tree):
    out, stack = {}, [tree]
    while stack:
        node = stack.pop()
        if node.get("tag") in _FIELD_TAGS and node.get("id"):
            out[node["id"]] = _FIELD_TAGS[node["tag"]]
        stack.extend(node.get("children", []))
    return out

def _check_site(template, script):
    """Load-time markup<->script cross-checks (F4 §3.5, F3 §6/§7)."""
    fields, handlers = {}, set()

    def walk(node, scope):
        if node.get("tag") == "__for__":
            if node["coll"] not in script.state and node["coll"] not in scope:
                raise ValueError(f"for collection {node['coll']!r} is not declared state")
            if node["coll"] in script.state and \
                    not isinstance(script.state[node["coll"]], list):
                raise ValueError(f"for collection {node['coll']!r} is not a list")
            for c in node["children"]:
                walk(c, scope | {node["var"]})
            return
        if node.get("tag") in _FIELD_TAGS and node.get("id"):
            fields[node["id"]] = _FIELD_TAGS[node["tag"]]
        for k, v in node.get("props", {}).items():
            if k.startswith("on_") and isinstance(v, str) and "{" not in v:
                handlers.add(v)
            if isinstance(v, str):
                _check_interp(v, script, scope)
        if isinstance(node.get("text"), str):
            _check_interp(node["text"], script, scope)
        for c in node.get("children", []):
            walk(c, scope)

    def _check_interp(s, script, scope):
        for m in re.finditer(r"\{([^{}]+)\}", s):
            p = _Parser(_lex_script(m.group(1).strip()))
            node = _parse_expr(p)
            if p.peek()[0] != "eof":
                raise ValueError(f"bad interpolation {{{m.group(1)}}}")
            names, inputs = set(), set()
            _expr_names(node, names, inputs)
            if inputs:
                raise ValueError("input.<id> is not allowed in markup interpolation")
            for n in sorted(names):
                if n not in script.state and n not in scope:
                    raise ValueError(f"interpolation name {n!r} is not declared")

    walk(template, set())
    for hname in sorted(handlers):
        if hname not in script.handlers:
            raise ValueError(f"markup handler {hname!r} is not declared in script")
    for field in sorted(script.input_refs):
        if field not in fields:
            raise ValueError(f"input.{field} has no matching field node in markup")

class Site:
    def __init__(self, markup_src, script_src):
        self.template = parse_markup(markup_src)
        self.script_src = script_src
        _check_site(self.template, Script(script_src))  # fail at load, not mid-session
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

def _error_payload(code, detail=""):
    msg = f"{code}: {detail}" if detail else code
    msg = "".join(c if ord(c) >= 0x20 else " " for c in msg)
    raw = msg.encode("utf-8")
    if len(raw) > MAX_ERROR:
        msg = raw[:MAX_ERROR].decode("utf-8", "ignore")
    return enc_str(msg)

def _send_error(conn, code, detail=""):
    try:
        conn.sendall(enc_frame(ERROR, _error_payload(code, detail)))
    except OSError:
        pass

def _session(site, conn):
    try:
        script, tree = site.session()
        greeted = False
        while True:
            frame = read_frame(conn)
            if frame is None: break
            ftype, payload, _ = frame
            if not greeted and ftype != HELLO:
                raise _malformed("first frame must be HELLO")
            if ftype == HELLO:
                if greeted:
                    raise _malformed("second HELLO mid-session")
                if payload:
                    banner, pos = dec_str(payload, 0, MAX_HELLO, what="HELLO banner")
                    _exact(pos, payload, "HELLO payload")
                    if banner != "hypertok/1":
                        raise _malformed(f"bad HELLO banner {banner!r}")
                greeted = True
                conn.sendall(enc_frame(HELLO, enc_str("hypertok/1")))
            elif ftype == GET:
                if payload:
                    raise _malformed("GET payload must be empty in v1")
                conn.sendall(enc_frame(TREE, enc_node(tree)))
            elif ftype == EVENT:
                handler, inputs = _dec_event(payload)
                if handler not in _tree_handlers(tree):
                    _send_error(conn, "handler_unknown",
                                f"no handler {handler!r} in current tree")
                    continue
                fields = _tree_fields(tree)
                bad = None
                for k in list(inputs):
                    if k not in fields:
                        del inputs[k]  # unknown input ids are ignored (F4 §5.3)
                    elif not isinstance(inputs[k], fields[k]) or \
                            (fields[k] is str and isinstance(inputs[k], bool)):
                        bad = k
                if bad is not None:
                    _send_error(conn, "internal",
                                f"E_INPUT_TYPE: input.{bad} has the wrong type")
                    continue
                for fid, typ in fields.items():
                    inputs.setdefault(fid, False if typ is bool else "")
                snapshot = copy.deepcopy(script.state)
                try:
                    script.run(handler, inputs)
                    new = render_tree(site.template, script.state)
                    ops = diff_trees(tree, new)
                except Exception as e:
                    script.state = snapshot  # state and tree stay in sync
                    code = "too_large" if getattr(e, "code", "") == "E_MEMORY" \
                        else "internal"
                    _send_error(conn, code, f"{getattr(e, 'code', type(e).__name__)}: {e}")
                    continue
                tree = new
                conn.sendall(enc_frame(DIFF, enc_ops(ops)))
            elif ftype == PING:
                if payload:
                    raise _malformed("PING payload must be empty")
                conn.sendall(enc_frame(PONG))
            elif ftype == PONG:
                raise _malformed("unsolicited PONG")
            else:
                # Allocated type, wrong role/unfrozen: semantic, stay open.
                _send_error(conn, "unsupported_frame",
                            f"frame type {ftype} not valid on a site session")
    except ProtocolError as e:
        _send_error(conn, e.code, str(e).split(": ", 1)[-1])
    except (ConnectionError, OSError, ValueError):
        pass
    finally:
        conn.close()

def _dec_event(payload):
    handler, pos = dec_str(payload, 0, MAX_HANDLER, ident=True, what="handler name")
    if not handler:
        raise ProtocolError("handler_unknown", "empty handler name")
    n, pos = dec_varint(payload, pos)
    if n > MAX_EVENT_INPUTS:
        raise _too_large("EVENT inputs over 64")
    inputs, prev = {}, None
    for _ in range(n):
        k, pos = dec_str(payload, pos, MAX_PROP_KEY, ident=True, what="input key")
        kb = k.encode("utf-8")
        if prev is not None and kb <= prev:
            raise _malformed("EVENT input keys not strictly ascending")
        prev = kb
        v, pos = dec_value(payload, pos)
        inputs[k] = v
    _exact(pos, payload, "EVENT payload")
    return handler, inputs

dec_event = _dec_event  # public conformance surface

# -------------------------------------------------------------------- client
class Client:
    def __init__(self, host, port):
        self.sock = socket.create_connection((host, port))
        self.tree, self.wire_bytes, self.inputs = None, 0, {}
    def _send(self, ftype, payload=b""):
        data = enc_frame(ftype, payload); self.wire_bytes += len(data)
        self.sock.sendall(data)
    def _recv(self):
        frame = read_frame(self.sock)
        if frame is None:
            raise ConnectionError("server closed the connection")
        ftype, payload, n = frame; self.wire_bytes += n
        if ftype == ERROR:
            msg, pos = dec_str(payload, 0, MAX_ERROR, what="ERROR message")
            _exact(pos, payload, "ERROR payload")
            raise RuntimeError(msg)
        return ftype, payload
    def open(self):
        self._send(HELLO)
        ftype, payload = self._recv()
        if ftype != HELLO:
            raise ProtocolError("unsupported_frame", f"expected HELLO, got type {ftype}")
        if payload:
            banner, pos = dec_str(payload, 0, MAX_HELLO, what="HELLO banner")
            _exact(pos, payload, "HELLO payload")
            if banner != "hypertok/1":
                raise _malformed(f"bad HELLO banner {banner!r}")
        self._send(GET)
        ftype, payload = self._recv()
        if ftype != TREE:
            raise ProtocolError("unsupported_frame", f"expected TREE, got type {ftype}")
        self.tree, pos = dec_node(payload)
        _exact(pos, payload, "TREE payload")
        return self.tree
    def click(self, node_id):
        node = find_node(self.tree, node_id) if self.tree else None
        if node is None: raise KeyError(f"no node #{node_id}")
        handler = node["props"].get("on_click")
        if not handler or not isinstance(handler, str):
            raise ValueError(f"#{node_id} has no on_click")
        _check_ident(handler, MAX_HANDLER, "handler name")
        if len(self.inputs) > MAX_EVENT_INPUTS:
            raise _too_large("EVENT inputs over 64")
        payload = enc_str(handler) + enc_varint(len(self.inputs))
        for k in sorted(self.inputs, key=lambda s: s.encode("utf-8")):
            _check_ident(k, MAX_PROP_KEY, "input key")
            payload += enc_str(k) + enc_value(self.inputs[k])
        self._send(EVENT, payload)
        ftype, payload = self._recv()
        if ftype != DIFF:
            raise ProtocolError("unsupported_frame", f"expected DIFF, got type {ftype}")
        ops, pos = dec_ops(payload)
        _exact(pos, payload, "DIFF payload")
        self.tree = apply_ops(self.tree, ops)  # atomic; tree kept on error
        return ops
    def close(self):
        try: self.sock.close()
        except OSError: pass

def render_text(node, depth=0):
    label = node.get("tag") or f"unknown-{node.get('tag_id')}"
    if node.get("id"): label += f" #{node['id']}"
    if node.get("text"): label += f"  {node['text']!r}"
    lines = ["  " * depth + label]
    for c in node.get("children", []): lines += render_text(c, depth + 1)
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
