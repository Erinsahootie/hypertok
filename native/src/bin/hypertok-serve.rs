// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//! Serve one HyperTok page over plain TCP (loopback only).
//! Mirrors `hypertok.py serve <page.htok> <page.tok> [port]`.

use std::env;
use std::fs;
use std::io::Write;
use std::process::ExitCode;

use hypertok_core::session::{serve, Site};

const USAGE: &str = "usage: hypertok-serve <page.htok> <page.tok> [port]";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.len() < 2 || args.len() > 3 {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let port: u16 = match args.get(2) {
        None => 7788,
        Some(raw) => match raw.parse() {
            Ok(port) => port,
            Err(_) => {
                eprintln!("error: bad port {raw:?}");
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        },
    };
    let markup = match fs::read_to_string(&args[0]) {
        Ok(src) => src,
        Err(err) => {
            eprintln!("error: cannot read {}: {err}", args[0]);
            return ExitCode::FAILURE;
        }
    };
    let script = match fs::read_to_string(&args[1]) {
        Ok(src) => src,
        Err(err) => {
            eprintln!("error: cannot read {}: {err}", args[1]);
            return ExitCode::FAILURE;
        }
    };
    let site = match Site::load(&markup, &script) {
        Ok(site) => site,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    eprintln!("warning: plain TCP, no TLS — loopback/trusted networks only");
    println!("serving on 127.0.0.1:{port} (Ctrl-C to stop)");
    let _ = std::io::stdout().flush();
    match serve(
        site,
        "127.0.0.1",
        port,
        Some(&|bound| {
            println!("ready {bound}");
            let _ = std::io::stdout().flush();
        }),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
