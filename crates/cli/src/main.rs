//! Thin binary wrapper around `putty_cli::run` — handy for real end-to-end
//! use. The shipped `putty-rs.exe` comes from the app crate, which starts
//! the GUI on a bare invocation and delegates subcommands to this library.

use std::ffi::OsString;
use std::io::Write;

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let code = if putty_cli::is_cli_invocation(&args) {
        putty_cli::run(&args, &mut out, &mut err)
    } else {
        let _ = writeln!(
            err,
            "putty-rs GUI is not running — start it with `putty-rs` or `putty-rs open <profile>` \
             (this binary only carries the CLI; use a subcommand, e.g. `putty-cli help`)"
        );
        putty_cli::exit::NOT_RUNNING
    };
    std::process::exit(code);
}
