// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//! Headless HyperTok client over plain TCP: open a page, print the
//! tree, run clicks, print the tree after each click and the total
//! wire bytes. `--input k=v` sets a field (value `true`/`false`
//! becomes a bool for checkboxes, anything else is a string) and may
//! be interleaved with click ids.

use std::env;
use std::process::ExitCode;

use hypertok_core::session::{render_text, Client};
use hypertok_core::Value;

const USAGE: &str = "usage: hypertok-client <host> <port> [click_id ...] [--input k=v ...]";

enum Action {
    Input(String, Value),
    Click(String),
}

fn parse_input(raw: &str) -> Option<Action> {
    let (key, value) = raw.split_once('=')?;
    if key.is_empty() {
        return None;
    }
    let value = match value {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        other => Value::Str(other.to_owned()),
    };
    Some(Action::Input(key.to_owned(), value))
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.len() < 2 {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let host = args[0].clone();
    let port: u16 = match args[1].parse() {
        Ok(port) => port,
        Err(_) => {
            eprintln!("error: bad port {:?}", args[1]);
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let mut actions = Vec::new();
    let mut rest = args[2..].iter();
    while let Some(arg) = rest.next() {
        if arg == "--input" {
            match rest.next().and_then(|raw| parse_input(raw)) {
                Some(action) => actions.push(action),
                None => {
                    eprintln!("error: --input needs k=v");
                    eprintln!("{USAGE}");
                    return ExitCode::from(2);
                }
            }
        } else if let Some(raw) = arg.strip_prefix("--input=") {
            match parse_input(raw) {
                Some(action) => actions.push(action),
                None => {
                    eprintln!("error: --input needs k=v");
                    eprintln!("{USAGE}");
                    return ExitCode::from(2);
                }
            }
        } else if arg.starts_with("--") || arg.is_empty() {
            eprintln!("error: unknown argument {arg:?}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        } else {
            actions.push(Action::Click(arg.clone()));
        }
    }

    eprintln!("warning: plain TCP, no TLS — loopback/trusted networks only");
    let mut client = match Client::connect(&host, port) {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let outcome = run(&mut client, &actions);
    println!("wire bytes: {}", client.wire_bytes);
    client.close();
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(
    client: &mut Client,
    actions: &[Action],
) -> Result<(), hypertok_core::session::SessionError> {
    let tree = client.open()?.clone();
    for line in render_text(&tree) {
        println!("{line}");
    }
    for action in actions {
        match action {
            Action::Input(key, value) => {
                client.inputs.insert(key.clone(), value.clone());
            }
            Action::Click(node_id) => {
                client.click(node_id)?;
                println!("\nafter click #{node_id}:");
                let tree = client.tree.as_ref().expect("tree after open");
                for line in render_text(tree) {
                    println!("{line}");
                }
            }
        }
    }
    Ok(())
}
