#!/usr/bin/env python3
"""Launch Codex with PNG previews over SSH, directly or in tmux."""
import errno
import fcntl
import os
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import termios
import time
import tty


def write_all(fd, data):
    while data:
        data = data[os.write(fd, data):]


def passthrough(data):
    return b"\x1bPtmux;" + data.replace(b"\x1b", b"\x1b\x1b") + b"\x1b\\"


def probe(tmux=False):
    # Query a one-pixel PNG. DA1 marks the end of replies even on terminals
    # that ignore graphics. Leave already queued input for Codex.
    query = (b"\x1b[>q\x1b_Ga=q,t=d,i=31,f=100;"
             b"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC"
             b"\x1b\\\x1b[16t")
    # tmux consumes DA1 replies. Put the cell size last as our end marker.
    query = passthrough(query) if tmux else query + b"\x1b[c"
    version = b"\x1bP>|turtle-tty "
    accepted = b"\x1b_Gi=31;OK\x1b\\"
    cell_size = rb"\x1b\[6;(\d{1,3});(\d{1,3})t"
    if select.select([0], [], [], 0)[0]:
        return None
    saved = termios.tcgetattr(0)
    reply = b""
    try:
        tty.setraw(0, termios.TCSANOW)
        write_all(1, query)
        end = time.monotonic() + 0.4
        while len(reply) < 1024:
            left = end - time.monotonic()
            if left <= 0 or not select.select([0], [], [], left)[0]:
                break
            part = os.read(0, 1024)
            if not part:
                break
            reply += part
            if tmux:
                # Other attached clients can answer the size query first.
                # Drain nearby replies so they don't appear in the composer.
                if version in reply and re.search(cell_size, reply.split(version, 1)[1]):
                    end = min(end, time.monotonic() + 0.04)
            elif re.search(rb"\x1b\[\?[0-9;]+c", reply):
                break
    finally:
        termios.tcsetattr(0, termios.TCSANOW, saved)
    if version not in reply or accepted not in reply:
        return None
    cell = re.search(cell_size, reply.split(version, 1)[1])
    if cell:
        height, width = map(int, cell.groups())
        if width and height:
            return width, height
    return None


def winsize():
    return struct.unpack("4H", fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8)))


def pane_geometry(pane, probing=False):
    # A passthrough command uses client coordinates, including a top status bar.
    fmt = ("#{pane_left} #{pane_top} #{pane_width} #{pane_height} "
           "#{status} #{status-position} #{window_active} #{pane_in_mode} "
           "#{window_zoomed_flag} #{pane_active} #{session_attached} "
           "#{pane_tty} #{allow-passthrough}")
    try:
        info = subprocess.check_output(
            ["tmux", "display-message", "-p", "-t", pane, fmt],
            stderr=subprocess.DEVNULL, timeout=0.3)
        (left, top, width, height, status, pos, active, mode, zoom, focus,
         clients, device, *policy) = info.split()
        # Replies go to the focused pane. Don't query from a background pane.
        if (active != b"1" or mode != b"0" or clients == b"0"
                or (focus != b"1" and (probing or zoom == b"1"))
                or device != os.fsencode(os.ttyname(0))
                or policy in ([b"0"], [b"off"])):
            return None
        lines = {b"on": b"1", b"off": b"0"}.get(status, status)
        offset = int(lines) if pos == b"top" else 0
        return int(left), int(top) + offset, int(width), int(height)
    except (OSError, ValueError, subprocess.SubprocessError):
        return None


# Codex sends MoveTo, a quiet direct PNG (possibly in many APCs), then
# RestorePosition. tmux buffers the text separately and can repaint the
# sidebar *after* passing through an image. Upload now, place after the frame.
MOVE = re.compile(rb"\x1b\[(\d{1,5});(\d{1,5})H\Z")
IMAGE = re.compile(rb"a=T,t=d,f=100,c=(\d{1,4}),r=(\d{1,4}),q=2,"
                   rb"i=(\d{1,5}),m=([01]),C=1;[A-Za-z0-9+/=]{1,4096}")
PLACE = re.compile(rb"a=p,i=(\d{1,5}),c=(\d{1,4}),r=(\d{1,4}),C=1,q=2;")
DELETE = re.compile(rb"a=d,d=([iI]),i=(\d{1,5}),q=2;")
CHUNK = re.compile(rb"m=([01]),q=2;[A-Za-z0-9+/=]{1,4096}")


def graphics(packet):
    return passthrough(b"\x1b_G" + packet + b"\x1b\\")


class TmuxImages:
    def __init__(self, pane):
        self.pane = pane
        # The same Codex IDs can occur in several panes on one screen.
        self.base = (int(pane[1:]) & 0xffff) << 16
        self.partial = b""
        self.tail = b""
        self.upload = None
        self.pending = {}
        self.deadline = None

    def packet(self, data):
        chunk = CHUNK.fullmatch(data)
        if chunk and self.upload:
            if chunk[1] == b"0":
                number, area = self.upload
                self.pending[number] = area
                self.upload = None
            return graphics(data)
        self.upload = None
        delete = DELETE.fullmatch(data)
        if delete:
            if not 0 < int(delete[2]) <= 0xffff:
                return b""
            number = self.base + int(delete[2])
            self.pending.pop(number, None)
            return graphics(b"a=d,d=%s,i=%d,q=2;" % (delete[1], number))
        move = MOVE.search(self.tail)
        image = IMAGE.fullmatch(data)
        place = PLACE.fullmatch(data)
        if not move or not (image or place):
            return b""
        row, col = map(int, move.groups())
        if image:
            width, height, ident, more = map(int, image.groups())
        else:
            ident, width, height = map(int, place.groups())
            more = 0
        if not 0 < ident <= 0xffff or not width or not height:
            return b""
        number = self.base + ident
        area = (row, col, width, height)
        if more:
            self.pending.pop(number, None)
            self.upload = number, area
        else:
            self.pending[number] = area
        if image:
            return graphics(b"a=t,t=d,f=100,q=2,i=%d,m=%d;" % (number, more)
                            + data.split(b";", 1)[1])
        return b""

    def feed(self, data):
        # PTY reads can split either delimiter or the preceding cursor move.
        data = self.partial + data
        self.partial = b""
        out = bytearray()
        start = 0
        while True:
            index = data.find(b"\x1b_G", start)
            if index < 0:
                if data.endswith(b"\x1b_"):
                    self.partial = b"\x1b_"
                elif data.endswith(b"\x1b"):
                    self.partial = b"\x1b"
                text = data[start:len(data) - len(self.partial)]
                self.tail = (self.tail + text)[-20:]
                out.extend(text)
                break
            text = data[start:index]
            self.tail = (self.tail + text)[-20:]
            out.extend(text)
            end = data.find(b"\x1b\\", index + 3)
            if end < 0:
                if len(data) - index <= 4400:
                    self.partial = data[index:]
                else:
                    self.upload = None
                break
            out.extend(self.packet(data[index + 3:end]))
            start = end + 2
        if self.pending and (self.deadline is None or b"\x1b_G" in data):
            self.deadline = time.monotonic() + 0.06
        elif not self.pending:
            self.deadline = None
        return out

    def draw(self):
        self.deadline = None
        pending, self.pending = self.pending, {}
        geometry = pane_geometry(self.pane)
        if not geometry:
            return
        left, top, cols, rows = geometry
        for number, (y, x, w, h) in pending.items():
            if x > 0 and y > 0 and x + w <= cols + 1 and y + h <= rows + 1:
                place = (b"\x1b7\x1b[%d;%dH\x1b_Ga=p,i=%d,c=%d,r=%d,C=1,q=2;\x1b\\\x1b8"
                         % (top + y, left + x, number, w, h))
                write_all(1, passthrough(place))


def relay(master, images):
    while True:
        timeout = None
        if images.deadline is not None:
            timeout = images.deadline - time.monotonic()
            if timeout <= 0:
                images.draw()
                continue
        if not select.select([master], [], [], timeout)[0]:
            continue
        try:
            buf = os.read(master, 65536)
        except OSError as exc:
            if exc.errno != errno.EIO:
                raise
            break  # Linux PTY with the last writer closed.
        if not buf:
            break
        write_all(1, images.feed(buf))
    if images.partial in (b"\x1b", b"\x1b_"):
        write_all(1, images.partial)


def run_tmux(argv, pane):
    # Keep the original controlling terminal and stdin for keyboard input,
    # signals, /dev/tty and job control. Only stdout needs to be filtered.
    master, slave = pty.openpty()
    tty.setraw(slave)

    # Codex 0.180 only sends virtual placements under tmux. Ask for its
    # direct PNG stream, keeping TERM for the pane's terminfo.
    env = dict(os.environ, TERM_PROGRAM="turtle-tty+kitty")
    del env["TMUX"], env["TMUX_PANE"]
    images = TmuxImages(pane)
    saved = termios.tcgetattr(0)
    try:
        fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack("4H", *winsize()))
        child = subprocess.Popen(argv, stdout=slave, env=env)
        os.close(slave)
        slave = None
        while True:
            try:
                relay(master, images)
                return child.wait()
            except KeyboardInterrupt:
                continue
    finally:
        if slave is not None:
            os.close(slave)
        os.close(master)
        termios.tcsetattr(0, termios.TCSANOW, saved)


def run_sized(argv, cell, original, pane=None):
    # Windows OpenSSH sends 640x480 again on entering the alternate screen
    # and each window resize. Older tmux reports zeros on /dev/tty.
    # The foreground process group (including Codex) receives SIGWINCH.
    if original not in ((640, 480), (0, 0)):
        if pane:
            return run_tmux(argv, pane)
        os.execvp("codex", argv)

    def resize(*_):
        try:
            rows, cols, px, py = winsize()
            width, height = cols * cell[0], rows * cell[1]
            if ((px, py) == original and (width, height) != original
                    and 0 < width <= 65535 and 0 < height <= 65535):
                fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("4H", rows, cols, width, height))
        except OSError:
            pass  # The controlling terminal may have gone away.

    previous = signal.signal(signal.SIGWINCH, resize)
    resize()
    try:
        if pane:
            return run_tmux(argv, pane)
        with subprocess.Popen(argv) as child:
            while True:
                try:
                    return child.wait()
                except KeyboardInterrupt:
                    # Ctrl+C goes to the foreground group. Let Codex handle it.
                    continue
    finally:
        signal.signal(signal.SIGWINCH, previous)
        try:
            rows, cols, px, py = winsize()
            if (px, py) == (cols * cell[0], rows * cell[1]):
                fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("4H", rows, cols, *original))
        except OSError:
            pass


def main():
    argv = ["codex", *sys.argv[1:]]
    env = os.environ
    pane = env.get("TMUX_PANE", "")
    tmux = bool(env.get("TMUX") and re.fullmatch(r"%[0-9]{1,10}", pane))
    direct = (env.get("SSH_TTY") and not env.get("TERM_PROGRAM")
              and not env.get("TMUX") and not pane
              and not env.get("TERM", "").startswith(("screen", "tmux")))
    if (os.isatty(0) and os.isatty(1) and (tmux or direct)
            and not any(env.get(k) for k in ("STY", "ZELLIJ"))
            and not env.get("TERM", "").startswith("dumb")
            and (len(argv) == 1 or argv[1] not in
                 ("exec", "e", "review", "login", "logout", "mcp", "mcp-server",
                  "app-server", "completion", "sandbox", "debug", "apply", "cloud",
                  "features", "help", "--help", "-h", "--version", "-V"))):
        try:
            cell = probe(tmux) if not tmux or pane_geometry(pane, probing=True) else None
            original = winsize()[2:]
        except (OSError, termios.error):
            cell = None
        if cell:
            if tmux:
                return run_sized(argv, cell, original, pane)
            # Codex 0.180 selects the inline transport by name over SSH.
            # Keep TERM unchanged so the server can use its existing terminfo.
            env["TERM_PROGRAM"] = "turtle-tty+kitty"
            return run_sized(argv, cell, original)
    os.execvp("codex", argv)


if __name__ == "__main__":
    sys.exit(main())
