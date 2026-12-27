//! Thin binary wrapper around `turtle_tty_cli::run` — handy for real end-to-end
//! use. The shipped `turtle-tty.exe` comes from the app crate, which starts
//! the GUI on a bare invocation and delegates subcommands to this library.

use std::ffi::OsString;
use std::io::Write;

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let code = if turtle_tty_cli::is_cli_invocation(&args) {
        turtle_tty_cli::run(&args, &mut out, &mut err)
    } else {
        let _ = writeln!(
            err,
            "Turtle TTY GUI is not running — start it with `turtle-tty` or `turtle-tty open <profile>` \
             (this binary only carries the CLI; use a subcommand, e.g. `turtle-tty-cli help`)"
        );
        turtle_tty_cli::exit::NOT_RUNNING
    };
    std::process::exit(code);
}
