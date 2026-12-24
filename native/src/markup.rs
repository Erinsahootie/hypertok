// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//! .htok markup parser + template render (F3), M2 lane: port of the
//! Python reference `parse_markup`/`render_tree` in ../../hypertok.py.
//!
//! Grammar (F3 §3, as built in the reference):
//! `tag [prop=value ...] ["text"] [{ children | for v in xs { ... } }]`
//! with exactly one root node. `id=<ident>` is lifted out of props into
//! the node's id field (never a prop); every other prop — `on_click`
//! included — stays a prop. Bare ident prop values are strings (enum /
//! handler / id names, dots and hyphens allowed inside); string, int,
//! float, and bool prop values keep their types. `{expr}` interpolation
//! runs in text and in string prop values that contain `{`, via
//! [`crate::script::eval_expr`]; typed-interp prop values (`gap={n}`)
//! are roadmap (F3 §6.3) and rejected. Unknown tags travel via the
//! `Tag::from_name` escape. Render expands `for` blocks (loop variable
//! shadows state, nested `for` may iterate an outer loop variable),
//! then validates the result with [`crate::tree::validate_tree`]
//! (duplicate ids, limits, canonical forms).
//!
//! Error codes: the reference raises plain `ValueError` for most markup
//! failures, so those carry the F3 §9 symbolic codes (`E_MARKUP_SYNTAX`,
//! `E_MARKUP_DUP_ID`, `E_MARKUP_DUP_PROP`, `E_MARKUP_LIMIT`,
//! `E_MARKUP_UNDECLARED_STATE`, `E_MARKUP_PROP_TYPE`). Where the
//! reference does carry a code it is preserved: `_check_ident` /
//! `_validate_tree` failures keep their F1 names (`malformed` /
//! `too_large`), interpolation script failures keep the script lane's
//! code, and fuel exhaustion is `E_FUEL`. The reference has no error
//! positions, so details mirror its messages without line/column.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use crate::script::{eval_expr, value_to_text};
use crate::tree::{validate_tree, Node, Tag, KNOWN_TAGS};
use crate::value::Value;
use crate::wire::{
    MAX_CHILDREN_PER_NODE, MAX_NODE_ID_BYTES, MAX_PROPS_PER_NODE, MAX_PROP_KEY_BYTES,
    MAX_STRING_BYTES, MAX_TREE_DEPTH, MAX_TREE_NODES,
};

/// Markup source cap (F3 §8): 4 MiB.
const MAX_MARKUP_SOURCE_BYTES: usize = 4 * 1_048_576;
/// Lexer token cap, as in the reference (which checks it after word
/// tokens; checking after every token only changes which error a
/// over-1M-token brace/string flood gets — it errors either way — and
/// bounds lexer memory).
const MAX_MARKUP_TOKENS: usize = 1_000_000;
/// Combined parse recursion guard (node depth and `for` depth are each
/// capped at 64 separately, as in the reference, but alternating them
/// could otherwise recurse thousands of frames; the reference hits
/// Python's recursion limit on such input). Renderable templates nest
/// at most ~128 deep (the render `nest` cap), so this rejects nothing
/// that could render.
const MAX_PARSE_NEST: usize = 256;
/// Render expansion nesting cap, as in the reference `render_tree`.
const MAX_RENDER_NEST: usize = 128;
/// Render fuel (reference `_Fuel` default): burned per expanded node,
/// per `for` item, and per interpolation replacement.
const RENDER_FUEL: i64 = 100_000;

const RESERVED_TAGS: [&str; 6] = ["for", "in", "if", "else", "true", "false"];
/// Names that may not be `for` variables/collections (reference
/// `_RESERVED`, F4): markup words plus script/capability words.
const RESERVED_NAMES: [&str; 22] = [
    "for", "in", "if", "else", "true", "false", "state", "fn", "persist", "shared", "input", "len",
    "while", "log", "now", "rand_i64", "kv_get", "kv_put", "kv_del", "identity", "after", "fetch",
];
/// Known prop names (reference `_KNOWN_PROPS`): a bare one where a prop
/// or sibling tag could stand is the classic missing-`=value` mistake
/// and errors instead of misparsing as a sibling node.
const KNOWN_PROPS: [&str; 37] = [
    "id",
    "label",
    "tone",
    "disabled",
    "key",
    "live",
    "grow",
    "title",
    "max_width",
    "gap",
    "align",
    "justify",
    "padding",
    "wrap",
    "stack",
    "level",
    "size",
    "error_for",
    "on_click",
    "on_submit",
    "on_input",
    "on_change",
    "type",
    "placeholder",
    "value",
    "autocomplete",
    "readonly",
    "scroll",
    "src",
    "alt",
    "width",
    "height",
    "href",
    "cite",
    "checked",
    "rows",
    "max",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkupError {
    pub code: String,
    pub detail: String,
}

impl MarkupError {
    pub fn new(code: impl Into<String>, detail: impl Into<String>) -> Self {
        MarkupError {
            code: code.into(),
            detail: detail.into(),
        }
    }
    fn syntax(detail: impl Into<String>) -> Self {
        MarkupError::new("E_MARKUP_SYNTAX", detail)
    }
    fn limit(detail: impl Into<String>) -> Self {
        MarkupError::new("E_MARKUP_LIMIT", detail)
    }
}

impl fmt::Display for MarkupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for MarkupError {}

pub type MarkupResult<T> = Result<T, MarkupError>;

/// One template node: a component node, or a `for` block that expands
/// to zero or more nodes at render. Prop values are already typed;
/// string props/text may still contain `{expr}` interpolation.
#[derive(Debug, Clone)]
enum TNode {
    Node {
        tag: String,
        id: String,
        props: BTreeMap<String, Value>,
        text: Option<String>,
        children: Vec<TNode>,
    },
    For {
        var: String,
        coll: String,
        children: Vec<TNode>,
    },
}

/// A parsed .htok template: parse once, render against state per
/// session/diff. Keeps its source for diagnostics/reload checks.
#[derive(Debug, Clone)]
pub struct Template {
    source: String,
    root: TNode,
}

impl Template {
    /// The exact source this template was parsed from.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Root tag name as written (before known/escape resolution).
    pub fn root_tag(&self) -> &str {
        match &self.root {
            TNode::Node { tag, .. } => tag,
            // parse_markup never produces a `for` root.
            TNode::For { .. } => "",
        }
    }

    /// Sorted, de-duplicated handler names bound by `on_*` props
    /// anywhere in the template (including inside `for` bodies).
    /// Interpolated string values are not handler names and are skipped.
    pub fn handler_names(&self) -> Vec<String> {
        fn walk(node: &TNode, out: &mut Vec<String>) {
            match node {
                TNode::Node {
                    props, children, ..
                } => {
                    for (key, value) in props {
                        if key.starts_with("on_") {
                            if let Value::Str(name) = value {
                                if !name.contains('{') {
                                    out.push(name.clone());
                                }
                            }
                        }
                    }
                    for child in children {
                        walk(child, out);
                    }
                }
                TNode::For { children, .. } => {
                    for child in children {
                        walk(child, out);
                    }
                }
            }
        }
        let mut names = Vec::new();
        walk(&self.root, &mut names);
        names.sort();
        names.dedup();
        names
    }

    /// Expand interpolation and `for` blocks against `state`, then
    /// validate the rendered tree (duplicate ids, F2 limits).
    pub fn render(&self, state: &BTreeMap<String, Value>) -> MarkupResult<Node> {
        let mut ctx = RenderCtx {
            fuel: RENDER_FUEL,
            budget: 0,
            ids: HashSet::new(),
        };
        let scope = BTreeMap::new();
        let mut roots = expand(&self.root, state, &scope, 1, 0, &mut ctx)?;
        if roots.len() != 1 {
            return Err(MarkupError::syntax(
                "template root must render to exactly one node",
            ));
        }
        let root = roots.remove(0);
        // Reference: _validate_tree raises ProtocolError; keep its code.
        validate_tree(&root).map_err(|e| MarkupError::new(e.name(), e.detail()))?;
        Ok(root)
    }
}

// ------------------------------------------------------------------ lexer

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Str(String),
    LBrace,
    RBrace,
    Eq,
}

/// String-aware lexer (F3 §2): `//` inside a string is data. A word is
/// a run of characters outside whitespace and `{}="`, so `gap=12`
/// lexes as word/`=`/word and `a//b` is one word, exactly as the
/// reference; `//` only starts a comment at a token boundary.
fn lex_markup(src: &str) -> MarkupResult<Vec<Tok>> {
    let bytes = src.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if matches!(c, b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
            continue;
        }
        if src[i..].starts_with("//") {
            i = match src[i..].find('\n') {
                Some(j) => i + j + 1,
                None => bytes.len(),
            };
            continue;
        }
        match c {
            b'"' => {
                let (value, next) = scan_string(src, i)?;
                toks.push(Tok::Str(value));
                i = next;
            }
            b'{' => {
                toks.push(Tok::LBrace);
                i += 1;
            }
            b'}' => {
                toks.push(Tok::RBrace);
                i += 1;
            }
            b'=' => {
                toks.push(Tok::Eq);
                i += 1;
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && !matches!(
                        bytes[i],
                        b' ' | b'\t' | b'\r' | b'\n' | b'{' | b'}' | b'=' | b'"'
                    )
                {
                    i += 1;
                }
                toks.push(Tok::Word(src[start..i].to_owned()));
            }
        }
        if toks.len() > MAX_MARKUP_TOKENS {
            return Err(MarkupError::limit("markup has too many tokens"));
        }
    }
    Ok(toks)
}

/// JSON-style double-quoted string at `src[start] == '"'`, returning
/// the decoded value and the index past the closing quote. Escapes
/// `\" \\ \/ \b \f \n \r \t \uXXXX` with surrogate pairs; any other
/// escape, a lone surrogate, an unescaped control character, or a
/// missing closing quote is an error (reference `_scan_string`, which
/// defers to `json.loads`; `\{`/`\}` are roadmap and rejected here).
fn scan_string(src: &str, start: usize) -> MarkupResult<(String, usize)> {
    let bytes = src.as_bytes();
    let mut out = String::new();
    let mut i = start + 1;
    loop {
        if i >= bytes.len() {
            return Err(MarkupError::syntax("unterminated string literal"));
        }
        match bytes[i] {
            b'"' => return Ok((out, i + 1)),
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    return Err(MarkupError::syntax("unterminated string literal"));
                }
                let esc = bytes[i];
                i += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let unit = scan_hex4(src, &mut i)?;
                        if (0xD800..0xDC00).contains(&unit) {
                            // High surrogate: must pair with \uDC00..DFFF.
                            if src[i..].starts_with("\\u") {
                                i += 2;
                                let low = scan_hex4(src, &mut i)?;
                                if (0xDC00..0xE000).contains(&low) {
                                    let cp = 0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
                                    match char::from_u32(cp) {
                                        Some(ch) => out.push(ch),
                                        None => {
                                            return Err(MarkupError::syntax(
                                                "lone surrogate in string literal",
                                            ))
                                        }
                                    }
                                } else {
                                    return Err(MarkupError::syntax(
                                        "lone surrogate in string literal",
                                    ));
                                }
                            } else {
                                return Err(MarkupError::syntax(
                                    "lone surrogate in string literal",
                                ));
                            }
                        } else if (0xDC00..0xE000).contains(&unit) {
                            return Err(MarkupError::syntax("lone surrogate in string literal"));
                        } else {
                            match char::from_u32(unit) {
                                Some(ch) => out.push(ch),
                                None => {
                                    return Err(MarkupError::syntax(
                                        "bad string literal (bad \\u escape)",
                                    ))
                                }
                            }
                        }
                    }
                    _ => {
                        return Err(MarkupError::syntax(format!(
                            "bad string literal (bad escape \\{})",
                            esc as char
                        )))
                    }
                }
            }
            c if c < 0x20 => {
                return Err(MarkupError::syntax(
                    "unescaped control character in string literal",
                ))
            }
            _ => {
                // Copy one whole UTF-8 character; delimiters are ASCII
                // and never appear inside a multi-byte sequence.
                let ch_len = src[i..].chars().next().map_or(1, |ch| ch.len_utf8());
                out.push_str(&src[i..i + ch_len]);
                i += ch_len;
            }
        }
    }
}

fn scan_hex4(src: &str, i: &mut usize) -> MarkupResult<u32> {
    let bytes = src.as_bytes();
    if *i + 4 > bytes.len() {
        return Err(MarkupError::syntax("bad string literal (bad \\u escape)"));
    }
    let mut value: u32 = 0;
    for &b in &bytes[*i..*i + 4] {
        let digit = match b {
            b'0'..=b'9' => u32::from(b - b'0'),
            b'a'..=b'f' => u32::from(b - b'a' + 10),
            b'A'..=b'F' => u32::from(b - b'A' + 10),
            _ => return Err(MarkupError::syntax("bad string literal (bad \\u escape)")),
        };
        value = value * 16 + digit;
    }
    *i += 4;
    Ok(value)
}

// ----------------------------------------------------------------- parser

fn is_tag_name(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Reference `_check_name`: ident, no `__` prefix, not reserved.
fn check_name(name: &str, what: &str) -> MarkupResult<()> {
    if !is_ident(name) || name.starts_with("__") {
        return Err(MarkupError::syntax(format!("bad {what} '{name}'")));
    }
    if RESERVED_NAMES.contains(&name) {
        return Err(MarkupError::syntax(format!(
            "'{name}' is reserved and cannot be a {what}"
        )));
    }
    Ok(())
}

/// Reference `_check_ident` length cap: a `too_large` ProtocolError,
/// preserved as-is. (The ident grammar already excludes controls.)
fn check_ident_cap(s: &str, cap: usize, what: &str) -> MarkupResult<()> {
    if s.len() > cap {
        return Err(MarkupError::new(
            "too_large",
            format!("{what} over {cap} bytes"),
        ));
    }
    Ok(())
}

/// Bare-word prop value (reference `_literal`): bool, i64, finite f64,
/// or a bare ident string (enum/handler/id name; dots/hyphens allowed
/// after the first character, so `href=example.tok` works). Anything
/// else — `+1`, `1e5`, `.5`, `12abc` — is an error.
fn literal(v: &str) -> MarkupResult<Value> {
    if v == "true" || v == "false" {
        return Ok(Value::Bool(v == "true"));
    }
    let unsigned = v.strip_prefix('-').unwrap_or(v);
    if !unsigned.is_empty() && unsigned.bytes().all(|b| b.is_ascii_digit()) {
        return match v.parse::<i64>() {
            Ok(n) => Ok(Value::Int(n)),
            Err(_) => Err(MarkupError::limit(format!(
                "int prop value out of i64 range: {v}"
            ))),
        };
    }
    if is_float_literal(v) {
        return match v.parse::<f64>() {
            Ok(f) if f.is_finite() => Ok(Value::Float(f)),
            _ => Err(MarkupError::limit(format!(
                "float prop value out of range: {v}"
            ))),
        };
    }
    let mut chars = v.chars();
    let ident_like = match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {
            chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        }
        _ => false,
    };
    if ident_like {
        return Ok(Value::Str(v.to_owned()));
    }
    Err(MarkupError::syntax(format!("bad prop value '{v}'")))
}

/// `-?digits.digits([eE][+-]?digits)?` — the reference float regex.
fn is_float_literal(v: &str) -> bool {
    let s = v.strip_prefix('-').unwrap_or(v);
    let (mantissa, exponent) = match s.find(['e', 'E']) {
        Some(idx) => (&s[..idx], Some(&s[idx + 1..])),
        None => (s, None),
    };
    let Some(dot) = mantissa.find('.') else {
        return false;
    };
    let (int_part, frac_part) = (&mantissa[..dot], &mantissa[dot + 1..]);
    if int_part.is_empty()
        || frac_part.is_empty()
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    match exponent {
        None => true,
        Some(exp) => {
            let exp = exp
                .strip_prefix('+')
                .or_else(|| exp.strip_prefix('-'))
                .unwrap_or(exp);
            !exp.is_empty() && exp.bytes().all(|b| b.is_ascii_digit())
        }
    }
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    count: usize,
    ids: HashSet<String>,
}

impl Parser {
    fn peek(&self, ahead: usize) -> Option<&Tok> {
        self.toks.get(self.pos + ahead)
    }
    fn take(&mut self) -> MarkupResult<Tok> {
        if self.pos >= self.toks.len() {
            return Err(MarkupError::syntax("unexpected end of markup"));
        }
        let tok = self.toks[self.pos].clone();
        self.pos += 1;
        Ok(tok)
    }
    fn expect_lbrace(&mut self, what: &str) -> MarkupResult<()> {
        match self.take()? {
            Tok::LBrace => Ok(()),
            other => Err(MarkupError::syntax(format!(
                "expected {what}, got {}",
                describe(&other)
            ))),
        }
    }

    /// Children/`for` blocks up to and including the closing `}`.
    fn parse_children(
        &mut self,
        depth: usize,
        fdepth: usize,
        nest: usize,
    ) -> MarkupResult<Vec<TNode>> {
        let mut children = Vec::new();
        loop {
            match self.peek(0) {
                None => {
                    return Err(MarkupError::syntax(
                        "unterminated children block (missing })",
                    ))
                }
                Some(Tok::RBrace) => {
                    self.take()?;
                    return Ok(children);
                }
                Some(Tok::Word(w)) if w == "for" => {
                    children.push(self.parse_for(depth, fdepth, nest)?);
                }
                Some(Tok::Word(w)) if RESERVED_TAGS.contains(&w.as_str()) => {
                    return Err(MarkupError::syntax(format!(
                        "'{w}' is reserved and cannot be a tag here"
                    )))
                }
                _ => children.push(self.parse_node(depth, nest)?),
            }
            if children.len() > MAX_CHILDREN_PER_NODE {
                return Err(MarkupError::limit("children over 1000 per node"));
            }
        }
    }

    fn parse_for(&mut self, depth: usize, fdepth: usize, nest: usize) -> MarkupResult<TNode> {
        if fdepth > MAX_TREE_DEPTH {
            return Err(MarkupError::limit("for blocks nested over 64 deep"));
        }
        if nest > MAX_PARSE_NEST {
            return Err(MarkupError::limit("markup nested too deep"));
        }
        self.take()?; // for
        let var = match self.take()? {
            Tok::Word(w) => w,
            _ => return Err(MarkupError::syntax("for needs a variable name")),
        };
        check_name(&var, "for variable")?;
        match self.take()? {
            Tok::Word(w) if w == "in" => {}
            _ => {
                return Err(MarkupError::syntax(
                    "for must be: for <var> in <collection> { ... }",
                ))
            }
        }
        let coll = match self.take()? {
            Tok::Word(w) => w,
            _ => return Err(MarkupError::syntax("for collection must be a state name")),
        };
        check_name(&coll, "for collection")?;
        self.expect_lbrace("'{' after for header")?;
        // Nested `for` recurses at the same node depth.
        let body = self.parse_children(depth, fdepth + 1, nest + 1)?;
        Ok(TNode::For {
            var,
            coll,
            children: body,
        })
    }

    fn parse_node(&mut self, depth: usize, nest: usize) -> MarkupResult<TNode> {
        if depth > MAX_TREE_DEPTH {
            return Err(MarkupError::limit("markup nested over 64 deep"));
        }
        if nest > MAX_PARSE_NEST {
            return Err(MarkupError::limit("markup nested too deep"));
        }
        self.count += 1;
        if self.count > MAX_TREE_NODES {
            return Err(MarkupError::limit("markup over 10000 nodes"));
        }
        let tag = match self.take()? {
            Tok::Word(w) if is_tag_name(&w) => w,
            other => {
                return Err(MarkupError::syntax(format!(
                    "expected a tag name, got {}",
                    describe(&other)
                )))
            }
        };
        if RESERVED_TAGS.contains(&tag.as_str()) {
            return Err(MarkupError::syntax(format!(
                "'{tag}' is reserved and cannot be a tag"
            )));
        }
        let mut id = String::new();
        let mut props: BTreeMap<String, Value> = BTreeMap::new();
        let mut text: Option<String> = None;
        let mut seen_props: HashSet<String> = HashSet::new();
        loop {
            match self.peek(0) {
                Some(Tok::Str(_)) => {
                    if let Tok::Str(v) = self.take()? {
                        text = Some(v);
                    }
                    if matches!(self.peek(0), Some(Tok::Word(_)))
                        && matches!(self.peek(1), Some(Tok::Eq))
                    {
                        return Err(MarkupError::syntax("props must come before text"));
                    }
                    break;
                }
                Some(Tok::Word(name)) if matches!(self.peek(1), Some(Tok::Eq)) => {
                    let name = name.clone();
                    self.take()?; // name
                    self.take()?; // =
                    if !seen_props.insert(name.clone()) {
                        return Err(MarkupError::new(
                            "E_MARKUP_DUP_PROP",
                            format!("duplicate prop '{name}' on <{tag}>"),
                        ));
                    }
                    if !is_ident(&name) {
                        return Err(MarkupError::syntax(format!("bad prop name '{name}'")));
                    }
                    if seen_props.len() > MAX_PROPS_PER_NODE {
                        return Err(MarkupError::limit("props over 64 per node"));
                    }
                    let value = match self.take()? {
                        Tok::Str(v) => Value::Str(v),
                        Tok::Word(w) => literal(&w)?,
                        Tok::LBrace => {
                            return Err(MarkupError::syntax(
                                "typed-interp prop values {expr} are roadmap \
                                 (F3 §6.3), not v1 markup",
                            ))
                        }
                        _ => {
                            return Err(MarkupError::syntax(format!("prop '{name}' needs a value")))
                        }
                    };
                    if name == "id" {
                        // Lifted out of props into the id field; must be
                        // an identifier (bare or quoted), unique in the
                        // template (a `for` body id repeats at render).
                        let Value::Str(val) = value else {
                            return Err(MarkupError::syntax(format!(
                                "id must be an identifier, got {}",
                                describe_value(&value)
                            )));
                        };
                        if !is_ident(&val) {
                            return Err(MarkupError::syntax(format!(
                                "id must be an identifier, got '{val}'"
                            )));
                        }
                        check_ident_cap(&val, MAX_NODE_ID_BYTES, "node id")?;
                        if !self.ids.insert(val.clone()) {
                            return Err(MarkupError::new(
                                "E_MARKUP_DUP_ID",
                                format!("duplicate id '{val}' in markup"),
                            ));
                        }
                        id = val;
                    } else {
                        check_ident_cap(&name, MAX_PROP_KEY_BYTES, "prop key")?;
                        props.insert(name, value);
                    }
                }
                Some(Tok::Word(w))
                    if KNOWN_PROPS.contains(&w.as_str()) && !KNOWN_TAGS.contains(&w.as_str()) =>
                {
                    return Err(MarkupError::syntax(format!(
                        "bare prop '{w}': write {w}=true (props need =value)"
                    )))
                }
                // '{', '}', EOF, or the next sibling tag.
                _ => break,
            }
        }
        let mut children = Vec::new();
        if matches!(self.peek(0), Some(Tok::LBrace)) {
            self.take()?;
            children = self.parse_children(depth + 1, 0, nest + 1)?;
        }
        Ok(TNode::Node {
            tag,
            id,
            props,
            text,
            children,
        })
    }
}

fn describe(tok: &Tok) -> String {
    match tok {
        Tok::Word(w) => format!("'{w}'"),
        Tok::Str(s) => format!("'{s}'"),
        Tok::LBrace => "'{'".to_owned(),
        Tok::RBrace => "'}'".to_owned(),
        Tok::Eq => "'='".to_owned(),
    }
}

fn describe_value(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_owned(),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Str(s) => format!("'{s}'"),
        Value::List(_) => "[...]".to_owned(),
    }
}

/// Parse .htok markup source into a template (reference `parse_markup`).
pub fn parse_markup(src: &str) -> MarkupResult<Template> {
    if src.starts_with('\u{feff}') {
        return Err(MarkupError::syntax("BOM is not allowed in markup source"));
    }
    if src.len() > MAX_MARKUP_SOURCE_BYTES {
        return Err(MarkupError::limit("markup source over 4 MiB"));
    }
    let toks = lex_markup(src)?;
    if toks.is_empty() {
        return Err(MarkupError::syntax("empty markup"));
    }
    let mut parser = Parser {
        toks,
        pos: 0,
        count: 0,
        ids: HashSet::new(),
    };
    let root = parser.parse_node(1, 0)?;
    if parser.pos != parser.toks.len() {
        return Err(MarkupError::syntax("trailing tokens in markup"));
    }
    Ok(Template {
        source: src.to_owned(),
        root,
    })
}

// ----------------------------------------------------------------- render

struct RenderCtx {
    fuel: i64,
    budget: usize,
    ids: HashSet<String>,
}

impl RenderCtx {
    fn burn(&mut self) -> MarkupResult<()> {
        self.fuel -= 1;
        if self.fuel < 0 {
            return Err(MarkupError::new("E_FUEL", "fuel exhausted"));
        }
        Ok(())
    }
}

/// Expand `{expr}` occurrences, matching the reference regex
/// `\{([^{}]+)\}`: the innermost brace pair wins (`{{count}}` renders
/// `{` + value + `}`), `{}` and unmatched braces stay literal, and the
/// expression is whitespace-trimmed. Only str/int/float/bool values
/// interpolate (reference `_interp_text`); list/null are type errors,
/// and a non-finite float is `E_OVERFLOW` before `value_to_text` sees
/// it. Script failures keep the script lane's code.
fn interp_text(
    s: &str,
    state: &BTreeMap<String, Value>,
    scope: &BTreeMap<String, Value>,
    ctx: &mut RenderCtx,
) -> MarkupResult<String> {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != b'{' && bytes[j] != b'}' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'}' && j > i + 1 {
                ctx.burn()?;
                let expr = s[i + 1..j].trim();
                let value = eval_expr(expr, state, scope)
                    .map_err(|e| MarkupError::new(e.code, e.detail))?;
                match &value {
                    Value::Str(_) | Value::Int(_) | Value::Bool(_) => {
                        out.push_str(&value_to_text(&value))
                    }
                    Value::Float(f) => {
                        if !f.is_finite() {
                            return Err(MarkupError::new("E_OVERFLOW", "float result is NaN/Inf"));
                        }
                        out.push_str(&value_to_text(&value));
                    }
                    Value::Null => {
                        return Err(MarkupError::new(
                            "E_SCRIPT_TYPE",
                            "cannot interpolate NoneType into text",
                        ))
                    }
                    Value::List(_) => {
                        return Err(MarkupError::new(
                            "E_SCRIPT_TYPE",
                            "cannot interpolate list into text",
                        ))
                    }
                }
                i = j + 1;
                if out.len() > MAX_STRING_BYTES {
                    return Err(MarkupError::limit("rendered text over 256 KiB"));
                }
                continue;
            }
        }
        // Copy one whole UTF-8 character (braces are ASCII).
        let ch_len = s[i..].chars().next().map_or(1, |ch| ch.len_utf8());
        out.push_str(&s[i..i + ch_len]);
        i += ch_len;
        if out.len() > MAX_STRING_BYTES {
            return Err(MarkupError::limit("rendered text over 256 KiB"));
        }
    }
    Ok(out)
}

/// Expand one template node to zero or more rendered nodes (reference
/// `render_tree.expand`): `for` blocks repeat their body per item at
/// the same tree depth, everything else renders to exactly one node.
/// Error precedence follows the reference: id, props, children, text.
fn expand(
    node: &TNode,
    state: &BTreeMap<String, Value>,
    scope: &BTreeMap<String, Value>,
    depth: usize,
    nest: usize,
    ctx: &mut RenderCtx,
) -> MarkupResult<Vec<Node>> {
    ctx.burn()?;
    if nest > MAX_RENDER_NEST {
        return Err(MarkupError::limit("template nested too deep"));
    }
    match node {
        TNode::For {
            var,
            coll,
            children,
        } => {
            // Loop scope shadows state, so nested `for` can iterate an
            // outer loop variable; a missing name is an error, never a
            // silent empty, and strings do not iterate character-wise.
            let collection = match scope.get(coll).or_else(|| state.get(coll)) {
                Some(value) => value,
                None => {
                    return Err(MarkupError::new(
                        "E_MARKUP_UNDECLARED_STATE",
                        format!("for collection '{coll}' is not declared state"),
                    ))
                }
            };
            let Value::List(items) = collection else {
                return Err(MarkupError::new(
                    "E_MARKUP_PROP_TYPE",
                    format!("for collection '{coll}' is not a list"),
                ));
            };
            let items = items.clone();
            let mut out = Vec::new();
            for item in items {
                ctx.burn()?;
                let mut inner_scope = scope.clone();
                inner_scope.insert(var.clone(), item);
                for child in children {
                    out.extend(expand(child, state, &inner_scope, depth, nest + 1, ctx)?);
                }
                if out.len() > MAX_CHILDREN_PER_NODE {
                    return Err(MarkupError::limit("rendered children over 1000 per node"));
                }
            }
            Ok(out)
        }
        TNode::Node {
            tag,
            id,
            props,
            text,
            children,
        } => {
            if depth > MAX_TREE_DEPTH {
                return Err(MarkupError::limit("rendered tree over 64 deep"));
            }
            ctx.budget += 1;
            if ctx.budget > MAX_TREE_NODES {
                return Err(MarkupError::limit("rendered tree over 10000 nodes"));
            }
            if !id.is_empty() && !ctx.ids.insert(id.clone()) {
                return Err(MarkupError::new(
                    "E_MARKUP_DUP_ID",
                    format!("duplicate rendered id '{id}'"),
                ));
            }
            let mut rendered_props: BTreeMap<String, Value> = BTreeMap::new();
            for (key, value) in props {
                let value = match value {
                    Value::Str(s) if s.contains('{') => {
                        Value::Str(interp_text(s, state, scope, ctx)?)
                    }
                    other => other.clone(),
                };
                rendered_props.insert(key.clone(), value);
            }
            if rendered_props.len() > MAX_PROPS_PER_NODE {
                return Err(MarkupError::limit("props over 64 per node"));
            }
            let mut kids = Vec::new();
            for child in children {
                kids.extend(expand(child, state, scope, depth + 1, nest + 1, ctx)?);
                if kids.len() > MAX_CHILDREN_PER_NODE {
                    return Err(MarkupError::limit("rendered children over 1000 per node"));
                }
            }
            let rendered_text = match text {
                Some(s) => Some(interp_text(s, state, scope, ctx)?),
                None => None,
            };
            Ok(vec![Node {
                tag: Tag::from_name(tag),
                id: id.clone(),
                props: rendered_props,
                text: rendered_text,
                children: kids,
            }])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COUNTER: &str = include_str!("../../examples/counter.htok");

    fn state(pairs: Vec<(&str, Value)>) -> BTreeMap<String, Value> {
        pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
    }

    /// Render tests that need real `{expr}` evaluation: while the
    /// script lane is still the stub, render fails with its
    /// E_SCRIPT_PARSE and the value assertions are deferred; once
    /// lane 1 lands the same tests assert the rendered tree. Any
    /// other error is a real failure either way.
    fn render_eval_dependent(template: &Template, state: &BTreeMap<String, Value>) -> Option<Node> {
        match template.render(state) {
            Ok(node) => Some(node),
            Err(e) if e.code == "E_SCRIPT_PARSE" => None,
            Err(e) => panic!("unexpected render error: {e}"),
        }
    }

    fn node_parts(node: &TNode) -> (&str, &str, &BTreeMap<String, Value>, Option<&str>, &[TNode]) {
        match node {
            TNode::Node {
                tag,
                id,
                props,
                text,
                children,
            } => (tag, id, props, text.as_deref(), children),
            TNode::For { .. } => panic!("expected component node, got for block"),
        }
    }

    #[test]
    fn counter_structure() {
        let template = parse_markup(COUNTER).unwrap();
        assert_eq!(template.source(), COUNTER);
        assert_eq!(template.root_tag(), "page");
        assert_eq!(template.handler_names(), ["add", "dec", "inc", "reset"]);
        let (tag, id, props, text, children) = node_parts(&template.root);
        assert_eq!(tag, "page");
        assert_eq!(id, "");
        assert_eq!(props.get("title"), Some(&Value::Str("Counter".into())));
        assert_eq!(text, None);
        assert_eq!(children.len(), 1);

        let (tag, _, props, _, children) = node_parts(&children[0]);
        assert_eq!(tag, "column");
        assert_eq!(props.get("gap"), Some(&Value::Int(12)));
        let tags: Vec<&str> = children.iter().map(|c| node_parts(c).0).collect();
        assert_eq!(tags, ["heading", "text", "row", "input", "button", "list"]);

        // id is lifted into the id field, never left in props.
        let (_, id, props, text, _) = node_parts(&children[1]);
        assert_eq!(id, "count");
        assert!(!props.contains_key("id"));
        assert_eq!(text, Some("Count: {count}"));

        // on_click stays a prop, a bare-ident string.
        let (_, _, _, _, buttons) = node_parts(&children[2]);
        let (_, id, props, text, _) = node_parts(&buttons[0]);
        assert_eq!(id, "inc");
        assert_eq!(props.get("on_click"), Some(&Value::Str("inc".into())));
        assert_eq!(text, Some("+1"));

        let (_, id, props, text, _) = node_parts(&children[3]);
        assert_eq!(id, "new_item");
        assert_eq!(
            props.get("placeholder"),
            Some(&Value::Str("New item".into()))
        );
        assert_eq!(text, None);

        // list > for item in items > item "{item}"
        let (_, id, _, _, list_children) = node_parts(&children[5]);
        assert_eq!(id, "items");
        assert_eq!(list_children.len(), 1);
        match &list_children[0] {
            TNode::For {
                var,
                coll,
                children,
            } => {
                assert_eq!(var, "item");
                assert_eq!(coll, "items");
                assert_eq!(children.len(), 1);
                let (tag, _, _, text, _) = node_parts(&children[0]);
                assert_eq!(tag, "item");
                assert_eq!(text, Some("{item}"));
            }
            other => panic!("expected for block, got {other:?}"),
        }
    }

    #[test]
    fn counter_render() {
        // Eval-dependent (pending script lane 1): {count} and {item}.
        let template = parse_markup(COUNTER).unwrap();
        let st = state(vec![
            ("count", Value::Int(0)),
            ("items", Value::List(vec![Value::Str("first item".into())])),
        ]);
        let Some(root) = render_eval_dependent(&template, &st) else {
            return;
        };
        assert_eq!(root.tag, Tag::from_name("page"));
        let column = &root.children[0];
        assert_eq!(column.children[1].id, "count");
        assert_eq!(column.children[1].text.as_deref(), Some("Count: 0"));
        let list = &column.children[5];
        assert_eq!(list.children.len(), 1);
        assert_eq!(list.children[0].tag, Tag::from_name("item"));
        assert_eq!(list.children[0].text.as_deref(), Some("first item"));
        assert!(validate_tree(&root).is_ok());
    }

    #[test]
    fn static_render_prop_types_and_id_lift() {
        let template = parse_markup(
            "page title=\"T\" { widget-x id=w tone=primary-blue href=example.tok \
             gap=-3 ratio=1.5e2 disabled=true label=\"hi\" \"body\" }",
        )
        .unwrap();
        let root = template.render(&state(vec![])).unwrap();
        let w = &root.children[0];
        // Unknown tag travels via the escape.
        assert_eq!(w.tag, Tag::Named("widget-x".into()));
        assert_eq!(w.id, "w");
        assert!(!w.props.contains_key("id"));
        assert_eq!(w.props["tone"], Value::Str("primary-blue".into()));
        assert_eq!(w.props["href"], Value::Str("example.tok".into()));
        assert_eq!(w.props["gap"], Value::Int(-3));
        assert_eq!(w.props["ratio"], Value::Float(150.0));
        assert_eq!(w.props["disabled"], Value::Bool(true));
        assert_eq!(w.props["label"], Value::Str("hi".into()));
        assert_eq!(w.text.as_deref(), Some("body"));
    }

    #[test]
    fn empty_text_is_some_and_absent_text_is_none() {
        let root = parse_markup("page { text \"\" spacer }")
            .unwrap()
            .render(&state(vec![]))
            .unwrap();
        assert_eq!(root.children[0].text, Some(String::new()));
        assert_eq!(root.children[1].text, None);
    }

    #[test]
    fn comments_and_string_escapes() {
        let root = parse_markup(
            "// lead\npage { // inner\n text \"see https://example.tok // now\" } // tail",
        )
        .unwrap()
        .render(&state(vec![]))
        .unwrap();
        assert_eq!(
            root.children[0].text.as_deref(),
            Some("see https://example.tok // now")
        );
        let root = parse_markup(r#"page { text "a\nb \"q\" \\ \/ A😀" }"#)
            .unwrap()
            .render(&state(vec![]))
            .unwrap();
        assert_eq!(
            root.children[0].text.as_deref(),
            Some("a\nb \"q\" \\ / A😀")
        );
    }

    #[test]
    fn literal_braces_do_not_interpolate() {
        // {}, unmatched braces: no regex match, no eval needed.
        let root = parse_markup("page { text \"{} {count\" text \"count}\" }")
            .unwrap()
            .render(&state(vec![]))
            .unwrap();
        assert_eq!(root.children[0].text.as_deref(), Some("{} {count"));
        assert_eq!(root.children[1].text.as_deref(), Some("count}"));
    }

    #[test]
    fn for_expansion_without_eval() {
        let template = parse_markup(
            "page { list { for item in items { item \"x\" } } \
             column { for row in rows { row { for cell in row { text \"y\" } } } } }",
        )
        .unwrap();
        let st = state(vec![
            (
                "items",
                Value::List(vec![Value::Int(1), Value::Int(2), Value::Int(3)]),
            ),
            (
                "rows",
                Value::List(vec![
                    Value::List(vec![Value::Int(1), Value::Int(2)]),
                    Value::List(vec![Value::Int(3)]),
                ]),
            ),
        ]);
        let root = template.render(&st).unwrap();
        assert_eq!(root.children[0].children.len(), 3);
        // Nested for iterates the outer loop variable (scope lookup).
        let rows = &root.children[1].children;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].children.len(), 2);
        assert_eq!(rows[1].children.len(), 1);
        // Empty list renders zero children.
        let root = parse_markup("page { for x in xs { text \"x\" } }")
            .unwrap()
            .render(&state(vec![("xs", Value::List(vec![]))]))
            .unwrap();
        assert!(root.children.is_empty());
    }

    #[test]
    fn for_render_errors() {
        let template = parse_markup("page { for x in xs { text \"x\" } }").unwrap();
        let err = template.render(&state(vec![])).unwrap_err();
        assert_eq!(err.code, "E_MARKUP_UNDECLARED_STATE");
        let err = template
            .render(&state(vec![("xs", Value::Str("abc".into()))]))
            .unwrap_err();
        assert_eq!(err.code, "E_MARKUP_PROP_TYPE");
        // Duplicate rendered id via for expansion.
        let template = parse_markup("page { for x in xs { text id=same \"x\" } }").unwrap();
        let err = template
            .render(&state(vec![(
                "xs",
                Value::List(vec![Value::Int(1), Value::Int(2)]),
            )]))
            .unwrap_err();
        assert_eq!(err.code, "E_MARKUP_DUP_ID");
        // Expansion over the children cap.
        let template = parse_markup("page { for x in xs { item \"x\" } }").unwrap();
        let err = template
            .render(&state(vec![(
                "xs",
                Value::List((0..1001).map(Value::Int).collect()),
            )]))
            .unwrap_err();
        assert_eq!(err.code, "E_MARKUP_LIMIT");
    }

    #[test]
    fn interpolation_in_text_and_string_props() {
        // Eval-dependent (pending script lane 1).
        let template =
            parse_markup("page title=\"Hi {name}\" { text \"{b} {f} {{count}}\" }").unwrap();
        let st = state(vec![
            ("name", Value::Str("Erin".into())),
            ("b", Value::Bool(true)),
            ("f", Value::Float(3.0)),
            ("count", Value::Int(7)),
        ]);
        let Some(root) = render_eval_dependent(&template, &st) else {
            return;
        };
        assert_eq!(root.props["title"], Value::Str("Hi Erin".into()));
        assert_eq!(root.children[0].text.as_deref(), Some("true 3.0 {7}"));
    }

    #[test]
    fn loop_variable_shadows_state() {
        // Eval-dependent (pending script lane 1).
        let template = parse_markup("page { for item in items { text \"{item}\" } }").unwrap();
        let st = state(vec![
            ("item", Value::Str("state".into())),
            ("items", Value::List(vec![Value::Str("loop".into())])),
        ]);
        let Some(root) = render_eval_dependent(&template, &st) else {
            return;
        };
        assert_eq!(root.children[0].text.as_deref(), Some("loop"));
    }

    #[test]
    fn malformed_inputs_error_not_panic() {
        let bad = [
            "",
            "   ",
            "// only a comment",
            "page {",
            "page }",
            "page {} page {}",
            "page { text \"unterminated }",
            "page { for x xs { text \"a\" } }",
            "page { for in xs { } }",
            "page { for x in { } }",
            "page { for __x in xs { } }",
            "page { for x in len { } }",
            "page { 123 }",
            "Page {}",
            "page { if true { text \"a\" } }",
            "page { text \"a\" gap=1 }",                // prop after text
            "page { button disabled \"Go\" }",          // bare prop
            "page { text id=1 \"a\" }",                 // numeric id
            "page { text id=true \"a\" }",              // bool id
            "page { text id=\"a b\" \"a\" }",           // non-ident id
            "page { text gap=1 gap=2 \"a\" }",          // duplicate prop
            "page { text id=a \"x\" text id=a \"y\" }", // duplicate id
            "page { text gap=12abc \"a\" }",            // bad literal
            "page { text gap=+1 \"a\" }",
            "page { text gap=1e5 \"a\" }",
            "page { text gap=.5 \"a\" }",
            "page { text gap={n} \"a\" }", // typed-interp roadmap
            "page { text gap= }",
            "page { text =1 \"a\" }",
            "\u{feff}page {}",
            "page { text \"bad \\q escape\" }",
            "page { text \"bad \\{ escape\" }",
            "page { text \"lone \\ud800 surrogate\" }",
            "page { text \"lone \\udc00 surrogate\" }",
            "for x in xs { text \"a\" }", // for root
            "true {}",
            "page { text \"a\" \"b\" }", // second text string
            "page { \"orphan\" }",
        ];
        for src in bad {
            assert!(parse_markup(src).is_err(), "should reject: {src:?}");
        }
        // Named codes for the F3 §9 cases.
        let err = parse_markup("page { text gap=1 gap=2 \"a\" }").unwrap_err();
        assert_eq!(err.code, "E_MARKUP_DUP_PROP");
        let err = parse_markup("page { text id=a \"x\" text id=a \"y\" }").unwrap_err();
        assert_eq!(err.code, "E_MARKUP_DUP_ID");
        let err = parse_markup("page { text gap=99999999999999999999 \"a\" }").unwrap_err();
        assert_eq!(err.code, "E_MARKUP_LIMIT");
        let err = parse_markup("page { text gap=1.0e999 \"a\" }").unwrap_err();
        assert_eq!(err.code, "E_MARKUP_LIMIT");
    }

    #[test]
    fn limits() {
        let deep = format!("page {{ {} {} }}", "column { ".repeat(70), "} ".repeat(70));
        assert_eq!(parse_markup(&deep).unwrap_err().code, "E_MARKUP_LIMIT");
        let nested_for = format!(
            "page {{ {} {} }}",
            "for x in xs { ".repeat(70),
            "} ".repeat(70)
        );
        assert_eq!(
            parse_markup(&nested_for).unwrap_err().code,
            "E_MARKUP_LIMIT"
        );
        let many_props = format!(
            "page {} {{}}",
            (0..65)
                .map(|i| format!("p{i}={i}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        assert_eq!(
            parse_markup(&many_props).unwrap_err().code,
            "E_MARKUP_LIMIT"
        );
        let many_children = format!("page {{ {} }}", "spacer ".repeat(1001));
        assert_eq!(
            parse_markup(&many_children).unwrap_err().code,
            "E_MARKUP_LIMIT"
        );
        let huge = "x".repeat(MAX_MARKUP_SOURCE_BYTES + 1);
        assert_eq!(parse_markup(&huge).unwrap_err().code, "E_MARKUP_LIMIT");
        // Over-long id/prop key keep the reference too_large code.
        let long_id = format!("page {{ text id={} \"a\" }}", "a".repeat(129));
        assert_eq!(parse_markup(&long_id).unwrap_err().code, "too_large");
        let long_key = format!("page {{ text {}=1 \"a\" }}", "a".repeat(65));
        assert_eq!(parse_markup(&long_key).unwrap_err().code, "too_large");
        // Over-long unknown tag parses, then validate_tree rejects it
        // at render with the F1 code, as in the reference.
        let long_tag = format!("page {{ {} \"a\" }}", "a".repeat(65));
        let template = parse_markup(&long_tag).unwrap();
        assert_eq!(
            template.render(&state(vec![])).unwrap_err().code,
            "too_large"
        );
    }

    #[test]
    fn truncation_sweep_no_panic() {
        // Every prefix of the counter example: parse (and render when
        // it parses) must return Ok/Err, never panic or hang.
        let st = state(vec![
            ("count", Value::Int(0)),
            ("items", Value::List(vec![Value::Str("first item".into())])),
        ]);
        for (i, _) in COUNTER.char_indices() {
            if let Ok(template) = parse_markup(&COUNTER[..i]) {
                let _ = template.render(&st);
            }
        }
        if let Ok(template) = parse_markup(COUNTER) {
            let _ = template.render(&st);
        }
        // Brace/quote soup prefixes too.
        let soup = "page{a=\"{x}\"}for x in xs{text\"\\\\u00\"}}//tail";
        for (i, _) in soup.char_indices() {
            if let Ok(template) = parse_markup(&soup[..i]) {
                let _ = template.render(&st);
            }
        }
    }
}
