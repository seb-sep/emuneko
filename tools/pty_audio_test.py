#!/usr/bin/env python3
"""Live audio test: runs the emulator in a pseudo-terminal and samples the
status line's audio field (`audio 48k q=NNms`) and emu fps over time.
Usage: pty_audio_test.py ROM [SECONDS] [-- extra emulator args]

Defaults to `--volume 0` (real output stream and audio-driven pacing, but
silent) so long runs don't play sound; pass `--volume 1` to hear it."""
import os, pty, re, select, struct, sys, time, fcntl, termios, statistics

BIN = "./target/release/emuneko"
STATUS = re.compile(r"\| (audio (\S+) q=\s*(\d+)ms(?: xrun=(\d+))?|muted|no audio|audio lost) \|\s+([\d.]+) emu fps")

argv = sys.argv[1:]
extra = argv[argv.index("--") + 1:] if "--" in argv else []
argv = argv[: argv.index("--")] if "--" in argv else argv
ROM = argv[0]
import tempfile; os.environ["XDG_CONFIG_HOME"] = tempfile.mkdtemp()  # ignore any real config
SECS = float(argv[1]) if len(argv) > 1 else 10.0
if not any(a.startswith("--volume") or a == "--mute" for a in extra):
    extra = ["--volume", "0", *extra]

pid, fd = pty.fork()
if pid == 0:
    os.execv(BIN, [BIN, ROM, *extra])
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 61, 240, 0, 0))
buf = b""
answered = 0

def pump(secs):
    global buf, answered
    end = time.time() + secs
    while time.time() < end:
        r, _, _ = select.select([fd], [], [], 0.005)
        if r:
            try: buf += os.read(fd, 1 << 20)
            except OSError: return
        # Startup probe: claim the kitty keyboard protocol, ignore graphics (-> half-block).
        if buf.count(b"\x1b[c") > answered:
            os.write(fd, b"\x1b[?0u\x1b[?62;22c"); answered += 1

def last():
    m = STATUS.findall(buf[-30000:].decode("utf-8", "replace"))
    return m[-1] if m else None

fails = 0
def check(name, ok, info=""):
    global fails
    fails += not ok
    print(f"  [{'ok' if ok else 'FAIL'}] {name}" + (f": {info}" if info else ""))

pump(1.5)  # warm up past the initial fill
st = last()
print("status:", st and st[0])
audio = bool(st and st[0].startswith("audio "))
samples = []  # (t, q_ms, fps, xruns)
t0 = time.time()
while time.time() - t0 < SECS:
    pump(0.25)
    s = last()
    if s:
        q = int(s[2]) if s[2] else None
        samples.append((time.time() - t0, q, float(s[4]), int(s[3] or 0)))
fps = [s[2] for s in samples]
print(f"fps: min {min(fps):.1f} mean {statistics.mean(fps):.2f} max {max(fps):.1f} ({len(fps)} samples over {SECS:.0f}s)")
check("emu fps ~60", 58.5 <= statistics.mean(fps) <= 61.5 and min(fps) >= 55)
if audio:
    qs = [s[1] for s in samples]
    half = len(qs) // 2
    a, b = statistics.mean(qs[:half]), statistics.mean(qs[half:])
    print(f"queue ms: min {min(qs)} max {max(qs)} mean {statistics.mean(qs):.1f} | first half {a:.1f} second half {b:.1f} | xruns {samples[-1][3]}")
    check("queue stays in band", min(qs) >= 10 and max(qs) <= 60)
    check("queue doesn't drift", abs(a - b) < 5, f"{b - a:+.1f} ms")
    # Pause: callback plays silence and the queue must stay put.
    os.write(fd, b"\x1b[112u"); pump(0.4); q1 = last(); pump(0.6); q2 = last()
    check("paused: queue frozen", q1 and q2 and q1[2] == q2[2], f"{q1 and q1[2]} -> {q2 and q2[2]} ms")
    os.write(fd, b"\x1b[112u"); pump(1.2); s = last()
    check("unpaused: fps back", s and float(s[4]) > 55, s and s[4])
    x0 = int(s[3] or 0) if s else 0
    os.write(fd, b"\x1b[114u"); pump(0.8); s = last()
    check("after reset: queue back near target", s and s[2] and 10 <= int(s[2]) <= 60, s and s[0])
    check("reset gap not counted as xrun", s and int(s[3] or 0) == x0, f"{x0} -> {s and s[3]}")
    check("no xruns in steady state", samples[-1][3] == 0, str(samples[-1][3]))

os.write(fd, b"\x1b[113u"); pump(0.3)
_, st = os.waitpid(pid, 0)
check("exit code 0", os.waitstatus_to_exitcode(st) == 0)
print("FAILURES:", fails); sys.exit(1 if fails else 0)
