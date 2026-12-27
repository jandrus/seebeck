//! `seebeck-node doctor | head -1`: the reader may be gone before everything is printed.

use std::process::{Command, Output, Stdio};

fn node(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_seebeck-node"));
    command.args(args).stdin(Stdio::null());
    command
}

/// Runs the command with a stdout that nobody reads any more.
fn unread(command: &mut Command) -> Output {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    command
        .stdout(writer)
        .stderr(Stdio::piped())
        .output()
        .unwrap()
}

#[test]
fn a_closed_pipe_changes_neither_the_exit_code_nor_stderr() {
    for args in [
        &["doctor"][..],
        &["doctor", "--json"],
        &["snapshot"],
        &["snapshot", "--json"],
        &["schema"],
    ] {
        // Whether `doctor` finds fault depends on the machine that runs the test.
        let read = node(args).output().unwrap();
        assert!(!read.stdout.is_empty(), "{args:?} prints something");
        let unread = unread(&mut node(args));
        assert_eq!(unread.status.code(), read.status.code(), "{args:?}");
        let stderr = String::from_utf8_lossy(&unread.stderr);
        assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
    }
}

#[test]
fn setup_finishes_when_nobody_reads_what_it_says() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("node.toml");
    let path = config.to_str().unwrap();
    let out = unread(&mut node(&["setup", "--config", path, "--interval", "7"]));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let saved = std::fs::read_to_string(&config).unwrap();
    assert!(saved.contains("poll_interval_sec = 7"), "{saved}");
}
