// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//! Native headless server + client session (M2 lane): site-session state
//! machine over TCP, mirroring the Python reference `_session`/`Client`
//! in `../../hypertok.py`.
//!
//! Plain TCP, std-only: TLS is honestly deferred (no external crates);
//! do not expose beyond loopback/trusted networks. There is no read
//! timeout (the Python reference has none), so a silent peer holds its
//! connection thread until it speaks or goes away.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;

use crate::diff::{apply_diff_in_place, diff_trees, encode_diff, Op};
use crate::error::{ConnectionFate, Error};
use crate::frame::{
    encode_event, encode_frame, frame_type, hello_payload, is_allocated_frame_type,
    validate_site_frame, Event, Frame, SiteFrame,
};
use crate::markup::{parse_markup, Template};
use crate::script::Script;
use crate::tree::{Node, Tag};
use crate::value::Value;
use crate::wire::{decode_varint, encode_string, MAX_FRAME_PAYLOAD};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionError {
    pub code: String,
    pub detail: String,
}

impl SessionError {
    pub fn new(code: impl Into<String>, detail: impl Into<String>) -> Self {
        SessionError {
            code: code.into(),
            detail: detail.into(),
        }
    }
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for SessionError {}

pub type SessionResult<T> = Result<T, SessionError>;

fn session_err(err: Error) -> SessionError {
    SessionError::new(err.name(), err.detail())
}

fn io_err(context: &str, err: io::Error) -> SessionError {
    SessionError::new("internal", format!("{context}: {err}"))
}

// ------------------------------------------------------------------ site

/// A loaded site: markup template + script source, validated at load.
/// Each connection parses a fresh script (fresh state) from the source,
/// exactly like the Python `Site.session()`.
#[derive(Clone)]
pub struct Site {
    template: Template,
    script_src: String,
}

impl Site {
    pub fn load(markup_src: &str, script_src: &str) -> SessionResult<Site> {
        let template = parse_markup(markup_src).map_err(|e| SessionError::new(e.code, e.detail))?;
        let script = Script::parse(script_src).map_err(|e| SessionError::new(e.code, e.detail))?;
        // Fail at load, not mid-session (Python `_check_site`). The
        // Python check walks the template; here we approximate with the
        // rendered initial tree: every `on_*` handler it references
        // must be declared in the script. (Handlers that only appear
        // after a state change are not visible yet; the per-EVENT
        // current-tree check still guards those at run time.)
        let tree = template
            .render(script.state())
            .map_err(|e| SessionError::new(e.code, e.detail))?;
        tree.encode().map_err(session_err)?;
        let declared: BTreeSet<String> = script.handler_names().into_iter().collect();
        for handler in tree_handlers(&tree) {
            if !declared.contains(&handler) {
                return Err(SessionError::new(
                    "E_MARKUP_UNBOUND_HANDLER",
                    format!(
                        "markup handler {} is not declared in script",
                        python_repr(&handler)
                    ),
                ));
            }
        }
        Ok(Site {
            template,
            script_src: script_src.to_owned(),
        })
    }

    /// Fresh per-connection state: parsed script + initial tree.
    fn session(&self) -> SessionResult<(Script, Node)> {
        let script =
            Script::parse(&self.script_src).map_err(|e| SessionError::new(e.code, e.detail))?;
        let tree = self
            .template
            .render(script.state())
            .map_err(|e| SessionError::new(e.code, e.detail))?;
        Ok((script, tree))
    }
}

/// Handler names bound in a tree: any `on_*` string prop (Python
/// `_tree_handlers`).
fn tree_handlers(tree: &Node) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut stack = vec![tree];
    while let Some(node) = stack.pop() {
        for (key, value) in &node.props {
            if key.starts_with("on_") {
                if let Value::Str(handler) = value {
                    out.insert(handler.clone());
                }
            }
        }
        stack.extend(node.children.iter());
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    Text,
    Bool,
}

/// Input fields declared by a tree (Python `_tree_fields` /
/// `_FIELD_TAGS`): `input`/`textarea`/`select` are string fields,
/// `checkbox` is a bool field, keyed by node id.
fn tree_fields(tree: &Node) -> BTreeMap<String, FieldKind> {
    let mut out = BTreeMap::new();
    let mut stack = vec![tree];
    while let Some(node) = stack.pop() {
        if !node.id.is_empty() {
            match node.tag.name() {
                Some("input") | Some("textarea") | Some("select") => {
                    out.insert(node.id.clone(), FieldKind::Text);
                }
                Some("checkbox") => {
                    out.insert(node.id.clone(), FieldKind::Bool);
                }
                _ => {}
            }
        }
        stack.extend(node.children.iter());
    }
    out
}

// ---------------------------------------------------------- frame stream

enum FrameRead {
    /// A frame plus its total wire bytes, including any experimental
    /// frames skipped before it (Python `read_frame` accounting).
    Frame(Frame, usize),
    /// Clean EOF at a frame boundary.
    Eof,
}

enum ReadFail {
    /// Protocol violation: report with an ERROR frame, then follow the
    /// error's connection fate.
    Protocol(Error),
    /// Transport failure or EOF mid-frame: close silently (Python
    /// `ConnectionError`/`OSError` path).
    Io(io::Error),
    Truncated,
}

/// Stream frame reader over any `Read`: partial reads are handled by
/// filling exact buffers; a declared payload over the 1 MiB cap is
/// rejected from the header alone, before allocating or reading it.
/// Experimental types 128..=255 are skipped (stay open, no reply);
/// unallocated types 17..=127 are `unsupported_frame` (close).
struct FrameReader<R: Read> {
    inner: R,
}

impl<R: Read> FrameReader<R> {
    fn new(inner: R) -> Self {
        FrameReader { inner }
    }

    /// Fill `buf` as far as possible; returns bytes read (< buf.len()
    /// only at EOF).
    fn fill(&mut self, buf: &mut [u8]) -> Result<usize, ReadFail> {
        let mut filled = 0;
        while filled < buf.len() {
            match self.inner.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(ReadFail::Io(e)),
            }
        }
        Ok(filled)
    }

    fn read_frame(&mut self) -> Result<FrameRead, ReadFail> {
        let mut skipped = 0usize;
        loop {
            let mut head = [0u8; 4];
            let n = self.fill(&mut head)?;
            if n == 0 {
                return Ok(FrameRead::Eof);
            }
            if n < head.len() {
                return Err(ReadFail::Truncated);
            }
            if head[0..2] != *b"HT" {
                return Err(ReadFail::Protocol(Error::malformed(
                    "bad magic — not HyperTok",
                )));
            }
            if head[2] != 1 {
                return Err(ReadFail::Protocol(Error::VersionMismatch(head[2])));
            }
            let ftype = head[3];
            if ftype == 0 {
                return Err(ReadFail::Protocol(Error::malformed(
                    "frame type 0 is invalid",
                )));
            }
            // Length varint, byte by byte (it may split across reads).
            let mut raw = Vec::new();
            loop {
                let mut byte = [0u8; 1];
                if self.fill(&mut byte)? == 0 {
                    return Err(ReadFail::Truncated);
                }
                raw.push(byte[0]);
                if raw.len() > 10 {
                    return Err(ReadFail::Protocol(Error::malformed(
                        "frame length varint longer than 10 bytes",
                    )));
                }
                if byte[0] & 0x80 == 0 {
                    break;
                }
            }
            let (length, _) = decode_varint(&raw).map_err(ReadFail::Protocol)?;
            if length > MAX_FRAME_PAYLOAD as u64 {
                return Err(ReadFail::Protocol(Error::too_large(format!(
                    "frame payload {length} over cap {MAX_FRAME_PAYLOAD}"
                ))));
            }
            let mut payload = vec![0u8; length as usize];
            if self.fill(&mut payload)? < payload.len() {
                return Err(ReadFail::Truncated);
            }
            let total = head.len() + raw.len() + payload.len();
            if ftype >= 128 {
                // Experimental: ignore, stay open, no reply.
                skipped += total;
                continue;
            }
            if (17..=127).contains(&ftype) && !is_allocated_frame_type(ftype) {
                return Err(ReadFail::Protocol(Error::UnsupportedFrame {
                    frame_type: ftype,
                    close: true,
                }));
            }
            return Ok(FrameRead::Frame(
                Frame {
                    frame_type: ftype,
                    payload,
                },
                skipped + total,
            ));
        }
    }
}

fn write_frame<W: Write>(writer: &mut W, ftype: u8, payload: &[u8]) -> io::Result<usize> {
    let data = encode_frame(ftype, payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    writer.write_all(&data)?;
    writer.flush()?;
    Ok(data.len())
}

/// ERROR payload, Python `_error_payload`: `"<code>: <detail>"`, C0
/// controls blanked, truncated to the 1 KiB cap.
fn error_payload(code: &str, detail: &str) -> Vec<u8> {
    let msg = if detail.is_empty() {
        code.to_owned()
    } else {
        format!("{code}: {detail}")
    };
    let mut msg: String = msg
        .chars()
        .map(|c| if (c as u32) < 0x20 { ' ' } else { c })
        .collect();
    if msg.len() > 1024 {
        let mut cut = 1024;
        while !msg.is_char_boundary(cut) {
            cut -= 1;
        }
        msg.truncate(cut);
    }
    let mut out = Vec::new();
    encode_string(&msg, &mut out);
    out
}

fn write_error<W: Write>(writer: &mut W, code: &str, detail: &str) {
    // Best effort, like Python `_send_error`: a dead peer is not an error.
    let _ = write_frame(writer, frame_type::ERROR, &error_payload(code, detail));
}

// ---------------------------------------------------------------- server

/// What runs an EVENT handler and renders the next tree. The real
/// backend owns template+script; tests substitute a fake so the wire
/// state machine is exercised without the markup/script lanes.
/// On error returns the wire `(code, detail)` to report, with session
/// state already rolled back.
trait EventBackend {
    fn run_event(
        &mut self,
        handler: &str,
        inputs: BTreeMap<String, Value>,
    ) -> Result<Node, (String, String)>;
}

struct SiteBackend {
    template: Template,
    script: Script,
}

impl EventBackend for SiteBackend {
    fn run_event(
        &mut self,
        handler: &str,
        inputs: BTreeMap<String, Value>,
    ) -> Result<Node, (String, String)> {
        // Snapshot, then run+render; on any error restore so state and
        // the client's tree stay in sync (Python deepcopy rollback).
        let snapshot = self.script.clone();
        let outcome = self
            .script
            .run(handler, &inputs)
            .map_err(|e| (e.code, e.detail))
            .and_then(|()| {
                self.template
                    .render(self.script.state())
                    .map_err(|e| (e.code, e.detail))
            });
        match outcome {
            Ok(new_tree) => Ok(new_tree),
            Err((code, detail)) => {
                self.script = snapshot;
                let wire_code = if code == "E_MEMORY" {
                    "too_large"
                } else {
                    "internal"
                };
                // Python detail is f"{code}: {e}" where str(e) already
                // carries the "code: " prefix.
                Err((wire_code.to_owned(), format!("{code}: {code}: {detail}")))
            }
        }
    }
}

/// The session state machine, generic over transport and backend.
fn serve_loop<R: Read, W: Write, B: EventBackend>(
    reader: R,
    writer: &mut W,
    mut tree: Node,
    backend: &mut B,
) {
    let mut reader = FrameReader::new(reader);
    let mut greeted = false;
    loop {
        let frame = match reader.read_frame() {
            Ok(FrameRead::Frame(frame, _)) => frame,
            Ok(FrameRead::Eof) => break,
            Err(ReadFail::Protocol(err)) => {
                write_error(writer, err.name(), &err.detail());
                if err.connection_fate() == ConnectionFate::Close {
                    break;
                }
                continue;
            }
            Err(ReadFail::Io(_)) | Err(ReadFail::Truncated) => break,
        };
        if !greeted && frame.frame_type != frame_type::HELLO {
            write_error(writer, "malformed", "first frame must be HELLO");
            break;
        }
        match frame.frame_type {
            frame_type::HELLO => {
                if greeted {
                    write_error(writer, "malformed", "second HELLO mid-session");
                    break;
                }
                if let Err(err) = validate_site_frame(&frame) {
                    write_error(writer, err.name(), &err.detail());
                    if err.connection_fate() == ConnectionFate::Close {
                        break;
                    }
                    continue;
                }
                greeted = true;
                if write_frame(writer, frame_type::HELLO, &hello_payload(true)).is_err() {
                    break;
                }
            }
            frame_type::GET => {
                if let Err(err) = validate_site_frame(&frame) {
                    write_error(writer, err.name(), &err.detail());
                    if err.connection_fate() == ConnectionFate::Close {
                        break;
                    }
                    continue;
                }
                match tree.encode() {
                    Ok(payload) => {
                        if write_frame(writer, frame_type::TREE, &payload).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        write_error(writer, err.name(), &err.detail());
                        if err.connection_fate() == ConnectionFate::Close {
                            break;
                        }
                    }
                }
            }
            frame_type::EVENT => {
                let event = match validate_site_frame(&frame) {
                    Ok(SiteFrame::Event(event)) => event,
                    Ok(_) => unreachable!("EVENT frame validates as Event"),
                    Err(err) => {
                        write_error(writer, err.name(), &err.detail());
                        if err.connection_fate() == ConnectionFate::Close {
                            break;
                        }
                        continue;
                    }
                };
                if !tree_handlers(&tree).contains(&event.handler) {
                    write_error(
                        writer,
                        "handler_unknown",
                        &format!("no handler {} in current tree", python_repr(&event.handler)),
                    );
                    continue;
                }
                let fields = tree_fields(&tree);
                let mut inputs = event.inputs;
                // Unknown input ids are ignored; a known field with the
                // wrong type is a semantic error. Like Python, the
                // last bad field (wire/sorted order) is the one named.
                let mut bad: Option<String> = None;
                inputs.retain(|key, value| match fields.get(key) {
                    None => false,
                    Some(FieldKind::Text) => {
                        if !matches!(value, Value::Str(_)) {
                            bad = Some(key.clone());
                        }
                        true
                    }
                    Some(FieldKind::Bool) => {
                        if !matches!(value, Value::Bool(_)) {
                            bad = Some(key.clone());
                        }
                        true
                    }
                });
                if let Some(field) = bad {
                    write_error(
                        writer,
                        "internal",
                        &format!("E_INPUT_TYPE: input.{field} has the wrong type"),
                    );
                    continue;
                }
                for (field, kind) in &fields {
                    inputs.entry(field.clone()).or_insert(match kind {
                        FieldKind::Text => Value::Str(String::new()),
                        FieldKind::Bool => Value::Bool(false),
                    });
                }
                match backend.run_event(&event.handler, inputs) {
                    Ok(new_tree) => {
                        let ops = diff_trees(&tree, &new_tree);
                        tree = new_tree;
                        match encode_diff(&ops) {
                            Ok(payload) => {
                                if write_frame(writer, frame_type::DIFF, &payload).is_err() {
                                    break;
                                }
                            }
                            Err(err) => {
                                write_error(writer, err.name(), &err.detail());
                                if err.connection_fate() == ConnectionFate::Close {
                                    break;
                                }
                            }
                        }
                    }
                    Err((code, detail)) => write_error(writer, &code, &detail),
                }
            }
            frame_type::PING => {
                if let Err(err) = validate_site_frame(&frame) {
                    write_error(writer, err.name(), &err.detail());
                    if err.connection_fate() == ConnectionFate::Close {
                        break;
                    }
                    continue;
                }
                if write_frame(writer, frame_type::PONG, &[]).is_err() {
                    break;
                }
            }
            frame_type::PONG => {
                write_error(writer, "malformed", "unsolicited PONG");
                break;
            }
            other => {
                // Allocated type, wrong role/unfrozen (incl. TREE/DIFF/
                // ERROR from a client): semantic, stay open.
                write_error(
                    writer,
                    "unsupported_frame",
                    &format!("frame type {other} not valid on a site session"),
                );
            }
        }
    }
}

/// Serve one already-accepted connection to completion. No read
/// timeout: a silent peer holds this thread (mirrors Python).
pub fn serve_connection(site: &Site, conn: TcpStream) {
    let (script, tree) = match site.session() {
        Ok(pair) => pair,
        // Python catches the ValueError and just closes.
        Err(_) => return,
    };
    let reader = match conn.try_clone() {
        Ok(clone) => clone,
        Err(_) => return,
    };
    let mut writer = conn;
    let mut backend = SiteBackend {
        template: site.template.clone(),
        script,
    };
    serve_loop(reader, &mut writer, tree, &mut backend);
    let _ = writer.shutdown(Shutdown::Both);
}

/// Bind and serve forever (thread per connection). Returns only on
/// bind/accept failure. `ready` is called with the bound port.
pub fn serve(site: Site, host: &str, port: u16, ready: Option<&dyn Fn(u16)>) -> SessionResult<()> {
    let listener =
        TcpListener::bind((host, port)).map_err(|e| io_err(&format!("bind {host}:{port}"), e))?;
    if let Some(ready) = ready {
        let bound = listener
            .local_addr()
            .map(|addr| addr.port())
            .unwrap_or(port);
        ready(bound);
    }
    let site = Arc::new(site);
    loop {
        let (conn, _) = listener.accept().map_err(|e| io_err("accept", e))?;
        let site = Arc::clone(&site);
        thread::spawn(move || serve_connection(&site, conn));
    }
}

// ---------------------------------------------------------------- client

/// Headless client, mirroring Python `Client`. `wire_bytes` counts
/// every frame byte both ways, including skipped experimental frames.
pub struct Client {
    pub tree: Option<Node>,
    pub wire_bytes: u64,
    pub inputs: BTreeMap<String, Value>,
    reader: Option<FrameReader<TcpStream>>,
    writer: Option<TcpStream>,
}

impl Client {
    pub fn connect(host: &str, port: u16) -> SessionResult<Client> {
        let stream = TcpStream::connect((host, port))
            .map_err(|e| io_err(&format!("connect {host}:{port}"), e))?;
        let _ = stream.set_nodelay(true);
        let reader = stream
            .try_clone()
            .map_err(|e| io_err("clone connection", e))?;
        Ok(Client {
            tree: None,
            wire_bytes: 0,
            inputs: BTreeMap::new(),
            reader: Some(FrameReader::new(reader)),
            writer: Some(stream),
        })
    }

    fn send(&mut self, ftype: u8, payload: &[u8]) -> SessionResult<()> {
        let data = encode_frame(ftype, payload).map_err(session_err)?;
        // Counted before sending, like Python `_send`.
        self.wire_bytes += data.len() as u64;
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| SessionError::new("internal", "client is closed"))?;
        writer
            .write_all(&data)
            .and_then(|()| writer.flush())
            .map_err(|e| io_err("send", e))
    }

    /// Next frame; an ERROR frame becomes a `SessionError` carrying the
    /// parsed code name and detail.
    fn recv(&mut self) -> SessionResult<Frame> {
        let reader = self
            .reader
            .as_mut()
            .ok_or_else(|| SessionError::new("internal", "client is closed"))?;
        match reader.read_frame() {
            Ok(FrameRead::Frame(frame, total)) => {
                self.wire_bytes += total as u64;
                if frame.frame_type == frame_type::ERROR {
                    return Err(match validate_site_frame(&frame) {
                        Ok(SiteFrame::Error(info)) => SessionError::new(info.name, info.detail),
                        Ok(_) => SessionError::new("internal", "unparseable ERROR frame"),
                        Err(err) => session_err(err),
                    });
                }
                Ok(frame)
            }
            Ok(FrameRead::Eof) => Err(SessionError::new(
                "internal",
                "server closed the connection",
            )),
            Err(ReadFail::Protocol(err)) => Err(session_err(err)),
            Err(ReadFail::Truncated) => Err(SessionError::new("internal", "truncated frame")),
            Err(ReadFail::Io(err)) => Err(io_err("recv", err)),
        }
    }

    fn expect(frame: Frame, ftype: u8, name: &str) -> SessionResult<Frame> {
        if frame.frame_type == ftype {
            Ok(frame)
        } else {
            Err(SessionError::new(
                "unsupported_frame",
                format!("expected {name}, got type {}", frame.frame_type),
            ))
        }
    }

    /// HELLO (empty, like the Python client) + GET; stores the tree.
    pub fn open(&mut self) -> SessionResult<&Node> {
        self.send(frame_type::HELLO, &[])?;
        let frame = Self::expect(self.recv()?, frame_type::HELLO, "HELLO")?;
        validate_site_frame(&frame).map_err(session_err)?;
        self.send(frame_type::GET, &[])?;
        let frame = Self::expect(self.recv()?, frame_type::TREE, "TREE")?;
        match validate_site_frame(&frame).map_err(session_err)? {
            SiteFrame::Tree(node) => self.tree = Some(node),
            _ => unreachable!("TREE frame validates as Tree"),
        }
        Ok(self.tree.as_ref().expect("tree just stored"))
    }

    /// Click a node by id: send its `on_click` handler with the current
    /// `inputs` (sorted, canonical), apply the returned DIFF atomically
    /// (the tree is untouched if the diff fails), return the ops.
    pub fn click(&mut self, node_id: &str) -> SessionResult<Vec<Op>> {
        let handler = {
            let node = self
                .tree
                .as_ref()
                .and_then(|tree| tree.find(node_id))
                .ok_or_else(|| SessionError::new("unknown_node", format!("no node #{node_id}")))?;
            match node.props.get("on_click") {
                Some(Value::Str(handler)) if !handler.is_empty() => handler.clone(),
                _ => {
                    return Err(SessionError::new(
                        "handler_unknown",
                        format!("#{node_id} has no on_click"),
                    ))
                }
            }
        };
        let payload = encode_event(&Event {
            handler,
            inputs: self.inputs.clone(),
        })
        .map_err(session_err)?;
        self.send(frame_type::EVENT, &payload)?;
        let frame = Self::expect(self.recv()?, frame_type::DIFF, "DIFF")?;
        let ops = match validate_site_frame(&frame).map_err(session_err)? {
            SiteFrame::Diff(ops) => ops,
            _ => unreachable!("DIFF frame validates as Diff"),
        };
        let tree = self.tree.as_mut().expect("tree checked above");
        apply_diff_in_place(tree, &ops).map_err(session_err)?;
        Ok(ops)
    }

    pub fn ping(&mut self) -> SessionResult<()> {
        self.send(frame_type::PING, &[])?;
        let frame = Self::expect(self.recv()?, frame_type::PONG, "PONG")?;
        validate_site_frame(&frame).map_err(session_err)?;
        Ok(())
    }

    /// Idempotent.
    pub fn close(&mut self) {
        if let Some(writer) = self.writer.take() {
            let _ = writer.shutdown(Shutdown::Both);
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.inner.shutdown(Shutdown::Both);
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.close();
    }
}

// ------------------------------------------------------------ render_text

/// Python `repr()` of a string: single quotes (double if the string
/// contains a single quote but no double), standard escapes.
fn python_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Indented text render of a tree, matching Python `render_text`:
/// tag name (or `unknown-<id>`), ` #id`, then two spaces and the
/// single-quoted text repr when text is present and non-empty.
pub fn render_text(node: &Node) -> Vec<String> {
    let mut lines = Vec::new();
    // Iterative pre-order so a deep constructed tree cannot overflow.
    let mut stack: Vec<(&Node, usize)> = vec![(node, 0)];
    while let Some((node, depth)) = stack.pop() {
        let mut label = match &node.tag {
            Tag::Id(id) => node
                .tag
                .name()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("unknown-{id}")),
            Tag::Named(name) => name.clone(),
        };
        if !node.id.is_empty() {
            label.push_str(&format!(" #{}", node.id));
        }
        if let Some(text) = &node.text {
            if !text.is_empty() {
                label.push_str(&format!("  {}", python_repr(text)));
            }
        }
        lines.push(format!("{}{label}", "  ".repeat(depth)));
        stack.extend(node.children.iter().rev().map(|c| (c, depth + 1)));
    }
    lines
}

// ----------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::mpsc;
    use std::time::Duration;

    fn node(tag: &str, id: &str) -> Node {
        Node::new(Tag::from_name(tag), id)
    }

    #[test]
    fn render_text_shape() {
        let tree = node("page", "root")
            .with_child(node("heading", "").with_text("Hi 'there'"))
            .with_child(
                node("column", "")
                    .with_child(node("text", "count").with_text("Count: 3"))
                    .with_child(Node::new(Tag::Id(99), "mystery"))
                    .with_child(node("textarea", "notes").with_text("")),
            );
        assert_eq!(
            render_text(&tree),
            vec![
                "page #root",
                "  heading  \"Hi 'there'\"",
                "  column",
                "    text #count  'Count: 3'",
                "    unknown-99 #mystery",
                "    textarea #notes",
            ]
        );
        // Escapes follow Python repr.
        assert_eq!(python_repr("a\nb\\c"), "'a\\nb\\\\c'");
        assert_eq!(python_repr("it's \"x\""), "'it\\'s \"x\"'");
    }

    /// A reader that never returns more than `chunk` bytes per read.
    struct ChunkReader {
        data: Cursor<Vec<u8>>,
        chunk: usize,
    }

    impl Read for ChunkReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let limit = buf.len().min(self.chunk);
            self.data.read(&mut buf[..limit])
        }
    }

    #[test]
    fn frame_reader_split_reads_and_experimental_skip() {
        let mut wire = encode_frame(200, b"skip me").unwrap();
        let hello = encode_frame(frame_type::HELLO, &hello_payload(true)).unwrap();
        let ping = encode_frame(frame_type::PING, &[]).unwrap();
        wire.extend_from_slice(&hello);
        wire.extend_from_slice(&ping);
        // One byte at a time: header, varint and payload all split.
        let mut reader = FrameReader::new(ChunkReader {
            data: Cursor::new(wire),
            chunk: 1,
        });
        match reader.read_frame() {
            Ok(FrameRead::Frame(frame, total)) => {
                assert_eq!(frame.frame_type, frame_type::HELLO);
                // Skipped experimental bytes still count (Python).
                assert_eq!(total, hello.len() + 4 + 1 + 7);
            }
            _ => panic!("expected HELLO frame"),
        }
        match reader.read_frame() {
            Ok(FrameRead::Frame(frame, total)) => {
                assert_eq!(frame.frame_type, frame_type::PING);
                assert_eq!(total, ping.len());
            }
            _ => panic!("expected PING frame"),
        }
        assert!(matches!(reader.read_frame(), Ok(FrameRead::Eof)));
    }

    #[test]
    fn frame_reader_eof_truncated_and_over_cap() {
        let mut reader = FrameReader::new(Cursor::new(Vec::new()));
        assert!(matches!(reader.read_frame(), Ok(FrameRead::Eof)));

        // Header promises 5 payload bytes, stream ends after 2.
        let mut wire = encode_frame(frame_type::EVENT, b"12345").unwrap();
        wire.truncate(wire.len() - 3);
        let mut reader = FrameReader::new(Cursor::new(wire));
        assert!(matches!(reader.read_frame(), Err(ReadFail::Truncated)));

        // Declared length over 1 MiB is rejected from the header alone,
        // with no payload present at all.
        let mut wire = b"HT\x01\x07".to_vec();
        crate::wire::encode_varint((MAX_FRAME_PAYLOAD + 1) as u64, &mut wire);
        let mut reader = FrameReader::new(Cursor::new(wire));
        match reader.read_frame() {
            Err(ReadFail::Protocol(err)) => assert_eq!(err.name(), "too_large"),
            _ => panic!("expected too_large"),
        }

        // Unallocated type: unsupported_frame, stream-fatal.
        let wire = encode_frame(42, b"x").unwrap();
        let mut reader = FrameReader::new(Cursor::new(wire));
        match reader.read_frame() {
            Err(ReadFail::Protocol(err)) => {
                assert_eq!(err.name(), "unsupported_frame");
                assert_eq!(err.connection_fate(), ConnectionFate::Close);
            }
            _ => panic!("expected unsupported_frame"),
        }
    }

    // Fake backend: the wire state machine without markup/script lanes.
    #[derive(Default)]
    struct Fake {
        count: i64,
        saved: String,
    }

    impl Fake {
        fn tree(&self) -> Node {
            node("page", "root")
                .with_child(node("text", "count").with_text(format!("Count: {}", self.count)))
                .with_child(node("text", "saved").with_text(self.saved.clone()))
                .with_child(
                    node("button", "inc")
                        .with_prop("on_click", Value::Str("inc".into()))
                        .with_text("+1"),
                )
                .with_child(
                    node("button", "boom")
                        .with_prop("on_click", Value::Str("boom".into()))
                        .with_text("Boom"),
                )
                .with_child(
                    node("button", "save")
                        .with_prop("on_click", Value::Str("save".into()))
                        .with_text("Save"),
                )
                .with_child(node("input", "name"))
                .with_child(node("checkbox", "agree"))
        }
    }

    impl EventBackend for Fake {
        fn run_event(
            &mut self,
            handler: &str,
            inputs: BTreeMap<String, Value>,
        ) -> Result<Node, (String, String)> {
            match handler {
                "inc" => self.count += 1,
                "boom" => {
                    return Err(("internal".into(), "E_BOOM: E_BOOM: handler exploded".into()))
                }
                "save" => {
                    let name = inputs.get("name").and_then(Value::as_str).unwrap_or("");
                    let agree = matches!(inputs.get("agree"), Some(Value::Bool(true)));
                    self.saved = format!("{name}:{agree}");
                }
                other => panic!("backend got unbound handler {other}"),
            }
            Ok(self.tree())
        }
    }

    fn start_fake() -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(conn) = conn else { break };
                thread::spawn(move || {
                    let fake = Fake::default();
                    let tree = fake.tree();
                    let mut backend = fake;
                    let reader = conn.try_clone().unwrap();
                    let mut writer = conn;
                    serve_loop(reader, &mut writer, tree, &mut backend);
                });
            }
        });
        port
    }

    struct Raw {
        stream: TcpStream,
        reader: FrameReader<TcpStream>,
    }

    impl Raw {
        fn connect(port: u16) -> Raw {
            let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let reader = FrameReader::new(stream.try_clone().unwrap());
            Raw { stream, reader }
        }
        fn send(&mut self, ftype: u8, payload: &[u8]) {
            self.stream
                .write_all(&encode_frame(ftype, payload).unwrap())
                .unwrap();
        }
        fn send_event(&mut self, handler: &str, inputs: BTreeMap<String, Value>) {
            let payload = encode_event(&Event {
                handler: handler.into(),
                inputs,
            })
            .unwrap();
            self.send(frame_type::EVENT, &payload);
        }
        fn recv(&mut self) -> Frame {
            match self.reader.read_frame() {
                Ok(FrameRead::Frame(frame, _)) => frame,
                Ok(FrameRead::Eof) => panic!("unexpected EOF"),
                Err(_) => panic!("unexpected read failure"),
            }
        }
        fn recv_error(&mut self) -> (String, String) {
            let frame = self.recv();
            assert_eq!(frame.frame_type, frame_type::ERROR);
            match validate_site_frame(&frame).unwrap() {
                SiteFrame::Error(info) => (info.name.to_owned(), info.detail),
                other => panic!("expected ERROR, got {other:?}"),
            }
        }
        fn greet(&mut self) {
            self.send(frame_type::HELLO, &[]);
            assert_eq!(self.recv().frame_type, frame_type::HELLO);
        }
        fn assert_closed(&mut self) {
            assert!(matches!(self.reader.read_frame(), Ok(FrameRead::Eof)));
        }
    }

    #[test]
    fn get_before_hello_is_error_then_close() {
        let mut raw = Raw::connect(start_fake());
        raw.send(frame_type::GET, &[]);
        let (code, detail) = raw.recv_error();
        assert_eq!(code, "malformed");
        assert!(detail.contains("first frame must be HELLO"), "{detail}");
        raw.assert_closed();
    }

    #[test]
    fn unknown_handler_stays_open_then_valid_click() {
        let mut raw = Raw::connect(start_fake());
        raw.greet();
        raw.send_event("hidden", BTreeMap::new());
        let (code, _) = raw.recv_error();
        assert_eq!(code, "handler_unknown");
        // Still open: a bound handler works, unknown inputs are ignored.
        let mut inputs = BTreeMap::new();
        inputs.insert("nope".to_owned(), Value::Int(7));
        raw.send_event("inc", inputs);
        assert_eq!(raw.recv().frame_type, frame_type::DIFF);
        // Allocated wrong-role frame: unsupported, stay open.
        raw.send(frame_type::MANIFEST, b"abc");
        let (code, _) = raw.recv_error();
        assert_eq!(code, "unsupported_frame");
        // Experimental frame is silently skipped before the PING.
        raw.send(200, b"skip me");
        raw.send(frame_type::PING, &[]);
        assert_eq!(raw.recv().frame_type, frame_type::PONG);
    }

    #[test]
    fn input_type_error_stays_open() {
        let mut raw = Raw::connect(start_fake());
        raw.greet();
        let mut inputs = BTreeMap::new();
        inputs.insert("name".to_owned(), Value::Int(7));
        raw.send_event("save", inputs);
        let (code, detail) = raw.recv_error();
        assert_eq!(code, "internal");
        assert!(detail.contains("E_INPUT_TYPE"), "{detail}");
        raw.send(frame_type::PING, &[]);
        assert_eq!(raw.recv().frame_type, frame_type::PONG);
    }

    #[test]
    fn malformed_frames_close() {
        let port = start_fake();
        // Second HELLO.
        let mut raw = Raw::connect(port);
        raw.greet();
        raw.send(frame_type::HELLO, &[]);
        assert_eq!(raw.recv_error().0, "malformed");
        raw.assert_closed();
        // Unsolicited PONG.
        let mut raw = Raw::connect(port);
        raw.greet();
        raw.send(frame_type::PONG, &[]);
        assert_eq!(raw.recv_error().0, "malformed");
        raw.assert_closed();
        // GET with a payload.
        let mut raw = Raw::connect(port);
        raw.greet();
        raw.send(frame_type::GET, b"x");
        assert_eq!(raw.recv_error().0, "malformed");
        raw.assert_closed();
    }

    #[test]
    fn client_against_fake_backend() {
        let mut client = Client::connect("127.0.0.1", start_fake()).unwrap();
        client.open().unwrap();
        let before = client.wire_bytes;
        assert!(before > 0);
        client.click("inc").unwrap();
        client.click("inc").unwrap();
        assert_eq!(
            client.tree.as_ref().unwrap().find("count").unwrap().text,
            Some("Count: 2".to_owned())
        );
        client
            .inputs
            .insert("name".into(), Value::Str("erin".into()));
        client.inputs.insert("agree".into(), Value::Bool(true));
        client.click("save").unwrap();
        assert_eq!(
            client.tree.as_ref().unwrap().find("saved").unwrap().text,
            Some("erin:true".to_owned())
        );
        client.ping().unwrap();
        // ERROR frame surfaces as SessionError; tree is untouched and
        // the session stays usable.
        let err = client.click("boom").unwrap_err();
        assert_eq!(err.code, "internal");
        assert!(err.detail.contains("E_BOOM"), "{}", err.detail);
        client.click("inc").unwrap();
        assert_eq!(
            client.tree.as_ref().unwrap().find("count").unwrap().text,
            Some("Count: 3".to_owned())
        );
        assert!(client.wire_bytes > before);
        // Local errors never hit the wire.
        assert_eq!(client.click("missing").unwrap_err().code, "unknown_node");
        client.close();
        client.close(); // idempotent
        assert!(client.ping().is_err());
    }

    const COUNTER_MARKUP: &str = r#"
page title="Counter" {
  column gap=12 {
    heading "HyperTok counter"
    text id=count "Count: {count}"
    row gap=8 {
      button id=inc on_click=inc "+1"
      button id=dec on_click=dec "-1"
      button id=reset on_click=reset "Reset"
    }
    input id=new_item placeholder="New item"
    button id=add on_click=add "Add item"
    list id=items {
      for item in items {
        item "{item}"
      }
    }
  }
}
"#;
    const COUNTER_SCRIPT: &str = r#"
state count: i64 = 0;
state items: [str] = ["first item"];
fn inc() { count += 1; }
fn dec() { count -= 1; }
fn reset() { count = 0; }
fn add() {
    if input.new_item != "" {
        items.append(input.new_item);
    }
}
"#;

    /// Full counter over loopback through `serve` + `Client`.
    #[test]
    fn counter_end_to_end() {
        let site = Site::load(COUNTER_MARKUP, COUNTER_SCRIPT).unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = serve(
                site,
                "127.0.0.1",
                0,
                Some(&move |port| {
                    let _ = tx.send(port);
                }),
            );
        });
        let port = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut client = Client::connect("127.0.0.1", port).unwrap();
        client.open().unwrap();
        for _ in 0..3 {
            client.click("inc").unwrap();
        }
        client
            .inputs
            .insert("new_item".into(), Value::Str("ship hypertok".into()));
        client.click("add").unwrap();
        client.ping().unwrap();
        let tree = client.tree.as_ref().unwrap();
        assert_eq!(
            tree.find("count").unwrap().text,
            Some("Count: 3".to_owned())
        );
        let items = tree.find("items").unwrap();
        let texts: Vec<Option<&str>> = items
            .children
            .iter()
            .map(|item| item.text.as_deref())
            .collect();
        assert_eq!(texts, vec![Some("first item"), Some("ship hypertok")]);
        assert!(client.wire_bytes > 0);
        client.close();
    }

    /// Load-time cross-check: unbound handler fails at load.
    #[test]
    fn site_load_rejects_unbound_handler() {
        let markup = "page { button id=b on_click=nope \"x\" }";
        let script = "state count: i64 = 0;\nfn inc() { count += 1; }";
        let err = match Site::load(markup, script) {
            Ok(_) => panic!("unbound handler must fail at load"),
            Err(err) => err,
        };
        assert_eq!(err.code, "E_MARKUP_UNBOUND_HANDLER");
        assert!(err.detail.contains("nope"), "{}", err.detail);
    }
}
