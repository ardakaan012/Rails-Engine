//! The `rail-run` program: `rail_run::run` with no Rust plugins. See the
//! library for the command line.
#![forbid(unsafe_code)]
// Exported games (release builds) open without a console window on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    rail_run::run(|_| {});
}
