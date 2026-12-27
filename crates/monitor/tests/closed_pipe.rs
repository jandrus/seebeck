//! `seebeck schema | head -1`: the reader may be gone before everything is printed.

use std::path::Path;
use std::process::{Command, Output, Stdio};

/// A command that finds no monitor and keeps its files in `dir`.
fn seebeck(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_seebeck"));
    command
        .args(args)
        .arg("--config")
        .arg(dir.join("monitor.toml"))
        .arg("--db")
        .arg(dir.join("monitor.db"))
        .arg("--socket")
        .arg(dir.join("monitor.sock"))
        .stdin(Stdio::null());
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
    let dir = tempfile::tempdir().unwrap();
    let setup = seebeck(dir.path(), &["setup", "--non-interactive"])
        .env("SEEBECK_ADMIN_PASSWORD", "a long enough password")
        .output()
        .unwrap();
    assert!(setup.status.success(), "{setup:?}");

    for (args, code) in [
        (&["schema"][..], 0),
        (&["skill", "print"], 0),
        (&["users", "list"], 0),
        (&["users", "list", "--json"], 0),
        // Without a monitor. The exit code is what Nagios goes by.
        (&["check", "--nagios-exit-codes"], 3),
        (&["status", "--json"], 1),
    ] {
        let read = seebeck(dir.path(), args).output().unwrap();
        assert!(!read.stdout.is_empty(), "{args:?} prints something");
        assert_eq!(read.status.code(), Some(code), "{args:?}: {read:?}");
        let unread = unread(&mut seebeck(dir.path(), args));
        let stderr = String::from_utf8_lossy(&unread.stderr);
        assert_eq!(unread.status.code(), Some(code), "{args:?}: {stderr}");
        assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
    }
}
