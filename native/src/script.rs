// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//! Tok-subset script interpreter (F4 S1), M2 lane: std-only Rust port of
//! the Python reference `Script` / `eval_expr` in ../../hypertok.py
//! (`_lex_script` through `_exec_block`, `_interp_text`).
//!
//! Semantics matched to the reference: typed `state` declarations
//! (annotation optional, inferred from the literal as in Python),
//! `fn name() { ... }` handlers, assignment / compound assignment
//! (`+= -= *= /= %=`), `list.append(expr)`, `if`/`else`, `input.<field>`,
//! expressions with `&&`/`||`/`!` (short-circuit), comparisons,
//! arithmetic (checked i64, truncating division, dividend-sign
//! remainder, string `+` concatenation), `len()`, indexing, list
//! literals. No loops (`for` is S2-reserved, `while` is never in the
//! subset), no calls besides `len()`, no attribute access besides
//! `input.<id>` and statement-level `append` — structurally, by grammar.
//!
//! Handlers are atomic, as in Python `Script.run`: execution runs on a
//! copy of the state and commits only on success, so a trap (fuel,
//! overflow, type, bounds, ...) leaves the state exactly as before.
//! Fuel defaults to 100,000 units (F4 §7), burned per statement and
//! per expression node, plus a size-proportional charge for string
//! concatenation and append, mirroring the reference accounting.
//!
//! Error codes: `E_SCRIPT_TYPE` for type/name errors and the trap
//! codes `E_FUEL`, `E_OVERFLOW`, `E_DIV_ZERO`, `E_BOUNDS`, `E_MEMORY`,
//! `E_INPUT_TYPE` are the reference's `ScriptError` codes. Lex/parse
//! failures are plain `ValueError` in Python (no code); here they use
//! `E_SCRIPT_PARSE`. An unknown handler is a `KeyError` in Python;
//! here the code is the F4 §8 wire name `handler_unknown` with the
//! reference's detail text (`no handler <name>`).
//!
//! No panics on malformed input: source size, expression/block/type
//! nesting, token counts, and list sizes are all capped, expression
//! evaluation and AST teardown are iterative (a long `1+1+1+...` chain
//! neither overflows the stack nor hangs; fuel bounds execution).

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::value::Value;

// Limits mirrored from hypertok.py (F1 §7 / F4 §7 starting values).
const MAX_LIST: usize = 10_000; // wire list cap (inputs, list literals)
const MAX_VALUE_DEPTH: usize = 64;
const MAX_PROP_KEY: usize = 64;
const MAX_EVENT_INPUTS: usize = 64;
const MAX_SCRIPT_SOURCE: usize = 1_048_576;
const MAX_STATE_STRING: usize = 262_144;
const MAX_STATE_LIST: usize = 100_000;
const MAX_STATE_SERIALISED: usize = 1_048_576;
const MAX_EXPR_TOKENS: usize = 512;
const MAX_EXPR_DEPTH: u32 = 64;
const MAX_BLOCK_DEPTH: u32 = 64;
const MAX_STMTS_PER_BLOCK: usize = 100_000;
const MAX_EXPR_SOURCE_CHARS: usize = 65_536;

/// Default handler / expression fuel budget (F4 §7).
pub const DEFAULT_FUEL: u64 = 100_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptError {
    pub code: String,
    pub detail: String,
}

impl ScriptError {
    pub fn new(code: impl Into<String>, detail: impl Into<String>) -> Self {
        ScriptError {
            code: code.into(),
            detail: detail.into(),
        }
    }
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for ScriptError {}

pub type ScriptResult<T> = Result<T, ScriptError>;

fn parse_err(detail: impl Into<String>) -> ScriptError {
    ScriptError::new("E_SCRIPT_PARSE", detail)
}
fn type_err(detail: impl Into<String>) -> ScriptError {
    ScriptError::new("E_SCRIPT_TYPE", detail)
}

/// Python type name of a value, for error details matching the oracle.
fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Int(_) => "int",
        Value::Float(_) => "float",
        Value::Str(_) => "str",
        Value::List(_) => "list",
    }
}

const RESERVED: &[&str] = &[
    "for", "in", "if", "else", "true", "false", "state", "fn", "persist", "shared", "input", "len",
    "while", "log", "now", "rand_i64", "kv_get", "kv_put", "kv_del", "identity", "after", "fetch",
];

fn check_name(name: &str, what: &str) -> ScriptResult<()> {
    // Lexer already restricts idents to [A-Za-z_][A-Za-z0-9_]*.
    if name.starts_with("__") {
        return Err(parse_err(format!("bad {what} '{name}'")));
    }
    if RESERVED.contains(&name) {
        return Err(parse_err(format!(
            "'{name}' is reserved and cannot be a {what}"
        )));
    }
    Ok(())
}

// ------------------------------------------------------------------ lexer

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    /// Integer literal magnitude (<= 2^63; the sign is a unary minus, so
    /// -9223372036854775808 lexes, as in Python).
    Int(u64),
    Float(f64),
    Str(String),
    Ident(String),
    Sym(&'static str),
    Eof,
}

impl Tok {
    fn describe(&self) -> String {
        match self {
            Tok::Int(n) => n.to_string(),
            Tok::Float(f) => f.to_string(),
            Tok::Str(s) => format!("{s:?}"),
            Tok::Ident(s) => s.clone(),
            Tok::Sym(s) => (*s).to_string(),
            Tok::Eof => "None".to_string(),
        }
    }
}

/// JSON-style double-quoted string at `chars[i] == '"'`; returns the
/// value and the index just past the closing quote. Mirrors Python
/// `_scan_string` (json.loads escapes, lone surrogates rejected,
/// unescaped control characters rejected).
fn scan_string(chars: &[char], start: usize) -> ScriptResult<(String, usize)> {
    let mut out = String::new();
    let mut i = start + 1;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '"' => return Ok((out, i + 1)),
            '\\' => {
                i += 1;
                let esc = *chars
                    .get(i)
                    .ok_or_else(|| parse_err("unterminated string literal"))?;
                i += 1;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let hi = scan_hex4(chars, &mut i)?;
                        if (0xD800..0xDC00).contains(&hi) {
                            // High surrogate: must pair with \uDC00-\uDFFF.
                            if chars.get(i) == Some(&'\\') && chars.get(i + 1) == Some(&'u') {
                                i += 2;
                                let lo = scan_hex4(chars, &mut i)?;
                                if (0xDC00..0xE000).contains(&lo) {
                                    let cp = 0x10000
                                        + (((hi - 0xD800) as u32) << 10)
                                        + (lo - 0xDC00) as u32;
                                    out.push(
                                        char::from_u32(cp)
                                            .ok_or_else(|| parse_err("bad string literal"))?,
                                    );
                                } else {
                                    return Err(parse_err("lone surrogate in string literal"));
                                }
                            } else {
                                return Err(parse_err("lone surrogate in string literal"));
                            }
                        } else if (0xDC00..0xE000).contains(&hi) {
                            return Err(parse_err("lone surrogate in string literal"));
                        } else {
                            out.push(
                                char::from_u32(hi as u32)
                                    .ok_or_else(|| parse_err("bad string literal"))?,
                            );
                        }
                    }
                    _ => return Err(parse_err("bad string literal: invalid escape")),
                }
            }
            c if (c as u32) < 0x20 => {
                return Err(parse_err("unescaped control character in string literal"));
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    Err(parse_err("unterminated string literal"))
}

fn scan_hex4(chars: &[char], i: &mut usize) -> ScriptResult<u16> {
    let mut v: u16 = 0;
    for _ in 0..4 {
        let c = *chars
            .get(*i)
            .ok_or_else(|| parse_err("bad string literal: short \\u escape"))?;
        let d = c
            .to_digit(16)
            .ok_or_else(|| parse_err("bad string literal: non-hex \\u escape"))?;
        v = (v << 4) | d as u16;
        *i += 1;
    }
    Ok(v)
}

fn lex(src: &str) -> ScriptResult<Vec<Tok>> {
    let chars: Vec<char> = src.chars().collect();
    let (mut toks, mut i, n) = (Vec::new(), 0usize, chars.len());
    while i < n {
        let c = chars[i];
        if matches!(c, ' ' | '\t' | '\r' | '\n') {
            i += 1;
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            // Comment, only outside strings (strings are scanned whole).
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '"' {
            let (v, next) = scan_string(&chars, i)?;
            toks.push(Tok::Str(v));
            i = next;
            continue;
        }
        if c.is_ascii_digit() {
            // \d+(?:\.\d+)?(?:[eE][+-]?\d+)?  (Python _lex_script regex)
            let start = i;
            while i < n && chars[i].is_ascii_digit() {
                i += 1;
            }
            let mut is_float = false;
            if chars.get(i) == Some(&'.') && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit()) {
                is_float = true;
                i += 1;
                while i < n && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if matches!(chars.get(i), Some('e') | Some('E')) {
                let mut j = i + 1;
                if matches!(chars.get(j), Some('+') | Some('-')) {
                    j += 1;
                }
                if chars.get(j).is_some_and(|d| d.is_ascii_digit()) {
                    is_float = true;
                    i = j;
                    while i < n && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let text: String = chars[start..i].iter().collect();
            if is_float {
                let v: f64 = text
                    .parse()
                    .map_err(|_| parse_err(format!("bad float literal {text}")))?;
                if !v.is_finite() {
                    return Err(parse_err("float literal out of range"));
                }
                toks.push(Tok::Float(v));
            } else {
                // Magnitude cap 2^63 so -9223372036854775808 can form.
                let mut mag: u128 = 0;
                for d in text.bytes() {
                    mag = mag.saturating_mul(10).saturating_add((d - b'0') as u128);
                    if mag > (1u128 << 63) {
                        return Err(parse_err("int literal out of i64 range"));
                    }
                }
                toks.push(Tok::Int(mag as u64));
            }
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            toks.push(Tok::Ident(chars[start..i].iter().collect()));
            continue;
        }
        let two: Option<&'static str> = match (c, chars.get(i + 1)) {
            ('=', Some('=')) => Some("=="),
            ('!', Some('=')) => Some("!="),
            ('<', Some('=')) => Some("<="),
            ('>', Some('=')) => Some(">="),
            ('&', Some('&')) => Some("&&"),
            ('|', Some('|')) => Some("||"),
            ('+', Some('=')) => Some("+="),
            ('-', Some('=')) => Some("-="),
            ('*', Some('=')) => Some("*="),
            ('/', Some('=')) => Some("/="),
            ('%', Some('=')) => Some("%="),
            _ => None,
        };
        if let Some(sym) = two {
            toks.push(Tok::Sym(sym));
            i += 2;
            continue;
        }
        let one: Option<&'static str> = match c {
            '=' => Some("="),
            '<' => Some("<"),
            '>' => Some(">"),
            '+' => Some("+"),
            '-' => Some("-"),
            '*' => Some("*"),
            '/' => Some("/"),
            '%' => Some("%"),
            '!' => Some("!"),
            '(' => Some("("),
            ')' => Some(")"),
            '[' => Some("["),
            ']' => Some("]"),
            '{' => Some("{"),
            '}' => Some("}"),
            ',' => Some(","),
            ';' => Some(";"),
            ':' => Some(":"),
            '.' => Some("."),
            _ => None,
        };
        if let Some(sym) = one {
            toks.push(Tok::Sym(sym));
            i += 1;
            continue;
        }
        return Err(parse_err(format!("unexpected character {c:?} in script")));
    }
    toks.push(Tok::Eof);
    Ok(toks)
}

// -------------------------------------------------------------------- AST

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

impl BinOp {
    fn as_str(self) -> &'static str {
        match self {
            BinOp::Or => "||",
            BinOp::And => "&&",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Mod => "%",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnOp {
    Not,
    Neg,
}

enum ExprKind {
    Lit(Value),
    List(Vec<Expr>),
    Name(String),
    Input(String),
    Len(Box<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
}

struct Expr {
    kind: ExprKind,
}

impl Expr {
    fn new(kind: ExprKind) -> Expr {
        Expr { kind }
    }
}

/// Shallow Debug: derived Debug would recurse down a deep binary
/// chain and overflow the stack when merely printing a Script.
impl fmt::Debug for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tag = match &self.kind {
            ExprKind::Lit(v) => return write!(f, "Lit({v:?})"),
            ExprKind::List(items) => return write!(f, "List({} items)", items.len()),
            ExprKind::Name(n) => return write!(f, "Name({n:?})"),
            ExprKind::Input(n) => return write!(f, "Input({n:?})"),
            ExprKind::Len(_) => "Len(..)",
            ExprKind::Index(..) => "Index(..)",
            ExprKind::Unary(op, _) => return write!(f, "Unary({op:?}, ..)"),
            ExprKind::Binary(op, ..) => return write!(f, "Binary({op:?}, ..)"),
        };
        f.write_str(tag)
    }
}

/// Iterative Clone, for the same deep-chain reason as Drop below
/// (cloning a Script per session must not overflow the stack).
impl Clone for Expr {
    fn clone(&self) -> Expr {
        let mut stack: Vec<(&Expr, bool)> = vec![(self, false)];
        let mut results: Vec<Expr> = Vec::new();
        while let Some((e, visited)) = stack.pop() {
            match &e.kind {
                ExprKind::Lit(v) => results.push(Expr::new(ExprKind::Lit(v.clone()))),
                ExprKind::Name(n) => results.push(Expr::new(ExprKind::Name(n.clone()))),
                ExprKind::Input(n) => results.push(Expr::new(ExprKind::Input(n.clone()))),
                ExprKind::List(items) if !visited => {
                    stack.push((e, true));
                    for item in items.iter().rev() {
                        stack.push((item, false));
                    }
                }
                ExprKind::Len(a) if !visited => {
                    stack.push((e, true));
                    stack.push((a, false));
                }
                ExprKind::Unary(_, a) if !visited => {
                    stack.push((e, true));
                    stack.push((a, false));
                }
                ExprKind::Index(a, b) if !visited => {
                    stack.push((e, true));
                    stack.push((b, false));
                    stack.push((a, false));
                }
                ExprKind::Binary(_, a, b) if !visited => {
                    stack.push((e, true));
                    stack.push((b, false));
                    stack.push((a, false));
                }
                _ => {
                    // Visited interior node: child clones are the top
                    // entries of `results`, in left-to-right order.
                    let child_count = match &e.kind {
                        ExprKind::List(items) => items.len(),
                        ExprKind::Index(..) | ExprKind::Binary(..) => 2,
                        _ => 1,
                    };
                    let mut children: Vec<Expr> =
                        results.drain(results.len() - child_count..).collect();
                    let kind = match &e.kind {
                        ExprKind::List(_) => ExprKind::List(children),
                        ExprKind::Len(_) => ExprKind::Len(Box::new(children.remove(0))),
                        ExprKind::Unary(op, _) => {
                            ExprKind::Unary(*op, Box::new(children.remove(0)))
                        }
                        ExprKind::Index(..) => {
                            let b = children.remove(1);
                            let a = children.remove(0);
                            ExprKind::Index(Box::new(a), Box::new(b))
                        }
                        ExprKind::Binary(op, ..) => {
                            let b = children.remove(1);
                            let a = children.remove(0);
                            ExprKind::Binary(*op, Box::new(a), Box::new(b))
                        }
                        _ => ExprKind::Lit(Value::Null),
                    };
                    results.push(Expr::new(kind));
                }
            }
        }
        results
            .pop()
            .unwrap_or_else(|| Expr::new(ExprKind::Lit(Value::Null)))
    }
}

/// Iterative teardown: a left-deep binary chain (`1+1+1+...`) can be
/// tens of thousands of nodes deep within the source cap, and the
/// derived recursive drop would overflow the stack.
impl Drop for Expr {
    fn drop(&mut self) {
        fn take_children(kind: &mut ExprKind, stack: &mut Vec<Expr>) {
            let old = std::mem::replace(kind, ExprKind::Lit(Value::Null));
            match old {
                ExprKind::List(items) => stack.extend(items),
                ExprKind::Len(a) | ExprKind::Unary(_, a) => stack.push(*a),
                ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
                    stack.push(*a);
                    stack.push(*b);
                }
                _ => {}
            }
        }
        let mut stack: Vec<Expr> = Vec::new();
        take_children(&mut self.kind, &mut stack);
        while let Some(mut e) = stack.pop() {
            // e.kind is replaced with a leaf before e itself drops, so
            // the nested Drop call sees no children (depth 1).
            take_children(&mut e.kind, &mut stack);
        }
    }
}

#[derive(Debug, Clone)]
enum Stmt {
    If {
        cond: Expr,
        then: Vec<Stmt>,
        els: Vec<Stmt>,
    },
    Append {
        name: String,
        arg: Expr,
    },
    /// `op: None` is plain `=`; `Some` is the compound operator.
    Assign {
        name: String,
        op: Option<BinOp>,
        expr: Expr,
    },
}

/// Declared/inferred state type. `List(None)` is the inferred type of
/// an empty list literal: element type unknown, any (valid) element
/// accepted, exactly as Python's `("list", None)`.
#[derive(Debug, Clone, PartialEq)]
enum Type {
    I64,
    F64,
    Str,
    Bool,
    List(Option<Box<Type>>),
}

// ----------------------------------------------------------------- parser

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos.min(self.toks.len() - 1)]
    }
    fn take(&mut self) -> Tok {
        let t = self.peek().clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }
    fn at_sym(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Sym(x) if *x == s)
    }
    fn at_ident(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Ident(x) if x == s)
    }
    fn eat_sym(&mut self, s: &str) -> bool {
        if self.at_sym(s) {
            self.take();
            true
        } else {
            false
        }
    }
    fn expect_sym(&mut self, s: &str) -> ScriptResult<()> {
        if self.eat_sym(s) {
            Ok(())
        } else {
            Err(parse_err(format!(
                "expected '{s}', got '{}'",
                self.peek().describe()
            )))
        }
    }
    fn expect_ident(&mut self, what: &str) -> ScriptResult<String> {
        match self.take() {
            Tok::Ident(name) => Ok(name),
            other => Err(parse_err(format!(
                "expected {what}, got '{}'",
                other.describe()
            ))),
        }
    }
}

fn parse_expr(p: &mut Parser, depth: u32) -> ScriptResult<Expr> {
    if depth > MAX_EXPR_DEPTH {
        return Err(parse_err("expression nested too deep"));
    }
    parse_or(p, depth)
}

fn parse_or(p: &mut Parser, depth: u32) -> ScriptResult<Expr> {
    let mut left = parse_and(p, depth)?;
    while p.eat_sym("||") {
        let right = parse_and(p, depth)?;
        left = Expr::new(ExprKind::Binary(BinOp::Or, Box::new(left), Box::new(right)));
    }
    Ok(left)
}

fn parse_and(p: &mut Parser, depth: u32) -> ScriptResult<Expr> {
    let mut left = parse_cmp(p, depth)?;
    while p.eat_sym("&&") {
        let right = parse_cmp(p, depth)?;
        left = Expr::new(ExprKind::Binary(
            BinOp::And,
            Box::new(left),
            Box::new(right),
        ));
    }
    Ok(left)
}

fn cmp_op(tok: &Tok) -> Option<BinOp> {
    match tok {
        Tok::Sym("==") => Some(BinOp::Eq),
        Tok::Sym("!=") => Some(BinOp::Ne),
        Tok::Sym("<") => Some(BinOp::Lt),
        Tok::Sym("<=") => Some(BinOp::Le),
        Tok::Sym(">") => Some(BinOp::Gt),
        Tok::Sym(">=") => Some(BinOp::Ge),
        _ => None,
    }
}

fn parse_cmp(p: &mut Parser, depth: u32) -> ScriptResult<Expr> {
    let left = parse_add(p, depth)?;
    if let Some(op) = cmp_op(p.peek()) {
        p.take();
        let right = parse_add(p, depth)?;
        if cmp_op(p.peek()).is_some() {
            return Err(parse_err("comparison is non-associative (a < b < c)"));
        }
        return Ok(Expr::new(ExprKind::Binary(
            op,
            Box::new(left),
            Box::new(right),
        )));
    }
    Ok(left)
}

fn parse_add(p: &mut Parser, depth: u32) -> ScriptResult<Expr> {
    let mut left = parse_mul(p, depth)?;
    loop {
        let op = if p.eat_sym("+") {
            BinOp::Add
        } else if p.eat_sym("-") {
            BinOp::Sub
        } else {
            return Ok(left);
        };
        let right = parse_mul(p, depth)?;
        left = Expr::new(ExprKind::Binary(op, Box::new(left), Box::new(right)));
    }
}

fn parse_mul(p: &mut Parser, depth: u32) -> ScriptResult<Expr> {
    let mut left = parse_unary(p, depth)?;
    loop {
        let op = if p.eat_sym("*") {
            BinOp::Mul
        } else if p.eat_sym("/") {
            BinOp::Div
        } else if p.eat_sym("%") {
            BinOp::Mod
        } else {
            return Ok(left);
        };
        let right = parse_unary(p, depth)?;
        left = Expr::new(ExprKind::Binary(op, Box::new(left), Box::new(right)));
    }
}

fn parse_unary(p: &mut Parser, depth: u32) -> ScriptResult<Expr> {
    if depth > MAX_EXPR_DEPTH {
        return Err(parse_err("expression nested too deep"));
    }
    if p.eat_sym("!") {
        let inner = parse_unary(p, depth + 1)?;
        return Ok(Expr::new(ExprKind::Unary(UnOp::Not, Box::new(inner))));
    }
    if p.eat_sym("-") {
        match p.peek().clone() {
            // Folded so -9223372036854775808 is representable.
            Tok::Int(mag) => {
                p.take();
                let v = (-(mag as i128)) as i64;
                return Ok(Expr::new(ExprKind::Lit(Value::Int(v))));
            }
            Tok::Float(f) => {
                p.take();
                let v = if f == 0.0 { 0.0 } else { -f };
                return Ok(Expr::new(ExprKind::Lit(Value::Float(v))));
            }
            _ => {}
        }
        let inner = parse_unary(p, depth + 1)?;
        return Ok(Expr::new(ExprKind::Unary(UnOp::Neg, Box::new(inner))));
    }
    parse_postfix(p, depth)
}

fn parse_postfix(p: &mut Parser, depth: u32) -> ScriptResult<Expr> {
    let mut node = parse_primary(p, depth)?;
    while p.eat_sym("[") {
        let idx = parse_expr(p, depth + 1)?;
        p.expect_sym("]")?;
        node = Expr::new(ExprKind::Index(Box::new(node), Box::new(idx)));
    }
    Ok(node)
}

fn parse_primary(p: &mut Parser, depth: u32) -> ScriptResult<Expr> {
    match p.take() {
        Tok::Int(mag) => {
            if mag > i64::MAX as u64 {
                return Err(parse_err("int literal out of i64 range"));
            }
            Ok(Expr::new(ExprKind::Lit(Value::Int(mag as i64))))
        }
        Tok::Float(f) => Ok(Expr::new(ExprKind::Lit(Value::Float(f)))),
        Tok::Str(s) => Ok(Expr::new(ExprKind::Lit(Value::Str(s)))),
        Tok::Sym("(") => {
            let node = parse_expr(p, depth + 1)?;
            p.expect_sym(")")?;
            Ok(node)
        }
        Tok::Sym("[") => {
            let mut items = Vec::new();
            if !p.at_sym("]") {
                loop {
                    items.push(parse_expr(p, depth + 1)?);
                    if items.len() > MAX_LIST {
                        return Err(parse_err("list literal too long"));
                    }
                    if !p.eat_sym(",") {
                        break;
                    }
                }
            }
            p.expect_sym("]")?;
            Ok(Expr::new(ExprKind::List(items)))
        }
        Tok::Ident(name) => {
            match name.as_str() {
                "true" => return Ok(Expr::new(ExprKind::Lit(Value::Bool(true)))),
                "false" => return Ok(Expr::new(ExprKind::Lit(Value::Bool(false)))),
                "input" => {
                    p.expect_sym(".")?;
                    let field = p.expect_ident("input field name")?;
                    check_name(&field, "input field name")?;
                    return Ok(Expr::new(ExprKind::Input(field)));
                }
                "len" => {
                    p.expect_sym("(")?;
                    let arg = parse_expr(p, depth + 1)?;
                    p.expect_sym(")")?;
                    return Ok(Expr::new(ExprKind::Len(Box::new(arg))));
                }
                _ => {}
            }
            check_name(&name, "name")?;
            if p.at_sym(".") {
                return Err(parse_err(format!(
                    "attribute access {name}.… is not in the subset \
                     (only input.<id> and list.append in statements)"
                )));
            }
            if p.at_sym("(") {
                return Err(parse_err(format!(
                    "call to {name}() is not in the subset (only len())"
                )));
            }
            Ok(Expr::new(ExprKind::Name(name)))
        }
        other => Err(parse_err(format!(
            "unexpected '{}' in expression",
            other.describe()
        ))),
    }
}

/// Collect names read and input fields referenced (iterative; the AST
/// can be a deep binary chain).
fn expr_names(expr: &Expr, names: &mut BTreeSet<String>, inputs: &mut BTreeSet<String>) {
    let mut stack: Vec<&Expr> = vec![expr];
    while let Some(e) = stack.pop() {
        match &e.kind {
            ExprKind::Name(n) => {
                names.insert(n.clone());
            }
            ExprKind::Input(f) => {
                inputs.insert(f.clone());
            }
            ExprKind::List(items) => stack.extend(items.iter()),
            ExprKind::Len(a) | ExprKind::Unary(_, a) => stack.push(a),
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
                stack.push(a);
                stack.push(b);
            }
            ExprKind::Lit(_) => {}
        }
    }
}

fn parse_type(p: &mut Parser, depth: u32) -> ScriptResult<Type> {
    if depth > MAX_VALUE_DEPTH as u32 {
        return Err(parse_err("type nested too deep"));
    }
    if p.eat_sym("[") {
        let inner = parse_type(p, depth + 1)?;
        p.expect_sym("]")?;
        return Ok(Type::List(Some(Box::new(inner))));
    }
    let name = p.expect_ident("type name")?;
    match name.as_str() {
        "i64" => Ok(Type::I64),
        "f64" => Ok(Type::F64),
        "str" => Ok(Type::Str),
        "bool" => Ok(Type::Bool),
        _ => Err(parse_err(format!("unknown type '{name}'"))),
    }
}

/// State initialiser: a literal or literal list only (F4 §3.4).
fn parse_literal(p: &mut Parser, depth: u32) -> ScriptResult<Value> {
    if depth > MAX_VALUE_DEPTH as u32 {
        return Err(parse_err("state literal nested too deep"));
    }
    match p.take() {
        Tok::Str(s) => Ok(Value::Str(s)),
        Tok::Float(f) => Ok(Value::Float(f)),
        Tok::Int(mag) => {
            if mag > i64::MAX as u64 {
                Err(parse_err("int literal out of i64 range"))
            } else {
                Ok(Value::Int(mag as i64))
            }
        }
        Tok::Sym("-") => match p.take() {
            Tok::Int(mag) => Ok(Value::Int((-(mag as i128)) as i64)),
            Tok::Float(f) => Ok(Value::Float(if f == 0.0 { 0.0 } else { -f })),
            _ => Err(parse_err("bad negative literal")),
        },
        Tok::Ident(name) if name == "true" => Ok(Value::Bool(true)),
        Tok::Ident(name) if name == "false" => Ok(Value::Bool(false)),
        Tok::Sym("[") => {
            let mut items = Vec::new();
            if !p.at_sym("]") {
                loop {
                    items.push(parse_literal(p, depth + 1)?);
                    if items.len() > MAX_STATE_LIST {
                        return Err(parse_err("state list literal too long"));
                    }
                    if !p.eat_sym(",") {
                        break;
                    }
                }
            }
            p.expect_sym("]")?;
            Ok(Value::List(items))
        }
        _ => Err(parse_err("state initialiser must be a literal")),
    }
}

fn parse_block(p: &mut Parser, depth: u32) -> ScriptResult<Vec<Stmt>> {
    if depth > MAX_BLOCK_DEPTH {
        return Err(parse_err("blocks nested too deep"));
    }
    p.expect_sym("{")?;
    let mut stmts = Vec::new();
    while !p.at_sym("}") {
        if matches!(p.peek(), Tok::Eof) {
            return Err(parse_err("unterminated block"));
        }
        stmts.push(parse_stmt(p, depth)?);
        if stmts.len() > MAX_STMTS_PER_BLOCK {
            return Err(parse_err("too many statements"));
        }
    }
    p.take();
    Ok(stmts)
}

fn parse_stmt(p: &mut Parser, depth: u32) -> ScriptResult<Stmt> {
    if p.at_ident("if") {
        p.take();
        let cond = parse_expr(p, 0)?;
        let then = parse_block(p, depth + 1)?;
        let mut els = Vec::new();
        if p.at_ident("else") {
            p.take();
            if p.at_ident("if") {
                return Err(parse_err(
                    "else if is not in the subset; nest if inside else { }",
                ));
            }
            els = parse_block(p, depth + 1)?;
        }
        return Ok(Stmt::If { cond, then, els });
    }
    if p.at_ident("for") || p.at_ident("while") {
        let kw = if p.at_ident("for") { "for" } else { "while" };
        return Err(parse_err(format!(
            "unsupported statement: {kw} is not in the HyperTok S1 subset{}",
            if kw == "for" {
                " (for is S2-reserved)"
            } else {
                ""
            }
        )));
    }
    let name = match p.peek().clone() {
        Tok::Ident(name) => name,
        other => {
            return Err(parse_err(format!(
                "unsupported statement starting with '{}'",
                other.describe()
            )))
        }
    };
    p.take();
    check_name(&name, "statement target")?;
    if p.eat_sym(".") {
        let method = p.expect_ident("method name")?;
        if method != "append" {
            return Err(parse_err(format!(
                "method {method}() is not in the subset (only append)"
            )));
        }
        p.expect_sym("(")?;
        let arg = parse_expr(p, 0)?;
        p.expect_sym(")")?;
        p.expect_sym(";")?;
        return Ok(Stmt::Append { name, arg });
    }
    let op = match p.take() {
        Tok::Sym("=") => None,
        Tok::Sym("+=") => Some(BinOp::Add),
        Tok::Sym("-=") => Some(BinOp::Sub),
        Tok::Sym("*=") => Some(BinOp::Mul),
        Tok::Sym("/=") => Some(BinOp::Div),
        Tok::Sym("%=") => Some(BinOp::Mod),
        Tok::Sym("(") => {
            return Err(parse_err(format!("call to {name}() is not in the subset")));
        }
        other => {
            return Err(parse_err(format!(
                "unsupported statement: {name} '{}' …",
                other.describe()
            )))
        }
    };
    let expr = parse_expr(p, 0)?;
    p.expect_sym(";")?;
    Ok(Stmt::Assign { name, op, expr })
}

fn stmt_names(
    stmts: &[Stmt],
    targets: &mut BTreeSet<String>,
    names: &mut BTreeSet<String>,
    inputs: &mut BTreeSet<String>,
) {
    // Block nesting is capped at parse time, so recursion is bounded.
    for s in stmts {
        match s {
            Stmt::Assign { name, expr, .. } => {
                targets.insert(name.clone());
                expr_names(expr, names, inputs);
            }
            Stmt::Append { name, arg } => {
                targets.insert(name.clone());
                expr_names(arg, names, inputs);
            }
            Stmt::If { cond, then, els } => {
                expr_names(cond, names, inputs);
                stmt_names(then, targets, names, inputs);
                stmt_names(els, targets, names, inputs);
            }
        }
    }
}

// ------------------------------------------------------- types and values

fn infer_type(v: &Value) -> ScriptResult<Type> {
    match v {
        Value::Bool(_) => Ok(Type::Bool),
        Value::Int(_) => Ok(Type::I64),
        Value::Float(_) => Ok(Type::F64),
        Value::Str(_) => Ok(Type::Str),
        Value::List(items) => {
            let mut elem: Option<Type> = match items.first() {
                Some(first) => Some(infer_type(first)?),
                None => None,
            };
            for x in &items[items.len().min(1)..] {
                let xt = infer_type(x)?;
                if Some(&xt) != elem.as_ref() && !(elem == Some(Type::F64) && xt == Type::I64) {
                    return Err(type_err("list literal is not homogeneous"));
                }
                if elem == Some(Type::I64) && xt == Type::F64 {
                    elem = Some(Type::F64);
                }
            }
            Ok(Type::List(elem.map(Box::new)))
        }
        Value::Null => Err(type_err("bad state value type NoneType")),
    }
}

fn checked_float(v: f64) -> ScriptResult<f64> {
    if !v.is_finite() {
        return Err(ScriptError::new("E_OVERFLOW", "float result is NaN/Inf"));
    }
    Ok(if v == 0.0 { 0.0 } else { v })
}

/// Python `_validate_state_value`: shape/size check for values stored
/// in an unknown-typed slot (inferred empty list). Null is rejected.
fn validate_state_value(v: &Value, depth: usize) -> ScriptResult<()> {
    match v {
        Value::Bool(_) => Ok(()),
        Value::Str(s) => {
            if s.len() > MAX_STATE_STRING {
                Err(ScriptError::new("E_MEMORY", "string over 256 KiB"))
            } else {
                Ok(())
            }
        }
        Value::Int(_) => Ok(()),
        Value::Float(f) => checked_float(*f).map(|_| ()),
        Value::List(items) => {
            if depth > MAX_VALUE_DEPTH {
                return Err(ScriptError::new("E_MEMORY", "list nested too deep"));
            }
            if items.len() > MAX_STATE_LIST {
                return Err(ScriptError::new("E_MEMORY", "list too long"));
            }
            for x in items {
                validate_state_value(x, depth + 1)?;
            }
            Ok(())
        }
        Value::Null => Err(type_err("bad state value type NoneType")),
    }
}

/// Python `_coerce_to_type`, consuming the value (already uniquely
/// owned, so no aliasing of inputs/state is possible). Widens i64 to
/// f64; `typ: None` is the unknown element type of an inferred empty
/// list, which accepts any valid state value.
fn coerce_to_type(v: Value, typ: Option<&Type>, what: &str) -> ScriptResult<Value> {
    let typ = match typ {
        None => {
            validate_state_value(&v, 0)?;
            return Ok(v);
        }
        Some(t) => t,
    };
    match (typ, v) {
        (Type::I64, Value::Int(n)) => Ok(Value::Int(n)),
        (Type::I64, _) => Err(type_err(format!("{what} must be i64"))),
        (Type::F64, Value::Int(n)) => Ok(Value::Float(checked_float(n as f64)?)),
        (Type::F64, Value::Float(f)) => Ok(Value::Float(checked_float(f)?)),
        (Type::F64, _) => Err(type_err(format!("{what} must be f64"))),
        (Type::Str, Value::Str(s)) => {
            if s.len() > MAX_STATE_STRING {
                Err(ScriptError::new("E_MEMORY", "string over 256 KiB"))
            } else {
                Ok(Value::Str(s))
            }
        }
        (Type::Str, _) => Err(type_err(format!("{what} must be str"))),
        (Type::Bool, Value::Bool(b)) => Ok(Value::Bool(b)),
        (Type::Bool, _) => Err(type_err(format!("{what} must be bool"))),
        (Type::List(elem), Value::List(items)) => {
            if items.len() > MAX_STATE_LIST {
                return Err(ScriptError::new("E_MEMORY", "list over 100000 elements"));
            }
            let elem = elem.as_deref();
            let mut out = Vec::with_capacity(items.len());
            for x in items {
                out.push(coerce_to_type(x, elem, &format!("{what} element"))?);
            }
            Ok(Value::List(out))
        }
        (Type::List(_), _) => Err(type_err(format!("{what} must be a list"))),
    }
}

/// Python `_validate_value` for EVENT inputs (wire-value validity):
/// finite floats, string cap, list count/depth caps. Null is valid.
fn validate_input_value(v: &Value, depth: usize) -> ScriptResult<()> {
    match v {
        Value::Null | Value::Bool(_) | Value::Int(_) => Ok(()),
        Value::Float(f) => {
            if f.is_finite() {
                Ok(())
            } else {
                Err(ScriptError::new("E_INPUT_TYPE", "malformed: NaN/Inf value"))
            }
        }
        Value::Str(s) => {
            if s.len() > MAX_STATE_STRING {
                Err(ScriptError::new(
                    "E_INPUT_TYPE",
                    "too_large: string value over cap",
                ))
            } else {
                Ok(())
            }
        }
        Value::List(items) => {
            if depth >= MAX_VALUE_DEPTH {
                return Err(ScriptError::new(
                    "E_INPUT_TYPE",
                    "too_large: value nesting over 64",
                ));
            }
            if items.len() > MAX_LIST {
                return Err(ScriptError::new("E_INPUT_TYPE", "too_large: list over cap"));
            }
            for x in items {
                validate_input_value(x, depth + 1)?;
            }
            Ok(())
        }
    }
}

fn check_inputs(inputs: &BTreeMap<String, Value>) -> ScriptResult<()> {
    if inputs.len() > MAX_EVENT_INPUTS {
        return Err(ScriptError::new("E_INPUT_TYPE", "too many inputs"));
    }
    for (k, v) in inputs {
        // Python _check_ident: byte cap + no NUL/C0 controls (the key
        // need not be a valid identifier; unreachable keys are kept).
        if k.len() > MAX_PROP_KEY {
            return Err(ScriptError::new(
                "E_INPUT_TYPE",
                format!("too_large: input key over {MAX_PROP_KEY} bytes"),
            ));
        }
        if k.chars().any(|c| (c as u32) < 0x20) {
            return Err(ScriptError::new(
                "E_INPUT_TYPE",
                "malformed: input key contains NUL/C0 control",
            ));
        }
        validate_input_value(v, 0)?;
    }
    Ok(())
}

/// Encoded size of a value under Python `enc_value`, including its
/// caps (string 256 KiB, list 10,000 elements, nesting 64) — used for
/// the post-handler 1 MiB serialised-state check in `Script.run`.
fn encoded_len(v: &Value, depth: usize) -> ScriptResult<usize> {
    fn varint_len(mut n: u64) -> usize {
        let mut len = 1;
        while n >= 0x80 {
            n >>= 7;
            len += 1;
        }
        len
    }
    match v {
        Value::Null => Ok(1),
        Value::Bool(_) => Ok(2),
        Value::Int(n) => Ok(1 + varint_len(((*n as u64) << 1) ^ ((*n >> 63) as u64))),
        Value::Float(f) => {
            if f.is_finite() {
                Ok(9)
            } else {
                Err(ScriptError::new(
                    "E_MEMORY",
                    "malformed: NaN/Inf are not encodable in v1",
                ))
            }
        }
        Value::Str(s) => {
            if s.len() > MAX_STATE_STRING {
                Err(ScriptError::new(
                    "E_MEMORY",
                    format!("too_large: string over {MAX_STATE_STRING} bytes"),
                ))
            } else {
                Ok(1 + varint_len(s.len() as u64) + s.len())
            }
        }
        Value::List(items) => {
            if depth >= MAX_VALUE_DEPTH {
                return Err(ScriptError::new(
                    "E_MEMORY",
                    "too_large: value nesting over 64",
                ));
            }
            if items.len() > MAX_LIST {
                return Err(ScriptError::new(
                    "E_MEMORY",
                    format!("too_large: list over {MAX_LIST} elements"),
                ));
            }
            let mut total = 1 + varint_len(items.len() as u64);
            for x in items {
                total += encoded_len(x, depth + 1)?;
            }
            Ok(total)
        }
    }
}

// ------------------------------------------------------------------- fuel

struct Fuel {
    left: i64,
}

impl Fuel {
    fn new(limit: u64) -> Fuel {
        Fuel {
            left: limit.min(i64::MAX as u64) as i64,
        }
    }
    fn burn(&mut self, n: i64) -> ScriptResult<()> {
        self.left -= n;
        if self.left < 0 {
            Err(ScriptError::new("E_FUEL", "fuel exhausted"))
        } else {
            Ok(())
        }
    }
}

// -------------------------------------------------------------- evaluation

fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Int(n) => Some(*n as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    }
}

fn arith(op: BinOp, l: &Value, r: &Value, fuel: &mut Fuel) -> ScriptResult<Value> {
    if op == BinOp::Add {
        if let (Value::Str(a), Value::Str(b)) = (l, r) {
            if a.len() + b.len() > MAX_STATE_STRING {
                return Err(ScriptError::new("E_MEMORY", "string over 256 KiB"));
            }
            let mut out = String::with_capacity(a.len() + b.len());
            out.push_str(a);
            out.push_str(b);
            // Python burns 1 + len(out)//16, len in code points.
            fuel.burn(1 + (out.chars().count() / 16) as i64)?;
            return Ok(Value::Str(out));
        }
    }
    let (ln, rn) = match (l, r) {
        (Value::Int(a), Value::Int(b)) => {
            let overflow = || ScriptError::new("E_OVERFLOW", "i64 overflow");
            let v = match op {
                BinOp::Add => a.checked_add(*b).ok_or_else(overflow)?,
                BinOp::Sub => a.checked_sub(*b).ok_or_else(overflow)?,
                BinOp::Mul => a.checked_mul(*b).ok_or_else(overflow)?,
                BinOp::Div => {
                    if *b == 0 {
                        return Err(ScriptError::new("E_DIV_ZERO", "division by zero"));
                    }
                    // Truncates toward zero; MIN / -1 overflows.
                    a.checked_div(*b).ok_or_else(overflow)?
                }
                BinOp::Mod => {
                    if *b == 0 {
                        return Err(ScriptError::new("E_DIV_ZERO", "division by zero"));
                    }
                    // Dividend's sign; MIN % -1 == 0 in Python (the
                    // remainder is computed without checking the
                    // quotient), so match that rather than trapping.
                    if *a == i64::MIN && *b == -1 {
                        0
                    } else {
                        a % b
                    }
                }
                _ => return Err(type_err(format!("bad operator {}", op.as_str()))),
            };
            return Ok(Value::Int(v));
        }
        _ => match (as_f64(l), as_f64(r)) {
            (Some(a), Some(b)) => (a, b),
            _ => {
                return Err(type_err(format!(
                    "operator {} needs numbers{}, got {} and {}",
                    op.as_str(),
                    if op == BinOp::Add { " or strings" } else { "" },
                    type_name(l),
                    type_name(r)
                )))
            }
        },
    };
    let v = match op {
        BinOp::Add => ln + rn,
        BinOp::Sub => ln - rn,
        BinOp::Mul => ln * rn,
        BinOp::Div => {
            if rn == 0.0 {
                return Err(ScriptError::new("E_DIV_ZERO", "division by zero"));
            }
            ln / rn
        }
        BinOp::Mod => {
            if rn == 0.0 {
                return Err(ScriptError::new("E_DIV_ZERO", "remainder by zero"));
            }
            ln % rn // fmod-style, dividend's sign, as math.fmod
        }
        _ => return Err(type_err(format!("bad operator {}", op.as_str()))),
    };
    Ok(Value::Float(checked_float(v)?))
}

/// Exact i64 vs f64 comparison (Python compares int/float exactly;
/// `9223372036854775807 == 9223372036854775808.0` is False there, but
/// a naive `as f64` cast would round and say True). `None` for NaN.
fn cmp_int_float(i: i64, f: f64) -> Option<Ordering> {
    if f.is_nan() {
        return None;
    }
    if f >= 9223372036854775808.0 {
        return Some(Ordering::Less); // f >= 2^63 > any i64
    }
    if f < -9223372036854775808.0 {
        return Some(Ordering::Greater);
    }
    let fi = f as i64; // truncates toward zero, |f| < 2^63 here
    match i.cmp(&fi) {
        Ordering::Equal => {
            // Fractional remainder; exact as argued: for |f| >= 2^52
            // f is integral, below that fi is exact in f64.
            let rem = f - fi as f64;
            if rem > 0.0 {
                Some(Ordering::Less)
            } else if rem < 0.0 {
                Some(Ordering::Greater)
            } else {
                Some(Ordering::Equal)
            }
        }
        ord => Some(ord),
    }
}

/// Numeric comparison across Int/Float; `None` if either is not a
/// number or a NaN is involved (all comparisons then false, as Python).
fn cmp_numbers(l: &Value, r: &Value) -> Option<Ordering> {
    match (l, r) {
        (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
        (Value::Int(a), Value::Float(b)) => cmp_int_float(*a, *b),
        (Value::Float(a), Value::Int(b)) => cmp_int_float(*b, *a).map(Ordering::reverse),
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
        _ => None,
    }
}

fn is_number(v: &Value) -> bool {
    matches!(v, Value::Int(_) | Value::Float(_))
}

/// Python `_values_equal`: same-kind equality, int/float by exact
/// numeric value, lists element-wise; mismatched kinds are a type
/// error, not False. Depth-capped so a caller-built deeply nested
/// scope value cannot overflow the stack.
fn values_equal(l: &Value, r: &Value, depth: usize) -> ScriptResult<bool> {
    if depth > 512 {
        return Err(type_err("value nested too deep to compare"));
    }
    match (l, r) {
        (Value::Bool(a), Value::Bool(b)) => Ok(a == b),
        _ if is_number(l) && is_number(r) => Ok(cmp_numbers(l, r) == Some(Ordering::Equal)),
        (Value::Str(a), Value::Str(b)) => Ok(a == b),
        (Value::List(a), Value::List(b)) => {
            if a.len() != b.len() {
                return Ok(false);
            }
            for (x, y) in a.iter().zip(b.iter()) {
                if !values_equal(x, y, depth + 1)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        (Value::Null, Value::Null) => Ok(true),
        _ => Err(type_err(format!(
            "cannot compare {} with {}",
            type_name(l),
            type_name(r)
        ))),
    }
}

fn compare(op: BinOp, l: &Value, r: &Value) -> ScriptResult<Value> {
    let result = match op {
        BinOp::Eq => values_equal(l, r, 0)?,
        BinOp::Ne => !values_equal(l, r, 0)?,
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            let ord = if is_number(l) && is_number(r) {
                cmp_numbers(l, r)
            } else if let (Value::Str(a), Value::Str(b)) = (l, r) {
                // UTF-8 byte order is Unicode scalar order.
                Some(a.cmp(b))
            } else {
                return Err(type_err(format!(
                    "operator {} needs two numbers or two strings",
                    op.as_str()
                )));
            };
            match (op, ord) {
                (_, None) => false, // NaN involved
                (BinOp::Lt, Some(Ordering::Less)) => true,
                (BinOp::Le, Some(Ordering::Less | Ordering::Equal)) => true,
                (BinOp::Gt, Some(Ordering::Greater)) => true,
                (BinOp::Ge, Some(Ordering::Greater | Ordering::Equal)) => true,
                _ => false,
            }
        }
        _ => return Err(type_err(format!("bad operator {}", op.as_str()))),
    };
    Ok(Value::Bool(result))
}

enum Task<'a> {
    Eval(&'a Expr),
    Unary(UnOp),
    /// Left of &&/|| evaluated: short-circuit or evaluate the right.
    LogicCheck {
        op: BinOp,
        right: &'a Expr,
    },
    LogicFinish(BinOp),
    Binary(BinOp),
    Len,
    Index,
    List(usize),
}

/// Evaluate an expression. Iterative (explicit task stack) so deep
/// binary/index chains cannot overflow the call stack; fuel is burned
/// per node in the same order as Python's recursive `_eval`, and
/// errors surface in the same left-to-right order. Name/input lookups
/// borrow rather than clone, so referencing a large state list is O(1).
fn eval<'a>(
    expr: &'a Expr,
    state: &'a BTreeMap<String, Value>,
    scope: Option<&'a BTreeMap<String, Value>>,
    inputs: Option<&'a BTreeMap<String, Value>>,
    fuel: &mut Fuel,
) -> ScriptResult<Cow<'a, Value>> {
    let mut tasks: Vec<Task<'a>> = vec![Task::Eval(expr)];
    let mut values: Vec<Cow<'a, Value>> = Vec::new();
    while let Some(task) = tasks.pop() {
        match task {
            Task::Eval(e) => {
                fuel.burn(1)?;
                match &e.kind {
                    ExprKind::Lit(v) => values.push(Cow::Owned(v.clone())),
                    ExprKind::List(items) => {
                        if items.len() > MAX_STATE_LIST {
                            return Err(ScriptError::new("E_MEMORY", "list too long"));
                        }
                        tasks.push(Task::List(items.len()));
                        for item in items.iter().rev() {
                            tasks.push(Task::Eval(item));
                        }
                    }
                    ExprKind::Name(name) => {
                        if let Some(v) = scope.and_then(|s| s.get(name)) {
                            values.push(Cow::Borrowed(v));
                        } else if let Some(v) = state.get(name) {
                            values.push(Cow::Borrowed(v));
                        } else {
                            return Err(type_err(format!("undeclared name '{name}'")));
                        }
                    }
                    ExprKind::Input(field) => match inputs.and_then(|m| m.get(field)) {
                        Some(v) => values.push(Cow::Borrowed(v)),
                        None => {
                            return Err(ScriptError::new(
                                "E_INPUT_TYPE",
                                format!("missing input.{field}"),
                            ))
                        }
                    },
                    ExprKind::Len(arg) => {
                        tasks.push(Task::Len);
                        tasks.push(Task::Eval(arg));
                    }
                    ExprKind::Index(base, idx) => {
                        tasks.push(Task::Index);
                        tasks.push(Task::Eval(idx));
                        tasks.push(Task::Eval(base));
                    }
                    ExprKind::Unary(op, inner) => {
                        tasks.push(Task::Unary(*op));
                        tasks.push(Task::Eval(inner));
                    }
                    ExprKind::Binary(op @ (BinOp::And | BinOp::Or), left, right) => {
                        tasks.push(Task::LogicCheck { op: *op, right });
                        tasks.push(Task::Eval(left));
                    }
                    ExprKind::Binary(op, left, right) => {
                        tasks.push(Task::Binary(*op));
                        tasks.push(Task::Eval(right));
                        tasks.push(Task::Eval(left));
                    }
                }
            }
            Task::LogicCheck { op, right } => {
                let left = values.pop().unwrap_or(Cow::Owned(Value::Null));
                let b = match &*left {
                    Value::Bool(b) => *b,
                    _ => return Err(type_err(format!("{} needs bool operands", op.as_str()))),
                };
                if (op == BinOp::And && !b) || (op == BinOp::Or && b) {
                    values.push(Cow::Owned(Value::Bool(b)));
                } else {
                    tasks.push(Task::LogicFinish(op));
                    tasks.push(Task::Eval(right));
                }
            }
            Task::LogicFinish(op) => {
                let right = values.pop().unwrap_or(Cow::Owned(Value::Null));
                match &*right {
                    Value::Bool(_) => values.push(right),
                    _ => return Err(type_err(format!("{} needs bool operands", op.as_str()))),
                }
            }
            Task::Unary(op) => {
                let v = values.pop().unwrap_or(Cow::Owned(Value::Null));
                let out = match op {
                    UnOp::Not => match &*v {
                        Value::Bool(b) => Value::Bool(!b),
                        _ => return Err(type_err("! needs bool")),
                    },
                    UnOp::Neg => match &*v {
                        Value::Int(n) => Value::Int(
                            n.checked_neg()
                                .ok_or_else(|| ScriptError::new("E_OVERFLOW", "i64 overflow"))?,
                        ),
                        Value::Float(f) => Value::Float(checked_float(-f)?),
                        _ => return Err(type_err("unary - needs a number")),
                    },
                };
                values.push(Cow::Owned(out));
            }
            Task::Binary(op) => {
                let r = values.pop().unwrap_or(Cow::Owned(Value::Null));
                let l = values.pop().unwrap_or(Cow::Owned(Value::Null));
                let out = match op {
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                        arith(op, &l, &r, fuel)?
                    }
                    _ => compare(op, &l, &r)?,
                };
                values.push(Cow::Owned(out));
            }
            Task::Len => {
                let v = values.pop().unwrap_or(Cow::Owned(Value::Null));
                let n = match &*v {
                    Value::Str(s) => {
                        // Python len(str) is O(1); counting code points
                        // here is O(bytes), so charge for the scan
                        // (F4 §7 size-proportional accounting) instead
                        // of letting it be a fuel-free CPU bomb.
                        fuel.burn(1 + (s.len() / 16) as i64)?;
                        s.chars().count()
                    }
                    Value::List(items) => items.len(),
                    other => {
                        return Err(type_err(format!(
                            "len() needs str or list, got {}",
                            type_name(other)
                        )))
                    }
                };
                values.push(Cow::Owned(Value::Int(n as i64)));
            }
            Task::Index => {
                let idx = values.pop().unwrap_or(Cow::Owned(Value::Null));
                let base = values.pop().unwrap_or(Cow::Owned(Value::Null));
                let i = match &*idx {
                    Value::Int(n) => *n,
                    _ => return Err(type_err("index must be i64")),
                };
                let out: Cow<'a, Value> = match base {
                    Cow::Borrowed(Value::List(items)) => {
                        if i < 0 || i as usize >= items.len() {
                            return Err(ScriptError::new(
                                "E_BOUNDS",
                                format!("index {i} out of range"),
                            ));
                        }
                        Cow::Borrowed(&items[i as usize])
                    }
                    Cow::Owned(Value::List(mut items)) => {
                        if i < 0 || i as usize >= items.len() {
                            return Err(ScriptError::new(
                                "E_BOUNDS",
                                format!("index {i} out of range"),
                            ));
                        }
                        // Base is a discarded temporary; order of the
                        // remainder does not matter.
                        Cow::Owned(items.swap_remove(i as usize))
                    }
                    Cow::Borrowed(Value::Str(s)) => Cow::Owned(Value::Str(index_str(s, i, fuel)?)),
                    Cow::Owned(Value::Str(s)) => Cow::Owned(Value::Str(index_str(&s, i, fuel)?)),
                    other => return Err(type_err(format!("cannot index {}", type_name(&other)))),
                };
                values.push(out);
            }
            Task::List(n) => {
                let mut items = Vec::with_capacity(n);
                let start = values.len().saturating_sub(n);
                for v in values.drain(start..) {
                    items.push(v.into_owned());
                }
                values.push(Cow::Owned(Value::List(items)));
            }
        }
    }
    match values.pop() {
        Some(v) if values.is_empty() => Ok(v),
        _ => Err(type_err("bad expression")),
    }
}

/// One-code-point string index, bounds-checked (negative traps).
fn index_str(s: &str, i: i64, fuel: &mut Fuel) -> ScriptResult<String> {
    // Charge for the scan, as with len(str) above.
    fuel.burn(1 + (s.len() / 16) as i64)?;
    if i < 0 {
        return Err(ScriptError::new(
            "E_BOUNDS",
            format!("index {i} out of range"),
        ));
    }
    match s.chars().nth(i as usize) {
        Some(c) => Ok(c.to_string()),
        None => Err(ScriptError::new(
            "E_BOUNDS",
            format!("index {i} out of range"),
        )),
    }
}

fn exec_stmts(
    stmts: &[Stmt],
    state: &mut BTreeMap<String, Value>,
    types: &BTreeMap<String, Type>,
    inputs: &BTreeMap<String, Value>,
    fuel: &mut Fuel,
) -> ScriptResult<()> {
    for stmt in stmts {
        fuel.burn(1)?;
        match stmt {
            Stmt::If { cond, then, els } => {
                let c = eval(cond, state, None, Some(inputs), fuel)?;
                match &*c {
                    Value::Bool(true) => exec_stmts(then, state, types, inputs, fuel)?,
                    Value::Bool(false) => exec_stmts(els, state, types, inputs, fuel)?,
                    _ => return Err(type_err("if condition must be bool")),
                }
            }
            Stmt::Append { name, arg } => {
                match state.get(name) {
                    None => return Err(type_err(format!("append to undeclared '{name}'"))),
                    Some(Value::List(items)) => {
                        if items.len() >= MAX_STATE_LIST {
                            return Err(ScriptError::new("E_MEMORY", "list over 100000 elements"));
                        }
                    }
                    Some(_) => return Err(type_err(format!("{name} is not a list"))),
                }
                let val = eval(arg, state, None, Some(inputs), fuel)?.into_owned();
                let elem_type = match types.get(name) {
                    Some(Type::List(elem)) => elem.as_deref(),
                    _ => None,
                };
                let val = coerce_to_type(val, elem_type, &format!("{name} element"))?;
                let size = match &val {
                    Value::Str(s) => s.chars().count(),
                    Value::List(items) => items.len(),
                    _ => 0,
                };
                fuel.burn(1 + (size / 16) as i64)?;
                if let Some(Value::List(items)) = state.get_mut(name) {
                    items.push(val);
                }
            }
            Stmt::Assign { name, op, expr } => {
                if !state.contains_key(name) {
                    return Err(type_err(format!("assignment to undeclared '{name}'")));
                }
                let val = eval(expr, state, None, Some(inputs), fuel)?;
                let val = match op {
                    Some(op) => {
                        let cur = state.get(name).cloned().unwrap_or(Value::Null);
                        arith(*op, &cur, &val, fuel)?
                    }
                    None => val.into_owned(),
                };
                let val = coerce_to_type(val, types.get(name), &format!("state {name}"))?;
                state.insert(name.clone(), val);
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ Script

/// Parsed script: typed state + handlers. State is per-session; parse
/// once per session or clone.
#[derive(Debug, Clone)]
pub struct Script {
    state: BTreeMap<String, Value>,
    state_types: BTreeMap<String, Type>,
    /// Declaration order preserved, as Python's handler dict.
    handlers: Vec<(String, Vec<Stmt>)>,
    input_refs: BTreeSet<String>,
    fuel_limit: u64,
}

impl Script {
    pub fn parse(src: &str) -> ScriptResult<Script> {
        if src.len() > MAX_SCRIPT_SOURCE {
            return Err(parse_err("script missing or over 1 MiB"));
        }
        if src.starts_with('\u{FEFF}') {
            return Err(parse_err("BOM is not allowed in script source"));
        }
        let mut p = Parser {
            toks: lex(src)?,
            pos: 0,
        };
        let mut script = Script {
            state: BTreeMap::new(),
            state_types: BTreeMap::new(),
            handlers: Vec::new(),
            input_refs: BTreeSet::new(),
            fuel_limit: DEFAULT_FUEL,
        };
        while !matches!(p.peek(), Tok::Eof) {
            if p.at_ident("state") {
                p.take();
                if p.at_ident("persist") || p.at_ident("shared") {
                    let scope = p.peek().describe();
                    return Err(parse_err(format!(
                        "state {scope} is reserved (S3/S4), not S1"
                    )));
                }
                let name = p.expect_ident("state name")?;
                check_name(&name, "state name")?;
                if script.state.contains_key(&name)
                    || script.handlers.iter().any(|(h, _)| h == &name)
                {
                    return Err(parse_err(format!("duplicate declaration '{name}'")));
                }
                let declared = if p.eat_sym(":") {
                    Some(parse_type(&mut p, 0)?)
                } else {
                    None
                };
                p.expect_sym("=")?;
                let value = parse_literal(&mut p, 0)?;
                p.expect_sym(";")?;
                let typ = match declared {
                    Some(t) => t,
                    None => infer_type(&value)?,
                };
                let value = coerce_to_type(value, Some(&typ), &format!("state {name}"))?;
                script.state.insert(name.clone(), value);
                script.state_types.insert(name, typ);
            } else if p.at_ident("fn") {
                p.take();
                let name = p.expect_ident("handler name")?;
                check_name(&name, "handler name")?;
                if script.handlers.iter().any(|(h, _)| h == &name)
                    || script.state.contains_key(&name)
                {
                    return Err(parse_err(format!("duplicate declaration '{name}'")));
                }
                p.expect_sym("(")?;
                if !p.eat_sym(")") {
                    return Err(parse_err("handlers take no parameters in the subset"));
                }
                let body = parse_block(&mut p, 0)?;
                script.handlers.push((name, body));
            } else {
                return Err(parse_err(format!(
                    "unsupported top-level construct '{}' (only state and fn; no imports)",
                    p.peek().describe()
                )));
            }
        }
        // Static name checks (F4 §3.5/§4): every target/read declared.
        // Runs after the whole file is parsed, so a handler may use
        // state declared below it, as in Python.
        for (name, stmts) in &script.handlers {
            let (mut targets, mut names, mut inputs) =
                (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
            stmt_names(stmts, &mut targets, &mut names, &mut inputs);
            script.input_refs.extend(inputs);
            for t in &targets {
                if !script.state.contains_key(t) {
                    return Err(type_err(format!(
                        "handler {name}: assignment to undeclared '{t}'"
                    )));
                }
            }
            for n in &names {
                if !script.state.contains_key(n) {
                    return Err(type_err(format!("handler {name}: undeclared name '{n}'")));
                }
            }
        }
        Ok(script)
    }

    pub fn state(&self) -> &BTreeMap<String, Value> {
        &self.state
    }

    /// Handler names in declaration order.
    pub fn handler_names(&self) -> Vec<String> {
        self.handlers.iter().map(|(name, _)| name.clone()).collect()
    }

    /// Every `input.<field>` referenced by any handler (Python
    /// `Script.input_refs`), for the site load cross-check that each
    /// names a real field node.
    pub fn input_refs(&self) -> Vec<String> {
        self.input_refs.iter().cloned().collect()
    }

    /// Current per-handler fuel budget (Python `Script.fuel_limit`).
    pub fn fuel_limit(&self) -> u64 {
        self.fuel_limit
    }

    /// Lower (or raise) the per-handler fuel budget; the host/operator
    /// clamp of F4 §7 is the caller's policy.
    pub fn set_fuel_limit(&mut self, limit: u64) {
        self.fuel_limit = limit;
    }

    /// Run one handler atomically: on any trap, state is unchanged.
    pub fn run(&mut self, handler: &str, inputs: &BTreeMap<String, Value>) -> ScriptResult<()> {
        let idx = match self.handlers.iter().position(|(name, _)| name == handler) {
            Some(idx) => idx,
            None => {
                return Err(ScriptError::new(
                    "handler_unknown",
                    format!("no handler {handler}"),
                ))
            }
        };
        check_inputs(inputs)?;
        let mut work = self.state.clone();
        let mut fuel = Fuel::new(self.fuel_limit);
        // Borrow the body/types while `work` (a local copy) mutates;
        // the commit below happens after these borrows end.
        exec_stmts(
            &self.handlers[idx].1,
            &mut work,
            &self.state_types,
            inputs,
            &mut fuel,
        )?;
        for (k, v) in work.iter_mut() {
            let typ = self.state_types.get(k);
            let taken = std::mem::replace(v, Value::Null);
            *v = coerce_to_type(taken, typ, &format!("state {k}"))?;
        }
        // Serialised-size check over the sorted state values, as
        // Python enc_value([work[k] for k in sorted(work)]).
        let sorted: Vec<Value> = work.values().cloned().collect();
        let size = encoded_len(&Value::List(sorted), 0)?;
        if size > MAX_STATE_SERIALISED {
            return Err(ScriptError::new(
                "E_MEMORY",
                "session state over 1 MiB serialised",
            ));
        }
        self.state = work;
        Ok(())
    }
}

/// Evaluate one interpolation expression against state + loop scope.
/// Scope shadows state. As in Python `eval_expr`, the scope map also
/// serves as the `input.<field>` map (the reference passes one dict
/// for both), so `input.x` reads `scope["x"]` and is a missing-input
/// error when the scope has no such key.
pub fn eval_expr(
    expr: &str,
    state: &BTreeMap<String, Value>,
    scope: &BTreeMap<String, Value>,
) -> ScriptResult<Value> {
    if expr.chars().count() > MAX_EXPR_SOURCE_CHARS {
        return Err(parse_err("expression missing or too long"));
    }
    let toks = lex(expr)?;
    if toks.len() > MAX_EXPR_TOKENS {
        return Err(parse_err("expression too long"));
    }
    let mut p = Parser { toks, pos: 0 };
    let node = parse_expr(&mut p, 0)?;
    if !matches!(p.peek(), Tok::Eof) {
        return Err(parse_err(format!("trailing tokens in expression {expr:?}")));
    }
    let mut fuel = Fuel::new(DEFAULT_FUEL);
    Ok(eval(&node, state, Some(scope), Some(scope), &mut fuel)?.into_owned())
}

/// Text form of a value for interpolation, matching the Python oracle
/// (`_interp_text`): bools as `true`/`false`, strings as themselves,
/// ints decimal, floats as Python `repr` of the checked float (so
/// -0.0 renders `0.0`, 1.0 renders `1.0`, 1e16 renders `1e+16`).
/// Python raises for null/list/non-finite floats; this infallible API
/// renders null and lists as empty text and non-finite floats in
/// Python repr form (`inf`, `-inf`, `nan`) — callers that must reject
/// those kinds check the value before interpolating, as render does.
pub fn value_to_text(v: &Value) -> String {
    match v {
        Value::Bool(true) => "true".to_string(),
        Value::Bool(false) => "false".to_string(),
        Value::Str(s) => s.clone(),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => float_repr(if *f == 0.0 { 0.0 } else { *f }),
        Value::Null | Value::List(_) => String::new(),
    }
}

/// Python `repr(float)`: shortest round-trip decimal; fixed notation
/// for decimal exponents in [-4, 16), scientific `d[.ddd]e±XX`
/// (sign always, at least two exponent digits) outside that range.
fn float_repr(f: f64) -> String {
    if f.is_nan() {
        return "nan".to_string();
    }
    if f.is_infinite() {
        return if f > 0.0 {
            "inf".to_string()
        } else {
            "-inf".to_string()
        };
    }
    if f == 0.0 {
        return "0.0".to_string(); // -0.0 normalised by caller
    }
    // Rust {:e} gives the shortest mantissa: [-]d[.ddd]e<exp>.
    let sci = format!("{f:e}");
    let (mantissa, exp_str) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let exp: i32 = exp_str.parse().unwrap_or(0);
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(m) => ("-", m),
        None => ("", mantissa),
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    if (-4..16).contains(&exp) {
        // Fixed notation: decimal point sits after exp+1 digits.
        let point = exp + 1;
        let mut out = String::from(sign);
        if point <= 0 {
            out.push_str("0.");
            for _ in 0..-point {
                out.push('0');
            }
            out.push_str(&digits);
        } else if (point as usize) >= digits.len() {
            out.push_str(&digits);
            for _ in 0..(point as usize - digits.len()) {
                out.push('0');
            }
            out.push_str(".0");
        } else {
            out.push_str(&digits[..point as usize]);
            out.push('.');
            out.push_str(&digits[point as usize..]);
        }
        out
    } else {
        let mut out = String::from(sign);
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        out.push(if exp < 0 { '-' } else { '+' });
        out.push_str(&format!("{:02}", exp.abs()));
        out
    }
}

// ------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    fn run_src(src: &str, handler: &str, ins: &BTreeMap<String, Value>) -> Script {
        let mut s = Script::parse(src).unwrap();
        s.run(handler, ins).unwrap();
        s
    }

    fn eval_ok(expr: &str) -> Value {
        eval_expr(expr, &BTreeMap::new(), &BTreeMap::new()).unwrap()
    }

    #[test]
    fn counter_example_inc_dec_reset_add() {
        let src = include_str!("../../examples/counter.tok");
        let mut s = Script::parse(src).unwrap();
        assert_eq!(s.handler_names(), vec!["inc", "dec", "reset", "add"]);
        assert_eq!(s.input_refs(), vec!["new_item"]);
        assert_eq!(s.state()["count"], Value::Int(0));
        s.run("inc", &inputs(&[])).unwrap();
        s.run("inc", &inputs(&[])).unwrap();
        s.run("dec", &inputs(&[])).unwrap();
        assert_eq!(s.state()["count"], Value::Int(1));
        s.run("reset", &inputs(&[])).unwrap();
        assert_eq!(s.state()["count"], Value::Int(0));
        // add with input appends; empty input is a no-op (if branch).
        s.run("add", &inputs(&[("new_item", Value::Str("second".into()))]))
            .unwrap();
        s.run("add", &inputs(&[("new_item", Value::Str(String::new()))]))
            .unwrap();
        assert_eq!(
            s.state()["items"],
            Value::List(vec![
                Value::Str("first item".into()),
                Value::Str("second".into())
            ])
        );
        // Missing input traps and leaves state unchanged.
        let err = s.run("add", &inputs(&[])).unwrap_err();
        assert_eq!(err.code, "E_INPUT_TYPE");
        assert_eq!(err.detail, "missing input.new_item");
    }

    #[test]
    fn else_branch_and_nested_if() {
        let s = run_src(
            "state n: i64 = 0; fn f() { if n > 0 { n = 1; } else { n = 2; } }",
            "f",
            &inputs(&[]),
        );
        assert_eq!(s.state()["n"], Value::Int(2));
        let s = run_src(
            "state n: i64 = 5; fn f() { if n > 0 { if n > 3 { n = 9; } \
             else { n = 7; } } else { n = 2; } }",
            "f",
            &inputs(&[]),
        );
        assert_eq!(s.state()["n"], Value::Int(9));
    }

    #[test]
    fn logic_operators_short_circuit() {
        assert_eq!(eval_ok("true && !false || false"), Value::Bool(true));
        assert_eq!(eval_ok("false && (1 / 0 == 0)"), Value::Bool(false));
        assert_eq!(eval_ok("true || (1 / 0 == 0)"), Value::Bool(true));
        assert_eq!(eval_ok("!(1 < 2)"), Value::Bool(false));
        assert_eq!(
            eval_expr("1 && true", &BTreeMap::new(), &BTreeMap::new())
                .unwrap_err()
                .code,
            "E_SCRIPT_TYPE"
        );
        assert_eq!(
            eval_expr("!1", &BTreeMap::new(), &BTreeMap::new())
                .unwrap_err()
                .code,
            "E_SCRIPT_TYPE"
        );
        assert!(eval_expr("1 < 2 < 3", &BTreeMap::new(), &BTreeMap::new()).is_err());
    }

    #[test]
    fn fuel_exhaustion_rolls_back() {
        let body = "n += 1; ".repeat(200);
        let mut s = Script::parse(&format!("state n: i64 = 0; fn f() {{ {body} }}")).unwrap();
        assert_eq!(s.fuel_limit(), DEFAULT_FUEL);
        assert_eq!(DEFAULT_FUEL, 100_000);
        s.set_fuel_limit(50);
        let err = s.run("f", &inputs(&[])).unwrap_err();
        assert_eq!(err.code, "E_FUEL");
        assert_eq!(s.state()["n"], Value::Int(0)); // rolled back
                                                   // String-growth bomb is fuel/memory bounded, not unbounded.
        let mut s = Script::parse("state s: str = \"x\"; fn f() { s = s + s; }").unwrap();
        for _ in 0..30 {
            if s.run("f", &inputs(&[])).is_err() {
                break;
            }
        }
        match &s.state()["s"] {
            Value::Str(v) => assert!(v.len() <= MAX_STATE_STRING),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn type_error_and_atomic_rollback() {
        let mut s = Script::parse(
            "state n: i64 = 1; state xs: [i64] = [1]; \
             fn f() { n = 99; xs.append(2); n = n / 0; }",
        )
        .unwrap();
        let err = s.run("f", &inputs(&[])).unwrap_err();
        assert_eq!(err.code, "E_DIV_ZERO");
        assert_eq!(s.state()["n"], Value::Int(1));
        assert_eq!(s.state()["xs"], Value::List(vec![Value::Int(1)]));

        let mut s = Script::parse("state n: i64 = 3; fn f() { n = \"x\"; }").unwrap();
        let err = s.run("f", &inputs(&[])).unwrap_err();
        assert_eq!(err.code, "E_SCRIPT_TYPE");
        assert_eq!(s.state()["n"], Value::Int(3));

        // Append of the wrong element type traps.
        let mut s = Script::parse("state xs: [str] = []; fn f() { xs.append(1); }").unwrap();
        assert_eq!(s.run("f", &inputs(&[])).unwrap_err().code, "E_SCRIPT_TYPE");
    }

    #[test]
    fn unknown_handler() {
        let mut s = Script::parse("state n: i64 = 0; fn f() { n = 1; }").unwrap();
        let err = s.run("nope", &inputs(&[])).unwrap_err();
        assert_eq!(err.code, "handler_unknown");
        assert_eq!(err.detail, "no handler nope");
        assert_eq!(s.state()["n"], Value::Int(0));
    }

    #[test]
    fn eval_expr_scope_shadows_and_interpolation() {
        let state = inputs(&[("x", Value::Int(1)), ("name", Value::Str("erin".into()))]);
        let scope = inputs(&[("x", Value::Int(2))]);
        assert_eq!(eval_expr("x", &state, &scope).unwrap(), Value::Int(2));
        assert_eq!(
            eval_expr("x + 1", &state, &BTreeMap::new()).unwrap(),
            Value::Int(2)
        );
        // input.* reads the scope map, as Python eval_expr's inputs arg.
        assert_eq!(eval_expr("input.x", &state, &scope).unwrap(), Value::Int(2));
        assert_eq!(
            eval_expr("input.y", &state, &scope).unwrap_err().code,
            "E_INPUT_TYPE"
        );
        // Interpolation: eval then value_to_text.
        let v = eval_expr("name + \"!\"", &state, &scope).unwrap();
        assert_eq!(value_to_text(&v), "erin!");
        let v = eval_expr("x > 1", &state, &scope).unwrap();
        assert_eq!(value_to_text(&v), "true");
        assert_eq!(
            eval_expr("ghost", &state, &scope).unwrap_err().code,
            "E_SCRIPT_TYPE"
        );
    }

    #[test]
    fn value_to_text_forms() {
        assert_eq!(value_to_text(&Value::Bool(true)), "true");
        assert_eq!(value_to_text(&Value::Bool(false)), "false");
        assert_eq!(value_to_text(&Value::Str("hi".into())), "hi");
        assert_eq!(value_to_text(&Value::Int(-42)), "-42");
        assert_eq!(value_to_text(&Value::Float(3.0)), "3.0");
        assert_eq!(value_to_text(&Value::Float(0.1)), "0.1");
        assert_eq!(value_to_text(&Value::Float(-0.0)), "0.0");
        assert_eq!(value_to_text(&Value::Float(123.456)), "123.456");
        assert_eq!(value_to_text(&Value::Float(1e15)), "1000000000000000.0");
        assert_eq!(value_to_text(&Value::Float(1e16)), "1e+16");
        assert_eq!(value_to_text(&Value::Float(1.5e16)), "1.5e+16");
        assert_eq!(value_to_text(&Value::Float(0.0001)), "0.0001");
        assert_eq!(value_to_text(&Value::Float(1e-5)), "1e-05");
        assert_eq!(value_to_text(&Value::Float(-2.5e-10)), "-2.5e-10");
        assert_eq!(value_to_text(&Value::Float(5e-324)), "5e-324");
        assert_eq!(
            value_to_text(&Value::Float(1.7976931348623157e308)),
            "1.7976931348623157e+308"
        );
        assert_eq!(
            value_to_text(&Value::Float(123_456_789.123_456_79)),
            "123456789.12345679"
        );
        assert_eq!(value_to_text(&Value::Float(1e23)), "1e+23");
        assert_eq!(
            value_to_text(&Value::Float(9999999999999998.0)),
            "9999999999999998.0"
        );
        assert_eq!(
            value_to_text(&Value::Float(0.30000000000000004)),
            "0.30000000000000004"
        );
        assert_eq!(value_to_text(&Value::Float(9.999e-5)), "9.999e-05");
        assert_eq!(value_to_text(&Value::Null), "");
        assert_eq!(value_to_text(&Value::List(vec![Value::Int(1)])), "");
    }

    #[test]
    fn arithmetic_rules() {
        assert_eq!(eval_ok("-7 / 2"), Value::Int(-3));
        assert_eq!(eval_ok("-7 % 2"), Value::Int(-1));
        assert_eq!(eval_ok("7 % -2"), Value::Int(1));
        assert_eq!(eval_ok("7 / 2"), Value::Int(3));
        assert_eq!(eval_ok("1 + 0.5"), Value::Float(1.5));
        assert_eq!(eval_ok("\"a\" + \"b\""), Value::Str("ab".into()));
        assert_eq!(eval_ok("5.5 % 2.0"), Value::Float(1.5));
        assert_eq!(eval_ok("-9223372036854775808"), Value::Int(i64::MIN));
        assert_eq!(eval_ok("-9223372036854775808 % -1"), Value::Int(0));
        for (expr, code) in [
            ("9223372036854775807 + 1", "E_OVERFLOW"),
            ("-9223372036854775808 / -1", "E_OVERFLOW"),
            ("1 / 0", "E_DIV_ZERO"),
            ("1 % 0", "E_DIV_ZERO"),
            ("1.0 / 0.0", "E_DIV_ZERO"),
            ("true + 1", "E_SCRIPT_TYPE"),
            ("\"a\" - \"b\"", "E_SCRIPT_TYPE"),
            ("1 == \"a\"", "E_SCRIPT_TYPE"),
            ("true == 1", "E_SCRIPT_TYPE"),
        ] {
            assert_eq!(
                eval_expr(expr, &BTreeMap::new(), &BTreeMap::new())
                    .unwrap_err()
                    .code,
                code,
                "{expr}"
            );
        }
        // Exact int/float comparison, not via a rounding cast.
        assert_eq!(
            eval_ok("9223372036854775807 == 9223372036854775808.0"),
            Value::Bool(false)
        );
        assert_eq!(
            eval_ok("9223372036854775807 < 9223372036854775808.0"),
            Value::Bool(true)
        );
        assert_eq!(eval_ok("2 == 2.0"), Value::Bool(true));
        // Compound assignment ops.
        let s = run_src(
            "state n: i64 = 10; fn f() { n *= 3; n /= 4; n %= 5; }",
            "f",
            &inputs(&[]),
        );
        assert_eq!(s.state()["n"], Value::Int(2));
    }

    #[test]
    fn len_and_index() {
        let state = inputs(&[("xs", Value::List(vec![Value::Int(10), Value::Int(20)]))]);
        assert_eq!(
            eval_expr("len(xs) + xs[1]", &state, &BTreeMap::new()).unwrap(),
            Value::Int(22)
        );
        assert_eq!(eval_ok("len(\"héllo\")"), Value::Int(5));
        assert_eq!(eval_ok("\"héllo\"[1]"), Value::Str("é".into()));
        for expr in ["xs[-1]", "xs[5]"] {
            assert_eq!(
                eval_expr(expr, &state, &BTreeMap::new()).unwrap_err().code,
                "E_BOUNDS",
                "{expr}"
            );
        }
    }

    #[test]
    fn state_types_and_decls() {
        for src in [
            "state n: i64 = 0; state n: i64 = 1;",
            "state n: i64 = 0; fn n() { }",
            "state n: i64 = 0; fn f(x) { n = 1; }",
            "state n: i64 = 1 + 2;",
            "state n: i64 = \"x\";",
            "state persist n: i64 = 0;",
            "state shared n: i64 = 0;",
            "state n: i64 = 0; fn f() { m = 1; }",
            "state n: i64 = 0; fn f() { n = m; }",
            "state xs: [str] = [1];",
            "state __x: i64 = 0;",
            "state n: u32 = 0;",
            "import os;",
            "state n: i64 = 0; fn f() { while true { } }",
            "state n: i64 = 0; fn f() { for x in xs { n = 1; } }",
        ] {
            assert!(Script::parse(src).is_err(), "{src}");
        }
        // i64 widens into an f64 slot, at init and on assignment.
        let s = run_src("state f: f64 = 1; fn g() { f = 2; }", "g", &inputs(&[]));
        assert_eq!(s.state()["f"], Value::Float(2.0));
        // Unannotated state infers from the literal; a float-first
        // mixed numeric list widens to [f64] (int-first is rejected
        // by the reference's inference, matched here); empty list
        // accepts any element type.
        let s = run_src(
            "state xs = [2.5, 1]; state ys = []; \
             fn f() { ys.append(1); ys.append(\"a\"); }",
            "f",
            &inputs(&[]),
        );
        assert_eq!(
            s.state()["xs"],
            Value::List(vec![Value::Float(2.5), Value::Float(1.0)])
        );
        assert_eq!(
            Script::parse("state xs = [1, 2.5];").unwrap_err().code,
            "E_SCRIPT_TYPE"
        );
        assert_eq!(
            s.state()["ys"],
            Value::List(vec![Value::Int(1), Value::Str("a".into())])
        );
        // ...but null is not a valid state value, even untyped.
        let mut s = Script::parse("state ys = []; fn f() { ys.append(input.v); }").unwrap();
        assert_eq!(
            s.run("f", &inputs(&[("v", Value::Null)])).unwrap_err().code,
            "E_SCRIPT_TYPE"
        );
        // Heterogeneous inferred list literal is a load-time type error.
        assert_eq!(
            Script::parse("state xs = [1, \"a\"];").unwrap_err().code,
            "E_SCRIPT_TYPE"
        );
    }

    #[test]
    fn no_eval_leak() {
        let state = inputs(&[
            ("s", Value::Str("a".into())),
            ("x", Value::Int(1)),
            ("y", Value::List(vec![Value::Int(1)])),
        ]);
        for expr in [
            "s.upper()",
            "x.__class__",
            "x.real",
            "open('f')",
            "__import__('os')",
            "len",
            "input",
            "x[0].bit_length()",
            "true and false",
            "1; 2",
            "x = 1",
            "[x for x in y]",
            "log(\"hi\")",
        ] {
            assert!(eval_expr(expr, &state, &BTreeMap::new()).is_err(), "{expr}");
        }
        for src in [
            "state n: i64 = 0; fn f() { n = open('x'); }",
            "state s: str = \"a\"; fn f() { s = s.upper(); }",
            "state n: i64 = 0; fn f() { log(\"hi\"); }",
        ] {
            assert!(Script::parse(src).is_err(), "{src}");
        }
    }

    #[test]
    fn strings_with_comment_and_braces() {
        let s = run_src(
            "state s: str = \"\"; fn f() { s = \"a // b; } { c\"; }",
            "f",
            &inputs(&[]),
        );
        assert_eq!(s.state()["s"], Value::Str("a // b; } { c".into()));
        // JSON escapes, including a surrogate pair.
        assert_eq!(
            eval_ok("\"a\\nb\\u0041\\ud83d\\ude00\""),
            Value::Str("a\nbA😀".into())
        );
        assert!(eval_expr("\"\\ud83d x\"", &BTreeMap::new(), &BTreeMap::new()).is_err());
        assert!(eval_expr("\"unterminated", &BTreeMap::new(), &BTreeMap::new()).is_err());
    }

    #[test]
    fn inputs_validated() {
        let mut s = Script::parse("state s: str = \"\"; fn f() { s = input.name; }").unwrap();
        assert_eq!(s.run("f", &inputs(&[])).unwrap_err().code, "E_INPUT_TYPE");
        s.run("f", &inputs(&[("name", Value::Str("erin".into()))]))
            .unwrap();
        assert_eq!(s.state()["s"], Value::Str("erin".into()));
        // Non-finite float input is rejected before the handler runs.
        assert_eq!(
            s.run("f", &inputs(&[("name", Value::Float(f64::NAN))]))
                .unwrap_err()
                .code,
            "E_INPUT_TYPE"
        );
        // Too many inputs.
        let many: BTreeMap<String, Value> =
            (0..65).map(|i| (format!("k{i}"), Value::Int(i))).collect();
        assert_eq!(s.run("f", &many).unwrap_err().code, "E_INPUT_TYPE");
    }

    #[test]
    fn deep_chains_and_nesting_caps() {
        // Long binary chain: iterative eval + drop, no stack overflow.
        let chain = "1+".repeat(5000) + "1";
        let s = run_src(
            &format!("state n: i64 = 0; fn f() {{ n = {chain}; }}"),
            "f",
            &inputs(&[]),
        );
        assert_eq!(s.state()["n"], Value::Int(5001));
        // Cloning (per-session) and Debug-printing it are safe too.
        let cloned = s.clone();
        assert_eq!(cloned.state()["n"], Value::Int(5001));
        assert!(format!("{s:?}").contains("Binary"));
        // eval_expr token cap rejects the same chain there.
        assert!(eval_expr(&chain, &BTreeMap::new(), &BTreeMap::new()).is_err());
        // Deep nesting is a parse error, not a crash.
        let nested = "(".repeat(500) + "1" + &")".repeat(500);
        assert!(eval_expr(&nested, &BTreeMap::new(), &BTreeMap::new()).is_err());
        let nested_type = format!("state x: {}i64{} = 0;", "[".repeat(500), "]".repeat(500));
        assert!(Script::parse(&nested_type).is_err());
        let nested_block = format!(
            "state n: i64 = 0; fn f() {{ {} n = 1; {} }}",
            "if true { ".repeat(200),
            "} ".repeat(200)
        );
        assert!(Script::parse(&nested_block).is_err());
    }

    #[test]
    fn python_oracle_differential_table() {
        // Expected values produced by hypertok.py eval_expr / Script.
        let state = inputs(&[
            ("n", Value::Int(7)),
            ("f", Value::Float(2.5)),
            ("s", Value::Str("hi".into())),
            (
                "xs",
                Value::List(vec![Value::Int(3), Value::Int(1), Value::Int(4)]),
            ),
            ("b", Value::Bool(true)),
        ]);
        for (expr, expected) in [
            ("n*2+1", Value::Int(15)),
            ("n/2", Value::Int(3)),
            ("n%3", Value::Int(1)),
            ("f*n", Value::Float(17.5)),
            ("s+s", Value::Str("hihi".into())),
            ("len(xs)", Value::Int(3)),
            ("xs[0]+xs[2]", Value::Int(7)),
            ("n>5&&b", Value::Bool(true)),
            ("!b||n==7", Value::Bool(true)),
            ("-n", Value::Int(-7)),
            ("(n+1)*(n-1)", Value::Int(48)),
            ("s<\"hz\"", Value::Bool(true)),
            ("xs==[3,1,4]", Value::Bool(true)),
            ("xs!=[3,1]", Value::Bool(true)),
            ("10-4-3", Value::Int(3)),
            ("2*3%4", Value::Int(2)),
            ("f/0.5", Value::Float(5.0)),
            ("n==7.0", Value::Bool(true)),
            ("len(s+\"!\")", Value::Int(3)),
            ("[n,n+1][1]", Value::Int(8)),
            ("-f", Value::Float(-2.5)),
        ] {
            assert_eq!(
                eval_expr(expr, &state, &BTreeMap::new()).unwrap(),
                expected,
                "{expr}"
            );
        }
        let s = run_src(
            "state n: i64 = 0; fn f() { n = input.v * 2; }",
            "f",
            &inputs(&[("v", Value::Int(21))]),
        );
        assert_eq!(s.state()["n"], Value::Int(42));
        let s = run_src(
            "state s: str = \"a\"; fn f() { s += \"b\"; }",
            "f",
            &inputs(&[]),
        );
        assert_eq!(s.state()["s"], Value::Str("ab".into()));
        let s = run_src("state f: f64 = 1.5; fn g() { f *= 2; }", "g", &inputs(&[]));
        assert_eq!(s.state()["f"], Value::Float(3.0));
    }

    #[test]
    fn counter_truncations_never_panic() {
        let src = include_str!("../../examples/counter.tok");
        for end in 0..=src.len() {
            if !src.is_char_boundary(end) {
                continue;
            }
            if let Ok(mut s) = Script::parse(&src[..end]) {
                for handler in s.handler_names() {
                    let _ = s.run(&handler, &inputs(&[("new_item", Value::Str("x".into()))]));
                }
            }
        }
        // Deterministic single-char mutations of the example, too.
        let chars: Vec<char> = src.chars().collect();
        for i in (0..chars.len()).step_by(3) {
            for replacement in ['{', '}', ';', '"', '=', '!', '[', '9'] {
                let mut mutated = chars.clone();
                mutated[i] = replacement;
                let text: String = mutated.into_iter().collect();
                if let Ok(mut s) = Script::parse(&text) {
                    for handler in s.handler_names() {
                        let _ = s.run(&handler, &inputs(&[("new_item", Value::Str("x".into()))]));
                    }
                }
            }
        }
    }
}
