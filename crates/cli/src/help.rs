//! Usage text.

use std::io::Write;

/// The compact overview of every command.
pub const USAGE: &str = "\
turtle-tty — control a running Turtle TTY GUI, or run headless local sessions

Control the GUI (requires a running Turtle TTY window):
  ping                       show the GUI's version and pid
  sessions [--json]          list open windows
  open <profile> [--cols C --rows R]
                             open a profile in a new window
  capture <session> [--scrollback N] [--last-command] [--json] [--no-trim]
                             read the screen as text (or cells with --json)
  send <session> (--text \"...\" | --file PATH) [--keys \"ctrl+c,enter\"]
        [--key K]... [--enter]
                             type into a session
  wait <session> <regex> [--absent] [--timeout <secs>] [--scrollback N]
                             poll until the screen matches (default 10 s)
  resize <session> --cols C --rows R
  close <session>
  quit                       tell the GUI to exit

Configuration (writes %APPDATA%\\turtle-tty\\config.toml, notifies a running GUI):
  theme [list | show NAME | current | set NAME | import FILE | install FILE]
  profile [list | add --name N [--kind local|command] [--shell S] [--command CMD]
           [--theme NAME]
         | show N | set N KEY=VALUE | remove N | rename OLD NEW | default N]
  config [path | show | get KEY | set KEY VALUE | validate]

Headless (no GUI needed):
  run <profile> [--command CMD] [--send TEXT] [--keys K] [--wait REGEX]
      [--timeout SECS] [--cols C --rows R] [--scrollback N] [--last-command]
      [--json] [--cells] [--settle MS]
      [--no-enter]
                             open, drive, capture and close a session
  img PATH [--width N]        Emit inline PNG/JPEG (width in cells)
  bench parse                 VT parser throughput

  help [command]              this text, or help for one command

Sessions are addressed by id, exact title or profile name.
Exit codes: 0 ok, 1 usage, 2 not found, 3 GUI not running, 4 timeout, 5 other.
Key strokes: \"enter\", \"tab\", \"ctrl+c\", \"shift+enter\", single characters
(\"a\", \"?\"), f1..f12; a literal + is written plus. See `turtle-tty help send`.";

/// Prints the overview.
pub fn print_help(out: &mut dyn Write) {
    let _ = writeln!(out, "{USAGE}");
}

/// Prints help for one command (unknown topics fall back to the overview).
pub fn print_topic(out: &mut dyn Write, topic: &str) {
    let text = match topic {
        "ping" => "usage: turtle-tty ping [--json]\n\nReports the running GUI's version and pid. Exit 3 when it is not running.",
        "sessions" => {
            "usage: turtle-tty sessions [--json]\n\nLists the open windows: id, title, kind, host, size, state.\n--json prints the raw IPC response instead."
        }
        "open" => {
            "usage: turtle-tty open <profile> [--cols C --rows R] [--json]\n\nOpens `profile` (a name from config.toml) in a new window and prints the new session."
        }
        "capture" => {
            "usage: turtle-tty capture <session> [--scrollback N] [--last-command] [--json] [--no-trim]\n\nPrints the screen. --scrollback N prepends up to N history lines;\n--last-command cuts at the most recent shell-integration output mark\n(OSC 133); --no-trim keeps trailing blank rows; --json prints per-cell\ndata (ch, fg, bg, attrs) instead of text."
        }
        "send" => {
            "usage: turtle-tty send <session> (--text \"...\" | --file PATH)\n        [--keys \"ctrl+c,enter\"] [--key K]... [--enter]\n\n`--text` is typed literally (newline becomes Enter); `--keys` is a\ncomma-separated list of strokes; `--key` repeats; `--enter` appends Enter.\nKey names: enter tab esc escape backspace space up down left right home end\npageup pagedown insert delete f1..f12 plus; modifiers ctrl shift alt."
        }
        "wait" => {
            "usage: turtle-tty wait <session> <regex> [--absent] [--timeout <secs>] [--scrollback N]\n\nPolls the capture text (regex) until it matches, or with --absent until it\nstops matching. On timeout the last capture is printed and the exit code\nis 4."
        }
        "resize" => "usage: turtle-tty resize <session> --cols C --rows R",
        "close" => "usage: turtle-tty close <session>",
        "quit" => "usage: turtle-tty quit\n\nAsks the running GUI to exit (the IPC server and token file go with it).",
        "theme" => {
            "usage: turtle-tty theme [list | show NAME | current | set NAME | import FILE | install FILE]\n\nlist      all installed theme names (the configured one marked *)\nshow      a theme as turtle-tty TOML\ncurrent   the configured theme\nset       set general.theme (and tell a running GUI)\nimport    read a .toml / .json (Windows Terminal) / .colorscheme (Konsole)\n          file and install it into the user's theme directory\ninstall   like import, for a turtle-tty TOML file"
        }
        "profile" => {
            "usage: turtle-tty profile [list | add --name N [--kind local|command] [--shell S] [--command CMD] [--theme NAME] | show N | set N KEY=VALUE | remove N | rename OLD NEW | default N]\nset keys: kind shell cwd command theme font_family font_size encoding env"
        }
        "config" => {
            "usage: turtle-tty config [path | show | get KEY | set KEY VALUE | validate]\n\npath      the config.toml location\nshow      the file's content (defaults when missing)\nget KEY   a value by dotted key (theme, font_size, \n          profiles.<name>.shell)\nset KEY V sets a [general] key (turtle-tty profile set changes profiles)\nvalidate  checks the configuration and reports problems"
        }
        "run" => {
            "usage: turtle-tty run <profile> [--command CMD] [--send TEXT] [--keys K]\n        [--wait REGEX] [--timeout SECS] [--cols C --rows R] [--scrollback N]\n        [--last-command] [--json] [--cells] [--settle MS]\n        [--no-enter]\n\nOpens a local or command profile without a GUI, sends input,\nwaits for a regex (or --settle milliseconds), prints the capture and\ncloses.\n\n  --command CMD    types CMD and presses Enter\n  --send TEXT      types TEXT and presses Enter (the same; use either)\n  --no-enter       do not press Enter after --command/--send (e.g. to\n                   answer a password prompt in a separate run step)\n  --keys K         comma-separated key strokes (no automatic Enter)\n  --wait REGEX     poll until REGEX matches the OUTPUT — the echoed input\n                   line(s) are excluded, so `--send \"echo hello\" --wait hello`\n                   waits for the printed hello, not the typed command\n  --json           print a compact {session, cols, rows, cursor, exit, text}\n                   document instead of the raw capture text\n  --cells          print the full per-cell grid JSON (overrides --json)"
        }
        "img" => "usage: turtle-tty img PATH [--width N]\n\nEmit a PNG or JPEG as an inline image. Width is measured in terminal cells.",
        "bench" => "usage: turtle-tty bench parse\n\nFeeds generated streams through the VT emulator and prints MB/s.",
        _ => USAGE,
    };
    let _ = writeln!(out, "{text}");
}
