#!/usr/bin/env python3
"""Launch Codex with direct PNG previews in a Turtle TTY SSH session."""
import fcntl
import os
import re
import select
import signal
import struct
import subprocess
import sys
import termios
import time
import tty


def probe():
    # Query a one-pixel PNG. DA1 marks the end of replies even on terminals
    # that ignore graphics. Leave already queued input for Codex.
    query = (b"\x1b[>q\x1b[16t\x1b_Ga=q,t=d,i=31,f=100;"
             b"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC"
             b"\x1b\\\x1b[c")
    if select.select([0], [], [], 0)[0]:
        return None
    saved = termios.tcgetattr(0)
    reply = b""
    try:
        tty.setraw(0, termios.TCSANOW)
        os.write(1, query)
        end = time.monotonic() + 0.4
        while len(reply) < 1024 and not re.search(rb"\x1b\[\?[0-9;]+c", reply):
            left = end - time.monotonic()
            if left <= 0 or not select.select([0], [], [], left)[0]:
                break
            part = os.read(0, 1024)
            if not part:
                break
            reply += part
    finally:
        termios.tcsetattr(0, termios.TCSANOW, saved)
    if b"\x1bP>|turtle-tty " not in reply or b"\x1b_Gi=31;OK\x1b\\" not in reply:
        return None
    cell = re.search(rb"\x1b\[6;(\d{1,3});(\d{1,3})t", reply)
    if cell:
        height, width = map(int, cell.groups())
        if width and height:
            return width, height
    return None


def winsize():
    return struct.unpack("4H", fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8)))


def run_sized(argv, cell, original):
    # Windows OpenSSH sends 640x480 again on entering the alternate screen
    # and each window resize. Only correct those placeholder pixel fields.
    # The foreground process group (including Codex) receives SIGWINCH.
    def resize(*_):
        try:
            rows, cols, px, py = winsize()
            width, height = cols * cell[0], rows * cell[1]
            if ((px, py) == original and (width, height) != original
                    and 0 < width <= 65535 and 0 < height <= 65535):
                fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("4H", rows, cols, width, height))
        except OSError:
            pass  # The controlling terminal may have gone away.

    signal.signal(signal.SIGWINCH, resize)
    resize()
    try:
        with subprocess.Popen(argv) as child:
            while True:
                try:
                    return child.wait()
                except KeyboardInterrupt:
                    # Ctrl+C goes to the foreground group. Let Codex handle it.
                    continue
    finally:
        signal.signal(signal.SIGWINCH, signal.SIG_DFL)
        try:
            rows, cols, px, py = winsize()
            if (px, py) == (cols * cell[0], rows * cell[1]):
                fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("4H", rows, cols, *original))
        except OSError:
            pass


def main():
    argv = ["codex", *sys.argv[1:]]
    env = os.environ
    if (os.isatty(0) and os.isatty(1) and env.get("SSH_TTY")
            and not any(env.get(k) for k in ("TMUX", "STY", "ZELLIJ", "TERM_PROGRAM"))
            and not env.get("TERM", "").startswith(("screen", "tmux", "dumb"))
            and (len(argv) == 1 or argv[1] in ("resume", "fork", "--resume"))):
        try:
            cell = probe()
            original = winsize()[2:]
        except (OSError, termios.error):
            cell = None
        if cell:
            # Codex 0.180 selects the inline transport by name over SSH.
            # Keep TERM unchanged so the server can use its existing terminfo.
            env["TERM_PROGRAM"] = "turtle-tty+kitty"
            if original in ((640, 480), (0, 0)):
                return run_sized(argv, cell, original)
    os.execvp("codex", argv)


if __name__ == "__main__":
    sys.exit(main())
