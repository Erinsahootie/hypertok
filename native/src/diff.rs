// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//
// Diffs: spec/F2-tree-diffs.md §5. Op names are strings in v1 (numeric
// op codes are RFC R-F2-1). Apply is atomic: validate on a copy, commit
// by swapping; a failed diff leaves the old tree byte-identical.

use crate::error::{Error, Result};
use crate::tree::{decode_node, validate_tree, DecodeCtx, Node};
use crate::value::Value;
use crate::wire::{
    check_identifier, check_identifier_capped, encode_string, encode_varint, Reader,
    MAX_CHILDREN_PER_NODE, MAX_DIFF_OPS, MAX_NODE_ID_BYTES, MAX_PROP_KEY_BYTES,
};

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    SetText {
        id: String,
        text: Option<String>,
    },
    /// Set one prop. Setting null sets null — v1 has no prop deletion,
    /// and null must never be treated as deletion (F2 §5.1).
    SetProp {
        id: String,
        key: String,
        value: Value,
    },
    ReplaceChildren {
        id: String,
        children: Vec<Node>,
    },
    ReplaceRoot {
        node: Node,
    },
}

impl Op {
    pub fn name(&self) -> &'static str {
        match self {
            Op::SetText { .. } => "set_text",
            Op::SetProp { .. } => "set_prop",
            Op::ReplaceChildren { .. } => "replace_children",
            Op::ReplaceRoot { .. } => "replace_root",
        }
    }
    pub fn target_id(&self) -> &str {
        match self {
            Op::SetText { id, .. } | Op::SetProp { id, .. } | Op::ReplaceChildren { id, .. } => id,
            Op::ReplaceRoot { .. } => "",
        }
    }
}

/// Encode a DIFF payload (F2 §5.1). Validates op shapes and subtrees;
/// refuses rather than emitting non-canonical bytes.
pub fn encode_diff(ops: &[Op]) -> Result<Vec<u8>> {
    if ops.len() > MAX_DIFF_OPS {
        return Err(Error::too_large(format!(
            "diff op count {} over cap {MAX_DIFF_OPS}",
            ops.len()
        )));
    }
    let mut out = Vec::new();
    encode_varint(ops.len() as u64, &mut out);
    for op in ops {
        encode_string(op.name(), &mut out);
        match op {
            Op::SetText { id, text } => {
                check_target(id)?;
                encode_string(id, &mut out);
                match text {
                    None => out.push(0),
                    Some(t) => Value::Str(t.clone()).encode_into(&mut out, 0)?,
                }
            }
            Op::SetProp { id, key, value } => {
                check_target(id)?;
                if key.len() > MAX_PROP_KEY_BYTES {
                    return Err(Error::malformed("set_prop key over 64 bytes"));
                }
                check_identifier(key, "set_prop key")?;
                encode_string(id, &mut out);
                Value::List(vec![Value::Str(key.clone()), value.clone()])
                    .encode_into(&mut out, 0)?;
            }
            Op::ReplaceChildren { id, children } => {
                check_target(id)?;
                if children.len() > MAX_CHILDREN_PER_NODE {
                    return Err(Error::too_large(format!(
                        "replace_children count {} over cap {MAX_CHILDREN_PER_NODE}",
                        children.len()
                    )));
                }
                encode_string(id, &mut out);
                encode_varint(children.len() as u64, &mut out);
                for child in children {
                    // Each subtree must itself be a valid tree; id
                    // uniqueness against the *resulting* tree is
                    // apply's job (diff_conflict), not the encoder's.
                    validate_tree(child)?;
                    child.encode_into(&mut out);
                }
            }
            Op::ReplaceRoot { node } => {
                encode_string("", &mut out);
                validate_tree(node)?;
                node.encode_into(&mut out);
            }
        }
    }
    Ok(out)
}

fn check_target(id: &str) -> Result<()> {
    if id.is_empty() {
        return Err(Error::malformed("diff target id must be non-empty"));
    }
    check_identifier_capped(id, MAX_NODE_ID_BYTES, "diff target id")
}

/// Decode a DIFF payload exactly. Grammar/canonical/limit violations
/// are `malformed`/`too_large` (stream-fatal); an unknown op name is
/// `diff_conflict` (F2 §5.4: reject whole diff, keep old tree, resync).
/// Target resolution and resulting-tree invariants are checked by
/// [`apply_diff`], not here.
pub fn decode_diff(buf: &[u8]) -> Result<Vec<Op>> {
    let mut r = Reader::new(buf);
    let count = r.count(MAX_DIFF_OPS, "diff ops")?;
    let mut ops = Vec::with_capacity(count.min(r.remaining()));
    for _ in 0..count {
        let name = r.string()?;
        match name.as_str() {
            "set_text" | "set_prop" | "replace_children" | "replace_root" => {}
            other => {
                return Err(Error::DiffConflict(format!(
                    "unknown diff op '{other}'; resync via GET"
                )))
            }
        }
        let target = r.identifier(MAX_NODE_ID_BYTES, "diff target id")?;
        let op = match name.as_str() {
            "set_text" => {
                check_target(&target)?;
                let text = match Value::decode_from(&mut r, 0)? {
                    Value::Null => None,
                    Value::Str(s) => Some(s),
                    _ => return Err(Error::malformed("set_text payload must be string or null")),
                };
                Op::SetText { id: target, text }
            }
            "set_prop" => {
                check_target(&target)?;
                let payload = Value::decode_from(&mut r, 0)?;
                let Value::List(items) = payload else {
                    return Err(Error::malformed(
                        "set_prop payload must be a list of exactly [key, value]",
                    ));
                };
                if items.len() != 2 {
                    return Err(Error::malformed(
                        "set_prop payload must be a list of exactly [key, value]",
                    ));
                }
                let mut items = items.into_iter();
                let key = match items.next() {
                    Some(Value::Str(k)) if k.len() <= MAX_PROP_KEY_BYTES => {
                        check_identifier(&k, "set_prop key")?;
                        k
                    }
                    _ => {
                        return Err(Error::malformed(
                            "set_prop key must be an identifier string of at most 64 bytes",
                        ))
                    }
                };
                let value = items.next().unwrap_or(Value::Null);
                Op::SetProp {
                    id: target,
                    key,
                    value,
                }
            }
            "replace_children" => {
                check_target(&target)?;
                let n = r.count(MAX_CHILDREN_PER_NODE, "replace_children")?;
                if n > r.remaining() / 5 {
                    return Err(Error::malformed("replace_children count overruns payload"));
                }
                // One context for the forest: node-count limit applies
                // across it; duplicate ids defer to apply (diff_conflict).
                let mut ctx = DecodeCtx::new(false);
                let mut children = Vec::with_capacity(n.min(r.remaining()));
                for _ in 0..n {
                    children.push(decode_node(&mut r, 1, &mut ctx)?);
                }
                Op::ReplaceChildren {
                    id: target,
                    children,
                }
            }
            _ => {
                // replace_root
                if !target.is_empty() {
                    return Err(Error::malformed("replace_root target id must be empty"));
                }
                let mut ctx = DecodeCtx::new(false);
                let node = decode_node(&mut r, 1, &mut ctx)?;
                Op::ReplaceRoot { node }
            }
        };
        ops.push(op);
    }
    r.finish("diff")?;
    Ok(ops)
}

/// Apply a diff atomically (F2 §5.3): work on a copy, validate after
/// every op, and return the new tree only if the whole diff applies.
/// On error the caller's tree is untouched. Unknown target is
/// `unknown_node`; a resulting tree that violates id uniqueness or
/// limits is `diff_conflict`. Both are semantic: resync via GET.
pub fn apply_diff(tree: &Node, ops: &[Op]) -> Result<Node> {
    // A base tree that is itself invalid can never be diffed against.
    validate_tree(tree)
        .map_err(|e| Error::DiffConflict(format!("base tree is invalid: {}", e.detail())))?;
    let mut work = tree.clone();
    for op in ops {
        match op {
            Op::ReplaceRoot { node } => {
                work = node.clone();
            }
            Op::SetText { id, text } => {
                let node = work
                    .find_mut(id)
                    .ok_or_else(|| Error::UnknownNode(format!("no node with id '{id}'")))?;
                node.text = text.clone();
            }
            Op::SetProp { id, key, value } => {
                let node = work
                    .find_mut(id)
                    .ok_or_else(|| Error::UnknownNode(format!("no node with id '{id}'")))?;
                node.props.insert(key.clone(), value.clone());
            }
            Op::ReplaceChildren { id, children } => {
                let node = work
                    .find_mut(id)
                    .ok_or_else(|| Error::UnknownNode(format!("no node with id '{id}'")))?;
                node.children = children.clone();
            }
        }
        // Every intermediate tree must obey the invariants, so a later
        // op never addresses an ambiguous (duplicate-id) tree.
        validate_tree(&work).map_err(|e| {
            Error::DiffConflict(format!(
                "diff result violates tree invariants: {}",
                e.detail()
            ))
        })?;
    }
    Ok(work)
}

/// In-place variant: `*tree` is swapped only on success.
pub fn apply_diff_in_place(tree: &mut Node, ops: &[Op]) -> Result<()> {
    let next = apply_diff(tree, ops)?;
    *tree = next;
    Ok(())
}

/// Compute a diff from `old` to `new` (server side). Prefers the
/// smallest sufficient ops (`set_text`/`set_prop` over
/// `replace_children` over `replace_root`, F2 §5.1) and self-checks:
/// if the computed ops do not apply to exactly `new` (e.g. a node moved
/// between parents, transiently duplicating its id), falls back to
/// `replace_root`, which is always correct. Diff equivalence
/// `apply(old, diff(old, new)) == new` therefore holds for any valid
/// `new` tree.
pub fn diff_trees(old: &Node, new: &Node) -> Vec<Op> {
    if old == new {
        return Vec::new();
    }
    let mut ops = Vec::new();
    let ok = walk(old, new, &mut ops);
    if !ok {
        return vec![Op::ReplaceRoot { node: new.clone() }];
    }
    match apply_diff(old, &ops) {
        Ok(result) if result == *new => ops,
        _ => vec![Op::ReplaceRoot { node: new.clone() }],
    }
}

/// Returns false when this subtree cannot be expressed with ops
/// addressable from here (caller falls back to replace_children/root).
fn walk(old: &Node, new: &Node, ops: &mut Vec<Op>) -> bool {
    if old.tag != new.tag || old.id != new.id {
        return false;
    }
    if old.text != new.text {
        if new.id.is_empty() {
            return false;
        }
        ops.push(Op::SetText {
            id: new.id.clone(),
            text: new.text.clone(),
        });
    }
    // No remove_prop op in v1: a removed prop needs a bigger hammer.
    if old.props.keys().any(|k| !new.props.contains_key(k)) {
        return false;
    }
    for (key, value) in &new.props {
        if old.props.get(key) != Some(value) {
            if new.id.is_empty() {
                return false;
            }
            ops.push(Op::SetProp {
                id: new.id.clone(),
                key: key.clone(),
                value: value.clone(),
            });
        }
    }
    if old.children.len() != new.children.len() {
        if new.id.is_empty() {
            return false;
        }
        ops.push(Op::ReplaceChildren {
            id: new.id.clone(),
            children: new.children.clone(),
        });
        return true;
    }
    let snapshot = ops.len();
    for (o, n) in old.children.iter().zip(new.children.iter()) {
        if !walk(o, n, ops) {
            ops.truncate(snapshot);
            if new.id.is_empty() {
                return false;
            }
            ops.push(Op::ReplaceChildren {
                id: new.id.clone(),
                children: new.children.clone(),
            });
            return true;
        }
    }
    true
}
