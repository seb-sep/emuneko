#!/usr/bin/env python3
"""End-to-end input test: runs the emulator in a pseudo-terminal, acts as the
terminal (answering the startup probe's kitty keyboard query, or not), sends
kitty key sequences, and reads back the `pad:` field of the status line.
Usage: pty_input_test.py ROM"""
import os, pty, re, select, struct, sys, tempfile, time, fcntl, termios

ROM = sys.argv[1]
# Ignore any real ~/.emuneko/config.toml.
CFG_DIR = tempfile.mkdtemp(); os.environ["HOME"] = CFG_DIR
BIN = "./target/release/emuneko"
PAD = re.compile(r"input: ([^|]+?) \| pad: (.*?)\s*\|")

class Term:
    """kbd: answer `CSI ? u`. da1: answer the DA1 sentinel at all."""
    def __init__(self, args, kbd=True, da1=True):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.execv(BIN, [BIN, ROM, "--volume", "0", *args])  # real audio stream, silent
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", 61, 220, 0, 0))
        self.buf = b""; self.kbd = kbd; self.da1 = da1; self.answered = 0
    def pump(self, secs):
        end = time.time() + secs
        while time.time() < end:
            r, _, _ = select.select([self.fd], [], [], 0.005)
            if r:
                try: self.buf += os.read(self.fd, 1 << 20)
                except OSError: return
            # One probe: [graphics queries] CSI ? u, then DA1. Answer in order.
            while self.da1 and self.buf.count(b"\x1b[c") > self.answered:
                asked = self.buf.split(b"\x1b[c")[self.answered].endswith(b"\x1b[?u")
                os.write(self.fd, (b"\x1b[?0u" if asked and self.kbd else b"") + b"\x1b[?62;22c")
                self.answered += 1
    def send(self, b): os.write(self.fd, b)
    def text(self, since=0): return self.buf[since:].decode("utf-8", "replace")
    def status(self):
        m = PAD.findall(self.text(max(0, len(self.buf) - 20000)))
        return m[-1] if m else (None, None)
    def pad(self, settle=0.08):
        self.pump(settle); return self.status()[1]
    def finish(self, secs=0.3):
        end = time.time() + 5
        while time.time() < end:
            self.pump(secs)
            pid, st = os.waitpid(self.pid, os.WNOHANG)
            if pid: return os.waitstatus_to_exitcode(st)
        os.kill(self.pid, 9); os.waitpid(self.pid, 0); return "hung"

fails = 0
def check(name, got, want):
    global fails
    ok = got == want; fails += not ok
    print(f"  [{'ok' if ok else 'FAIL'}] {name}: {got!r}" + ("" if ok else f" (want {want!r})"))

print("== kitty keyboard protocol ==")
t = Term([]); t.pump(1.0)
check("backend", t.status()[0], "kitty")
check("one probe: CSI ? u right before DA1", t.buf.count(b"\x1b[?u\x1b[c"), 1)
check("pushed flags 1|2|4|8", b"\x1b[>15u" in t.buf, True)
check("idle", t.pad(), "-")
t.send(b"\x1b[1;1:1C"); check("right press", t.pad(), "→")
t.pump(1.0); check("right still held after 1s, no repeats", t.pad(), "→")
t.send(b"\x1b[120u"); check("+ x press (A)", t.pad(), "→ A")
t.send(b"\x1b[100u"); t.send(b"\x1b[1;1:3C"); check("d press, right release -> still right", t.pad(), "→ A")
t.send(b"\x1b[100;2:3u"); check("d release with shift held", t.pad(), "A")
t.send(b"\x1b[120;1:3u"); check("x release", t.pad(), "-")
t.send(b"\x1b[57441;2u"); check("left shift press (Select)", t.pad(), "Sel")
t.send(b"\x1b[57441;1:3u"); check("left shift release", t.pad(), "-")
# AZERTY: the US "w" key types 'z', the US "z" key types 'w'. Bindings follow position.
t.send(b"\x1b[122::119u"); check("AZERTY 'z' on the W key -> Up", t.pad(), "↑")
t.send(b"\x1b[122::119;1:3u"); t.send(b"\x1b[119::122u"); check("AZERTY 'w' on the Z key -> B", t.pad(), "B")
t.send(b"\x1b[119::122;1:3u"); check("released", t.pad(), "-")
# Press + release in one write: still reaches the game for a frame.
mark = len(t.buf); t.send(b"\x1b[106u\x1b[106;1:3u"); t.pump(0.15)
check("tap within one frame seen", "pad: B " in t.text(mark), True); check("then released", t.pad(), "-")
t.send(b"\x1b[1;1:1C"); t.pad(); t.send(b"\x1b[O"); check("focus lost clears held", t.pad(), "-")
t.send(b"\x1b[112u"); t.pump(0.2); check("p pauses", "PAUSED" in t.text(len(t.buf) - 2000), True)
t.send(b"\x1b[112;1:3u\x1b[112u"); t.pump(0.2); check("p unpauses", "PAUSED" in t.text(len(t.buf) - 2000), False)
t.send(b"\x1b[113u"); code = t.finish()
check("exit code", code, 0); check("popped flags on exit", b"\x1b[<u" in t.buf, True)
check("left alt screen", t.buf.rfind(b"\x1b[?1049l") > t.buf.rfind(b"\x1b[<u"), True)

print("== config file remaps keys ==")
cfg = os.path.join(CFG_DIR, "remap.toml")
open(cfg, "w").write('[bind.nes]\na = "m"\nup = ["i", "ArrowUp"]\n[commands]\nquit = "o"\n')
t = Term(["--config", cfg]); t.pump(1.0)
t.send(b"\x1b[109u"); check("m -> A", t.pad(), "A")
t.send(b"\x1b[109;1:3u\x1b[120u"); check("x no longer A", t.pad(), "-")
t.send(b"\x1b[120;1:3u\x1b[105u"); check("i -> Up", t.pad(), "↑")
t.send(b"\x1b[105;1:3u\x1b[119u"); check("w no longer Up (up overridden)", t.pad(), "-")
t.send(b"\x1b[119;1:3u\x1b[113u"); t.pump(0.3); check("q no longer quits", os.waitpid(t.pid, os.WNOHANG)[0], 0)
t.send(b"\x1b[113;1:3u\x1b[111u"); check("o quits", t.finish(), 0)

print("== config default path ==")
os.makedirs(os.path.join(CFG_DIR, ".emuneko"))
open(os.path.join(CFG_DIR, ".emuneko", "config.toml"), "w").write('[bind.nes]\nb = "n"\n')
t = Term([]); t.pump(1.0)
t.send(b"\x1b[110u"); check("n -> B via ~/.emuneko/config.toml", t.pad(), "B")
t.send(b"\x1b[110;1:3u\x1b[113u"); check("exit code", t.finish(), 0)
os.remove(os.path.join(CFG_DIR, ".emuneko", "config.toml"))

print("== bad config fails before touching the screen ==")
open(cfg, "w").write('[bind.nes]\njump = "x"\n')
t = Term(["--config", cfg]); code = t.finish()
check("exit code", code, 1); check("names the button and line", "line 2" in t.text() and "unknown variant `jump`, expected one of `up`" in t.text(), True)
check("never entered the alt screen", b"\x1b[?1049h" in t.buf, False)
open(cfg, "w").write('[commands]\nreset = "m"\n[bind.nes]\na = "m"\n')
t = Term(["--config", cfg]); code = t.finish()
check("duplicate key: exit code", code, 1)
check("duplicate key: says where", "`m` is bound to both commands.reset (line 2) and bind.nes.a (line 4)" in t.text(), True)
check("never entered the alt screen", b"\x1b[?1049h" in t.buf, False)
open(cfg, "w").write('[graphics]\n\nrenderer = "fancy"\n')
t = Term(["--config", cfg]); code = t.finish()
check("bad graphics value: exit code", code, 1)
check("bad graphics value: says where", "line 3" in t.text() and "unknown variant `fancy`, expected one of `auto`, `halfblock`, `kitty`" in t.text(), True)
check("never entered the alt screen", b"\x1b[?1049h" in t.buf, False)

print("== ctrl+c quits ==")
t = Term([]); t.pump(0.8); t.send(b"\x1b[99;5u"); check("exit code", t.finish(), 0)

print("== terminal without the kitty keyboard protocol (answers DA1 only) ==")
t = Term([], kbd=False); code = t.finish()
check("exit code", code, 1)
check("explains why", "kitty keyboard protocol" in t.text(), True)
check("never entered the alt screen", b"\x1b[?1049h" in t.buf, False)

print("== terminal answers nothing ==")
t0 = time.time(); t = Term([], da1=False); code = t.finish()
check("exit code", code, 1); check("gave up after the probe timeout", time.time() - t0 < 3.0, True)
check("explains why", "no reply to any query" in t.text(), True)

print("FAILURES:", fails); sys.exit(1 if fails else 0)
