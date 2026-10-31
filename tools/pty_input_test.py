#!/usr/bin/env python3
"""End-to-end input test: runs the emulator in a pseudo-terminal, acts as the
terminal (optionally answering the kitty keyboard query), sends key sequences,
and reads back the `pad:` field of the status line.
Usage: pty_input_test.py ROM"""
import os, pty, re, select, struct, sys, time, fcntl, termios

ROM = sys.argv[1]
BIN = "./target/release/nes-halfblock"
PAD = re.compile(r"input: ([^|]+?) \| pad: (.*?)\s*\|")

class Term:
    def __init__(self, args, kitty_answer):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.execv(BIN, [BIN, ROM, "--volume", "0", *args])  # real audio stream, silent
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", 61, 220, 0, 0))
        self.buf = b""; self.kitty_answer = kitty_answer; self.answered = 0
    def pump(self, secs):
        end = time.time() + secs
        while time.time() < end:
            r, _, _ = select.select([self.fd], [], [], 0.005)
            if r:
                try: self.buf += os.read(self.fd, 1 << 20)
                except OSError: return
            # Answer each DA1 query (the graphics probe's and crossterm's), plus
            # the kitty keyboard query that precedes crossterm's.
            while self.kitty_answer and self.buf.count(b"\x1b[c") > self.answered:
                kbd = self.buf.split(b"\x1b[c")[self.answered].endswith(b"\x1b[?u")
                os.write(self.fd, (b"\x1b[?0u" if kbd else b"") + b"\x1b[?62;22c"); self.answered += 1
    def send(self, b): os.write(self.fd, b)
    def status(self):
        m = PAD.findall(self.buf[-20000:].decode("utf-8", "replace"))
        return m[-1] if m else (None, None)
    def pad(self, settle=0.08):
        self.pump(settle); return self.status()[1]
    def finish(self):
        self.pump(0.3); _, st = os.waitpid(self.pid, 0); return os.waitstatus_to_exitcode(st)

fails = 0
def check(name, got, want):
    global fails
    ok = got == want; fails += not ok
    print(f"  [{'ok' if ok else 'FAIL'}] {name}: {got!r}" + ("" if ok else f" (want {want!r})"))

print("== kitty: terminal answers CSI ? u ==")
t = Term([], kitty_answer=True); t.pump(1.0)
check("backend", t.status()[0], "kitty")
check("pushed flags 1|2|8", b"\x1b[>11u" in t.buf, True)
check("idle", t.pad(), "-")
t.send(b"\x1b[1;1:1C"); check("right press", t.pad(), "→")
t.pump(1.0); check("right still held after 1s, no repeats", t.pad(), "→")
t.send(b"\x1b[120u"); check("+ x press (A)", t.pad(), "→ A")
t.send(b"\x1b[100u"); t.send(b"\x1b[1;1:3C"); check("d press, right release -> still right", t.pad(), "→ A")
t.send(b"\x1b[100;1:3u"); check("d release", t.pad(), "A")
t.send(b"\x1b[120;1:3u"); check("x release", t.pad(), "-")
t.send(b"\x1b[57441u"); check("left shift press (Select)", t.pad(), "Sel")
t.send(b"\x1b[57441;2:3u"); check("left shift release", t.pad(), "-")
t.send(b"\x1b[1;1:1C"); t.pad(); t.send(b"\x1b[O"); check("focus lost clears held", t.pad(), "-")
t.send(b"\x1b[113u"); code = t.finish()
check("exit code", code, 0); check("popped flags on exit", b"\x1b[<1u" in t.buf, True)

print("== legacy: terminal ignores the query ==")
t = Term([], kitty_answer=False); t.pump(3.5)  # graphics probe 1s + keyboard query 2s timeouts
label = t.status()[0]; print("  backend:", label)
check("backend is legacy", (label or "").startswith("legacy"), True)
init_ms, rep_ms = map(int, re.findall(r"(\d+)/(\d+)ms", label)[0])
t.send(b"\x1b[C"); check("tap right", t.pad(0.05), "→")
t.pump(init_ms / 1000 - 0.15); check(f"tap still held at ~{init_ms-100}ms", t.pad(0.0), "→")
t.pump(0.3); check("tap released after initial window", t.pad(0.0), "-")
# Hold: press, OS delay 375ms, then repeats every 30ms for ~1s
t.send(b"\x1b[C"); t.pump(0.375); held_ok = True
for _ in range(33):
    t.send(b"\x1b[C"); t.pump(0.03); held_ok &= t.status()[1] == "→"
check("held through auto-repeat", held_ok, True)
t.pump(rep_ms / 1000 + 0.1); check("released after repeats stop", t.pad(0.0), "-")
t.send(b"q"); check("exit code", t.finish(), 0)

print("== --input legacy: no kitty query sent ==")
t = Term(["--input", "legacy"], kitty_answer=True); t.pump(0.8)
check("no query", b"\x1b[?u" in t.buf, False); check("backend", (t.status()[0] or "")[:6], "legacy")
t.send(b"q"); check("exit code", t.finish(), 0)
print("FAILURES:", fails); sys.exit(1 if fails else 0)
