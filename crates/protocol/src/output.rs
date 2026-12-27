//! What both programs print for people and scripts.

use std::fmt::Arguments;
use std::io::{self, ErrorKind, Write};

/// Prints a line on stdout. Use it instead of `println!`, which panics when the reader has
/// gone away, as in `seebeck-node doctor | head -1`.
#[macro_export]
macro_rules! say {
    ($($text:tt)*) => {
        $crate::print_text(format_args!("{}\n", format_args!($($text)*)))
    };
}

/// Prints on stdout. That nobody reads it any more is no error: the command still finishes
/// its work, and its exit code says how that went.
pub fn print_text(text: Arguments<'_>) {
    if let Err(e) = io::stdout().write_fmt(text)
        && e.kind() != ErrorKind::BrokenPipe
    {
        panic!("failed printing to stdout: {e}");
    }
}
