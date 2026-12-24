// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//
// Error registry: spec/F1-wire.md §5. Numeric codes are canonical ids.

use std::fmt;

/// What happens to the connection after this error (F1 §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionFate {
    /// Stream-fatal: sender may send one ERROR, then both sides close.
    Close,
    /// Semantic: connection stays open, session state unchanged.
    StayOpen,
}

/// A HyperTok protocol error. Every decoder failure is one of these;
/// decoders never panic on malformed input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Code 1: version byte != 1. Stream-fatal.
    VersionMismatch(u8),
    /// Code 2: allocated type in the wrong role (`close: false`, semantic)
    /// or unallocated type 17..=127 (`close: true`, version skew).
    UnsupportedFrame { frame_type: u8, close: bool },
    /// Code 3: canonical/grammar violation, trailing bytes, bad magic.
    Malformed(String),
    /// Code 4: a hard limit (F1 §7 / F2 §2) was exceeded.
    TooLarge(String),
    /// Code 13: EVENT handler not declared (including the empty handler).
    HandlerUnknown(String),
    /// Code 16: diff targets a node id not in the tree.
    UnknownNode(String),
    /// Code 17: diff cannot apply atomically (incl. unknown op, F2 §5.4).
    DiffConflict(String),
    /// Any other registered code, e.g. parsed from an ERROR frame whose
    /// prefix names a code this layer does not itself raise.
    Coded { code: u8, detail: String },
}

impl Error {
    pub fn malformed(detail: impl Into<String>) -> Self {
        Error::Malformed(detail.into())
    }
    pub fn too_large(detail: impl Into<String>) -> Self {
        Error::TooLarge(detail.into())
    }

    /// Canonical numeric code (F1 §5.1).
    pub fn code(&self) -> u8 {
        match self {
            Error::VersionMismatch(_) => 1,
            Error::UnsupportedFrame { .. } => 2,
            Error::Malformed(_) => 3,
            Error::TooLarge(_) => 4,
            Error::HandlerUnknown(_) => 13,
            Error::UnknownNode(_) => 16,
            Error::DiffConflict(_) => 17,
            Error::Coded { code, .. } => *code,
        }
    }

    /// Canonical name (F1 §5.1), as used in the ERROR payload prefix.
    pub fn name(&self) -> &'static str {
        error_name(self.code()).unwrap_or("internal")
    }

    pub fn detail(&self) -> String {
        match self {
            Error::VersionMismatch(v) => format!("unsupported wire version {v}"),
            Error::UnsupportedFrame { frame_type, .. } => {
                format!("frame type {frame_type} not valid here")
            }
            Error::Malformed(d)
            | Error::TooLarge(d)
            | Error::HandlerUnknown(d)
            | Error::UnknownNode(d)
            | Error::DiffConflict(d)
            | Error::Coded { detail: d, .. } => d.clone(),
        }
    }

    /// Connection fate per F1 §5.2.
    pub fn connection_fate(&self) -> ConnectionFate {
        match self {
            Error::VersionMismatch(_) | Error::Malformed(_) | Error::TooLarge(_) => {
                ConnectionFate::Close
            }
            Error::UnsupportedFrame { close, .. } => {
                if *close {
                    ConnectionFate::Close
                } else {
                    ConnectionFate::StayOpen
                }
            }
            Error::HandlerUnknown(_) | Error::UnknownNode(_) | Error::DiffConflict(_) => {
                ConnectionFate::StayOpen
            }
            // Stream-fatal codes from the registry: bad_signature (10),
            // tls_key_mismatch (11). Everything else semantic.
            Error::Coded { code, .. } => match code {
                1 | 3 | 4 | 10 | 11 => ConnectionFate::Close,
                _ => ConnectionFate::StayOpen,
            },
        }
    }

    pub fn is_stream_fatal(&self) -> bool {
        self.connection_fate() == ConnectionFate::Close
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name(), self.detail())
    }
}
impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Registered error names for codes 0..=20 (F1 §5.1). `None` outside.
pub fn error_name(code: u8) -> Option<&'static str> {
    Some(match code {
        0 => "ok",
        1 => "version_mismatch",
        2 => "unsupported_frame",
        3 => "malformed",
        4 => "too_large",
        5 => "unknown_name",
        6 => "name_expired",
        7 => "name_revoked",
        8 => "age_proof_required",
        9 => "age_proof_invalid",
        10 => "bad_signature",
        11 => "tls_key_mismatch",
        12 => "capability_denied",
        13 => "handler_unknown",
        14 => "rate_limited",
        15 => "internal",
        16 => "unknown_node",
        17 => "diff_conflict",
        18 => "namespace_violation",
        19 => "not_found",
        20 => "timeout",
        _ => return None,
    })
}

/// Reverse of [`error_name`]. Code 0 (`ok`) is never an error, so it
/// deliberately does not resolve here (F1 §5.1/§5.2).
pub fn error_code(name: &str) -> Option<u8> {
    (1..=20).find(|&c| error_name(c) == Some(name))
}
