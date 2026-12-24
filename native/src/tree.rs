// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//
// Component tree encoding: spec/F2-tree-diffs.md §1-§4. A codec can
// round-trip a tree it does not understand: unknown tag ids (12..=254),
// escape tag names, and unknown props are preserved byte-exactly.

use std::collections::{BTreeMap, HashSet};

use crate::error::{Error, Result};
use crate::value::Value;
use crate::wire::{
    check_identifier, check_identifier_capped, encode_string, encode_varint, Reader,
    MAX_CHILDREN_PER_NODE, MAX_NODE_ID_BYTES, MAX_PROPS_PER_NODE, MAX_STRING_BYTES,
    MAX_TAG_NAME_BYTES, MAX_TREE_DEPTH, MAX_TREE_NODES,
};

/// Known tag names by id (F2 §3). Ids are append-only, never reused.
pub const KNOWN_TAGS: [&str; 12] = [
    "page", "column", "row", "heading", "text", "button", "input", "list", "item", "image", "link",
    "spacer",
];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Tag {
    /// Numeric tag id 0..=254. 0..=11 are known; 12..=254 are future
    /// allocations, decoded structurally and preserved. (255 is the
    /// escape marker on the wire, never a `Tag::Id`.)
    Id(u8),
    /// Escape form (wire id 255 + name) for unallocated/experimental
    /// components. Must be a non-empty identifier that is not a known
    /// tag name (one tag, exactly one encoding).
    Named(String),
}

impl Tag {
    pub fn known(name: &str) -> Option<Tag> {
        KNOWN_TAGS
            .iter()
            .position(|&t| t == name)
            .map(|i| Tag::Id(i as u8))
    }
    /// Tag for a name: known names get their numeric id, anything else
    /// travels via the 255 escape.
    pub fn from_name(name: &str) -> Tag {
        Tag::known(name).unwrap_or_else(|| Tag::Named(name.to_owned()))
    }
    pub fn name(&self) -> Option<&str> {
        match self {
            Tag::Id(id) => KNOWN_TAGS.get(*id as usize).copied(),
            Tag::Named(name) => Some(name),
        }
    }
    pub fn is_known(&self) -> bool {
        matches!(self, Tag::Id(id) if (*id as usize) < KNOWN_TAGS.len())
    }
    fn validate(&self) -> Result<()> {
        match self {
            Tag::Id(255) => Err(Error::malformed(
                "tag id 255 is the escape marker; use Tag::Named",
            )),
            Tag::Id(_) => Ok(()),
            Tag::Named(name) => {
                if name.is_empty() {
                    return Err(Error::malformed("escape tag name must be non-empty"));
                }
                if name.len() > MAX_TAG_NAME_BYTES {
                    return Err(Error::too_large(format!(
                        "tag name is {} bytes, cap is {MAX_TAG_NAME_BYTES}",
                        name.len()
                    )));
                }
                check_identifier(name, "tag name")?;
                if KNOWN_TAGS.contains(&name.as_str()) {
                    return Err(Error::malformed(format!(
                        "escape tag name '{name}' is a known tag; use its numeric id"
                    )));
                }
                Ok(())
            }
        }
    }
}

/// One component node (F2 §1). `props` is a `BTreeMap`, so keys are
/// always in canonical ascending order with no duplicates. `text` is
/// `None` (null) or `Some("")` — distinct values that round-trip
/// distinctly; never substitute one for the other.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub tag: Tag,
    /// Possibly empty (unaddressable). Non-empty ids are unique in a tree.
    pub id: String,
    pub props: BTreeMap<String, Value>,
    pub text: Option<String>,
    pub children: Vec<Node>,
}

impl Node {
    pub fn new(tag: Tag, id: impl Into<String>) -> Node {
        Node {
            tag,
            id: id.into(),
            props: BTreeMap::new(),
            text: None,
            children: Vec::new(),
        }
    }
    pub fn with_text(mut self, text: impl Into<String>) -> Node {
        self.text = Some(text.into());
        self
    }
    pub fn with_prop(mut self, key: impl Into<String>, value: Value) -> Node {
        self.props.insert(key.into(), value);
        self
    }
    pub fn with_child(mut self, child: Node) -> Node {
        self.children.push(child);
        self
    }
    pub fn prop(&self, key: &str) -> Option<&Value> {
        self.props.get(key)
    }

    /// First node with this (non-empty) id, depth-first. Iterative, so
    /// safe on any tree shape.
    pub fn find(&self, id: &str) -> Option<&Node> {
        if id.is_empty() {
            return None;
        }
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            if node.id == id {
                return Some(node);
            }
            // Push reversed so traversal stays in child order.
            stack.extend(node.children.iter().rev());
        }
        None
    }

    /// Mutable lookup by id. Recursive: call on a validated/decoded tree
    /// (depth <= 64), as `apply_diff` does.
    pub fn find_mut(&mut self, id: &str) -> Option<&mut Node> {
        if id.is_empty() {
            return None;
        }
        if self.id == id {
            return Some(self);
        }
        for child in &mut self.children {
            if let Some(hit) = child.find_mut(id) {
                return Some(hit);
            }
        }
        None
    }

    pub fn node_count(&self) -> usize {
        let mut count = 0;
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            count += 1;
            stack.extend(node.children.iter());
        }
        count
    }

    /// Encode exactly as a TREE payload / node encoding (F2 §2).
    /// Validates the whole tree first (limits, duplicate ids, canonical
    /// tag/prop forms); invalid trees are refused, never wrapped.
    pub fn encode(&self) -> Result<Vec<u8>> {
        validate_tree(self)?;
        let mut out = Vec::new();
        self.encode_into(&mut out);
        Ok(out)
    }

    pub(crate) fn encode_into(&self, out: &mut Vec<u8>) {
        match &self.tag {
            Tag::Id(id) => encode_varint(*id as u64, out),
            Tag::Named(name) => {
                encode_varint(255, out);
                encode_string(name, out);
            }
        }
        encode_string(&self.id, out);
        encode_varint(self.props.len() as u64, out);
        for (key, value) in &self.props {
            encode_string(key, out);
            // Validated by validate_tree before encoding.
            let _ = value.encode_into(out, 0);
        }
        match &self.text {
            None => out.push(0),
            Some(text) => {
                out.push(4);
                encode_string(text, out);
            }
        }
        encode_varint(self.children.len() as u64, out);
        for child in &self.children {
            child.encode_into(out);
        }
    }

    /// Decode a node that must exactly consume `buf` (a TREE payload).
    pub fn decode_exact(buf: &[u8]) -> Result<Node> {
        let mut r = Reader::new(buf);
        let mut ctx = DecodeCtx::new(true);
        let node = decode_node(&mut r, 1, &mut ctx)?;
        r.finish("tree")?;
        Ok(node)
    }
}

pub(crate) struct DecodeCtx {
    nodes: usize,
    ids: HashSet<String>,
    /// Standalone trees enforce id uniqueness at decode (`malformed`).
    /// Diff subtrees defer it to atomic apply, where a duplicate in the
    /// *resulting* tree is `diff_conflict` (F2 §5.3).
    enforce_unique_ids: bool,
}

impl DecodeCtx {
    pub fn new(enforce_unique_ids: bool) -> Self {
        DecodeCtx {
            nodes: 0,
            ids: HashSet::new(),
            enforce_unique_ids,
        }
    }
}

pub(crate) fn decode_node(r: &mut Reader, depth: usize, ctx: &mut DecodeCtx) -> Result<Node> {
    if depth > MAX_TREE_DEPTH {
        return Err(Error::too_large(format!(
            "tree depth over {MAX_TREE_DEPTH}"
        )));
    }
    ctx.nodes += 1;
    if ctx.nodes > MAX_TREE_NODES {
        return Err(Error::too_large(format!(
            "tree node count over {MAX_TREE_NODES}"
        )));
    }
    let tag_id = r.varint()?;
    let tag = match tag_id {
        0..=254 => Tag::Id(tag_id as u8),
        255 => {
            let name = r.identifier(MAX_TAG_NAME_BYTES, "tag name")?;
            if name.is_empty() {
                return Err(Error::malformed("escape tag name must be non-empty"));
            }
            if KNOWN_TAGS.contains(&name.as_str()) {
                return Err(Error::malformed(format!(
                    "escape tag name '{name}' is a known tag; use its numeric id"
                )));
            }
            Tag::Named(name)
        }
        other => {
            return Err(Error::malformed(format!(
                "tag id {other} is outside the registry (0..=255)"
            )))
        }
    };
    let id = r.identifier(MAX_NODE_ID_BYTES, "node id")?;
    if ctx.enforce_unique_ids && !id.is_empty() && !ctx.ids.insert(id.clone()) {
        return Err(Error::malformed(format!("duplicate node id '{id}'")));
    }
    let prop_count = r.count(MAX_PROPS_PER_NODE, "props")?;
    let mut props = BTreeMap::new();
    let mut prev_key: Option<String> = None;
    for _ in 0..prop_count {
        let key = r.identifier(crate::wire::MAX_PROP_KEY_BYTES, "prop key")?;
        if let Some(prev) = &prev_key {
            if key.as_str() <= prev.as_str() {
                return Err(Error::malformed(
                    "prop keys must be strictly ascending (unsorted or duplicate)",
                ));
            }
        }
        let value = Value::decode_from(r, 0)?;
        prev_key = Some(key.clone());
        props.insert(key, value);
    }
    // Text slot: typed value, but only string (4) or null (0) is valid.
    let text = match Value::decode_from(r, 0)? {
        Value::Null => None,
        Value::Str(s) => Some(s),
        _ => return Err(Error::malformed("node text must be string or null")),
    };
    let child_count = r.count(MAX_CHILDREN_PER_NODE, "children")?;
    // Each child node needs at least 5 bytes; reject impossible counts
    // before looping, and never pre-allocate the claimed count blindly.
    if child_count > r.remaining() / 5 {
        return Err(Error::malformed("children count overruns payload"));
    }
    let mut children = Vec::with_capacity(child_count.min(r.remaining()));
    for _ in 0..child_count {
        children.push(decode_node(r, depth + 1, ctx)?);
    }
    Ok(Node {
        tag,
        id,
        props,
        text,
        children,
    })
}

/// Validate a constructed tree against F2 §2-§4 (limits, id uniqueness,
/// canonical forms, value validity). Iterative, so a pathologically
/// deep constructed tree is rejected, not a stack overflow.
pub fn validate_tree(root: &Node) -> Result<()> {
    let mut ids: HashSet<&str> = HashSet::new();
    let mut nodes = 0usize;
    let mut stack: Vec<(&Node, usize)> = vec![(root, 1)];
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_TREE_DEPTH {
            return Err(Error::too_large(format!(
                "tree depth over {MAX_TREE_DEPTH}"
            )));
        }
        nodes += 1;
        if nodes > MAX_TREE_NODES {
            return Err(Error::too_large(format!(
                "tree node count over {MAX_TREE_NODES}"
            )));
        }
        node.tag.validate()?;
        check_identifier_capped(&node.id, MAX_NODE_ID_BYTES, "node id")?;
        if !node.id.is_empty() && !ids.insert(node.id.as_str()) {
            return Err(Error::malformed(format!("duplicate node id '{}'", node.id)));
        }
        if node.props.len() > MAX_PROPS_PER_NODE {
            return Err(Error::too_large(format!(
                "props count {} over cap {MAX_PROPS_PER_NODE}",
                node.props.len()
            )));
        }
        for (key, value) in &node.props {
            check_identifier_capped(key, crate::wire::MAX_PROP_KEY_BYTES, "prop key")?;
            validate_value(value, 0)?;
        }
        if let Some(text) = &node.text {
            if text.len() > MAX_STRING_BYTES {
                return Err(Error::too_large(format!(
                    "node text is {} bytes, cap is {MAX_STRING_BYTES}",
                    text.len()
                )));
            }
        }
        if node.children.len() > MAX_CHILDREN_PER_NODE {
            return Err(Error::too_large(format!(
                "children count {} over cap {MAX_CHILDREN_PER_NODE}",
                node.children.len()
            )));
        }
        for child in &node.children {
            stack.push((child, depth + 1));
        }
    }
    Ok(())
}

pub(crate) fn validate_value(value: &Value, list_depth: usize) -> Result<()> {
    match value {
        Value::Float(f) if !f.is_finite() => {
            Err(Error::malformed("NaN/Inf float is not encodable in v1"))
        }
        Value::Str(s) if s.len() > MAX_STRING_BYTES => Err(Error::too_large(format!(
            "string value is {} bytes, cap is {MAX_STRING_BYTES}",
            s.len()
        ))),
        Value::List(items) => {
            if list_depth + 1 > crate::wire::MAX_VALUE_DEPTH {
                return Err(Error::too_large("value nesting depth over 64"));
            }
            if items.len() > crate::wire::MAX_LIST_COUNT {
                return Err(Error::too_large("list count over cap 10000"));
            }
            for item in items {
                validate_value(item, list_depth + 1)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
