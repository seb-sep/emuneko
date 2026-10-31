#!/usr/bin/env python3
"""End-to-end test of the kitty graphics renderer: runs the emulator in a
pseudo-terminal and plays the terminal. It answers the graphics query (a=q),
`CSI 16 t`, the kitty keyboard query and DA1, reads shm frames like kitty does
(open, check size, unlink), reassembles direct (chunked base64+zlib) frames,
and checks escape structure, skipping, resize, cleanup and shm hygiene.
Usage: pty_kitty_test.py ROM"""
import base64, mmap, os, pty, re, select, signal, struct, sys, time, zlib, fcntl, termios
import _posixshmem

ROM = sys.argv[1]
import tempfile; os.environ["XDG_CONFIG_HOME"] = tempfile.mkdtemp()  # ignore any real config
BIN = "./target/release/emuneko"
STATUS = re.compile(r"input: ([^|]+?) \| pad: .*?\| +([\d.]+) MB/s \| +(\d+) B/frame \| (kitty/\w+ \d+x \d+x\d+[^|]*|halfblock[^|]*)\|")
COLS, ROWS = 220, 61


def shm_exists(name):
    try:
        fd = _posixshmem.shm_open(name, os.O_RDONLY, 0o600)
    except FileNotFoundError:
        return False
    os.close(fd)
    return True


class Term:
    """gfx: 'kitty' (supports graphics + shm), 'noshm' (graphics, shm fails),
    'none' (only answers DA1), 'silent' (answers nothing)."""

    def __init__(self, args, gfx="kitty", kbd=True, px=True, consume=True):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.execv(BIN, [BIN, ROM, "--volume", "0", *args])  # real audio stream, silent
        self.set_size(COLS, ROWS, px)
        self.gfx, self.kbd, self.consume = gfx, kbd, consume
        self.buf = b""; self.pos = 0; self.pending = []
        self.apcs = []          # (offset, keys dict, payload bytes)
        self.frames = []        # dicts for transmitted frames
        self.shm_names = set()  # every shm name we were told about
        self.queries = []       # (keys, payload)
        self.chunking = None    # in-progress direct frame
        self.errors = []
        self.cell = (10, 20) if px else (8, 16)
        self.asked_16t = False

    def set_size(self, cols, rows, px=True):
        cw, ch = (10, 20) if px else (0, 0)
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, cols * cw, rows * ch))

    def reply(self, b):
        os.write(self.fd, b)

    # ---- output parsing, playing kitty ----
    def on_apc(self, off, body):
        if not body.startswith(b"G"):
            return
        ctrl, _, payload = body[1:].partition(b";")
        keys = dict(kv.split("=", 1) for kv in ctrl.decode().split(",") if kv)
        self.apcs.append((off, keys, payload))
        a = keys.get("a", "t")
        if a == "q":
            self.queries.append((keys, payload))
            if self.gfx in ("kitty", "noshm"):
                ok = "OK"
                if keys.get("t") == "s":
                    ok = self.read_shm(payload, 3) if self.gfx == "kitty" else "EBADF:Failed to read image file"
                self.pending.append(f"\x1b_Gi={keys['i']};{ok}\x1b\\".encode())
            return
        if self.chunking is not None:  # continuation chunk
            fr = self.chunking
            if set(keys) - {"m", "q"}:
                self.errors.append(f"continuation chunk has extra keys {keys}")
            fr["chunks"].append(len(payload)); fr["b64"] += payload
            if keys.get("m") == "1" and len(payload) % 4:
                self.errors.append("non-final chunk not a multiple of 4")
            if keys.get("m", "0") == "0":
                self.finish_direct(fr); self.chunking = None
            return
        if a in ("T", "t"):
            fr = dict(off=off, keys=keys, chunks=[len(payload)], b64=payload)
            self.frames.append(fr)
            if keys.get("t") == "s":
                need = int(keys["s"]) * int(keys["v"]) * 3
                fr["ok"] = self.read_shm(payload, need) == "OK" if self.consume else None
                self.shm_names.add(base64.b64decode(payload).decode())
            elif keys.get("m") == "1":
                if len(payload) % 4:
                    self.errors.append("first chunk not a multiple of 4")
                self.chunking = fr
            else:
                self.finish_direct(fr)

    def finish_direct(self, fr):
        if any(c > 4096 for c in fr["chunks"]):
            self.errors.append(f"chunk > 4096: {max(fr['chunks'])}")
        data = base64.b64decode(fr["b64"])
        if fr["keys"].get("o") == "z":
            data = zlib.decompress(data)
        need = int(fr["keys"]["s"]) * int(fr["keys"]["v"]) * 3
        fr["ok"] = len(data) == need
        fr["b64"] = b""

    def read_shm(self, payload, need):
        name = base64.b64decode(payload).decode()
        try:
            fd = _posixshmem.shm_open(name, os.O_RDONLY, 0o600)
        except OSError:
            return "EBADF:Failed to read image file"
        try:
            size = os.fstat(fd).st_size
            if size < need:
                return "EBADF:Failed to read image file"
            with mmap.mmap(fd, need, prot=mmap.PROT_READ) as m:
                m[:need]
        finally:
            os.close(fd)
            _posixshmem.shm_unlink(name)  # kitty unlinks after reading
        return "OK"

    def parse(self):
        b = self.buf
        while True:
            i = b.find(b"\x1b", self.pos)
            if i < 0 or i + 1 >= len(b):
                self.pos = len(b) if i < 0 else i
                return
            if b[i + 1:i + 2] == b"_":
                j = b.find(b"\x1b\\", i + 2)
                if j < 0:
                    self.pos = i; return
                self.on_apc(i, b[i + 2:j]); self.pos = j + 2; continue
            if b.startswith(b"\x1b[16t", i):
                self.asked_16t = True
                if self.gfx in ("kitty", "noshm", "none"):
                    self.pending.append(b"\x1b[6;%d;%dt" % (self.cell[1], self.cell[0]))
            elif b.startswith(b"\x1b[?u", i):
                if self.kbd:
                    self.pending.append(b"\x1b[?0u")
            elif b.startswith(b"\x1b[c", i):
                if self.gfx != "silent":
                    self.reply(b"".join(self.pending) + b"\x1b[?62;22c")
                self.pending = []
            elif len(b) - i < 6:
                self.pos = i; return  # maybe incomplete
            self.pos = i + 1

    def pump(self, secs):
        end = time.time() + secs
        while time.time() < end:
            r, _, _ = select.select([self.fd], [], [], 0.005)
            if r:
                try:
                    self.buf += os.read(self.fd, 1 << 20)
                except OSError:
                    return
                self.parse()

    def status(self):
        m = STATUS.findall(self.buf[-30000:].decode("utf-8", "replace"))
        return m[-1] if m else None

    def renderer(self):
        s = self.status()
        return s[3].strip() if s else None

    def send(self, b):
        os.write(self.fd, b)

    def finish(self):
        self.pump(0.4); _, st = os.waitpid(self.pid, 0); return os.waitstatus_to_exitcode(st)


fails = 0
def check(name, got, want):
    global fails
    ok = got == want; fails += not ok
    print(f"  [{'ok' if ok else 'FAIL'}] {name}: {got!r}" + ("" if ok else f" (want {want!r})"))


def in_sync(t, off):
    """Is the escape at `off` inside a CSI ?2026h ... ?2026l block?"""
    h = t.buf.rfind(b"\x1b[?2026h", 0, off); l = t.buf.rfind(b"\x1b[?2026l", 0, off)
    return h > l and t.buf.find(b"\x1b[?2026l", off) > off


def frame_checks(t, mode):
    fr = t.frames
    check("frames transmitted", len(fr) > 0, True)
    if not fr:
        return
    ids = {f["keys"].get("i") for f in fr}
    check("one image id reused for every frame", len(ids), 1)
    check("placement id fixed (p=1)", {f["keys"].get("p") for f in fr}, {"1"})
    check("action a=T", {f["keys"].get("a") for f in fr}, {"T"})
    check("quiet q=2", {f["keys"].get("q") for f in fr}, {"2"})
    check("f=24, C=1, c/r set", all(f["keys"].get("f") == "24" and f["keys"].get("C") == "1"
                                   and "c" in f["keys"] and "r" in f["keys"] for f in fr), True)
    check(f"transmission t={mode}", {f["keys"].get("t") for f in fr}, {mode})
    check("all frames inside synchronized output", all(in_sync(t, f["off"]) for f in fr), True)
    if t.consume or mode == "d":
        check("payload size == s*v*3", all(f.get("ok") for f in fr), True)
    check("protocol errors", t.errors, [])


def quit_checks(t, img_id):
    t.send(b"\x1b[113u" if t.kbd else b"q")
    code = t.finish()
    check("exit code", code, 0)
    last_frame = max((f["off"] for f in t.frames), default=-1)
    dels = [(o, k) for o, k, _ in t.apcs if k.get("a") == "d" and o > last_frame]
    check("image deleted on exit (a=d,d=I,i=ID,q=2)",
          any(k.get("d") == "I" and k.get("i") == img_id and k.get("q") == "2" for _, k in dels), True)
    leaked = [n for n in t.shm_names if shm_exists(n)]
    check("no shm objects left behind", leaked, [])


def per_frame_bytes(t):
    # tty bytes of each CSI ?2026h ... ?2026l block that carries a frame
    sizes = []
    for f in t.frames:
        h = t.buf.rfind(b"\x1b[?2026h", 0, f["off"]); l = t.buf.find(b"\x1b[?2026l", f["off"])
        sizes.append(l + 8 - h)
    return sizes


print("== kitty + shm (TIOCGWINSZ pixels, 10x20 cells) ==")
t = Term([]); t.pump(1.5)
check("input backend still kitty (queries coexist)", t.status()[0] if t.status() else None, "kitty")
check("renderer", (t.renderer() or "").split(" ")[0], "kitty/shm")
check("no CSI 16 t when TIOCGWINSZ has pixels", t.asked_16t, False)
q = t.queries
check("graphics query a=q t=d + t=s sent", [k.get("t") for k, _ in q], ["d", "s"])
check("probe shm object consumed/unlinked", shm_exists(base64.b64decode(q[1][1]).decode()) if len(q) > 1 else None, False)
t.pump(1.5)
frame_checks(t, "s")
k0 = t.frames[0]["keys"] if t.frames else {}
img_id = k0.get("i")
# 220x60 cells of 10x20 px -> scale 5.36 -> 137x60 cells, pre-upscaled 4x (cap)
check("placement c x r", (k0.get("c"), k0.get("r")), ("137", "60"))
check("pre-upscaled 4x (s x v)", (k0.get("s"), k0.get("v")), ("1024", "896"))
sizes = per_frame_bytes(t)
print(f"  shm: {len(t.frames)} frames, avg {sum(sizes)/max(1,len(sizes)):.0f} tty bytes/frame "
      f"(+ {int(k0.get('s',0))*int(k0.get('v',0))*3} B via shm); status: {t.status()[1]} MB/s, {t.status()[2]} B/frame")
# pause -> frames identical -> nothing sent
t.send(b"\x1b[112u"); t.pump(0.4); n0 = len(t.frames); s0 = len(t.buf); t.pump(1.0)
check("paused: no frames sent while unchanged", len(t.frames) - n0, 0)
check("paused: status line still updating", len(t.buf) > s0, True)
t.send(b"\x1b[112u"); t.pump(0.5)
# resize -> delete old placement, new size
n0 = len(t.apcs); t.set_size(160, 41); os.kill(t.pid, signal.SIGWINCH); t.pump(0.8)
new = t.apcs[n0:]
# Frames already in flight may still use the old size; the first new-size frame
# must come right after a delete of the old placement.
di = next((i for i, (_, k, _) in enumerate(new) if k.get("a") == "d"), None)
fi = next((i for i, (_, k, _) in enumerate(new) if k.get("a") == "T" and k.get("c") != "137"), None)
check("resize: old placement deleted before first new-size frame", di is not None and fi is not None and di < fi
      and all(k.get("c") == "137" for _, k, _ in new[:di] if k.get("a") == "T"), True)
if fi is not None:
    k = new[fi][1]
    check("resize: new placement", (k.get("c"), k.get("r")), ("91", "40"))
quit_checks(t, img_id)

print("== shm offered but terminal never reads frames (stale shm policy) ==")
t = Term(["--no-diff"], consume=False); t.pump(3.0)
live = sum(shm_exists(n) for n in t.shm_names)
print(f"  {len(t.frames)} shm frames sent, {live} objects currently exist")
check("frames sent > SHM_KEEP (64)", len(t.frames) > 64, True)
check("outstanding objects bounded by SHM_KEEP", live <= 64, True)
check("status reports stale shm", bool(re.search(r"KB shm, \d+ stale", t.renderer() or "")), True)
quit_checks(t, t.frames[0]["keys"]["i"] if t.frames else None)

print("== shm unsupported (e.g. SSH) + no TIOCGWINSZ pixels -> direct, CSI 16 t ==")
t = Term([], gfx="noshm", px=False); t.pump(2.5)
check("renderer", (t.renderer() or "").split(" ")[0], "kitty/direct")
check("asked CSI 16 t", t.asked_16t, True)
q = t.queries
check("probe shm object not leaked", shm_exists(base64.b64decode(q[1][1]).decode()) if len(q) > 1 else None, False)
frame_checks(t, "d")
k0 = t.frames[0]["keys"] if t.frames else {}
check("o=z compression", k0.get("o"), "z")
multi = [f for f in t.frames if len(f["chunks"]) > 1]
check("some frames chunked, m=1 on their first chunk", bool(multi) and all(f["keys"].get("m") == "1" for f in multi), True)
# 220x60 cells of 8x16 px (from CSI 16 t) -> scale 4.29 -> 137x60 cells, no pre-upscale
check("placement c x r", (k0.get("c"), k0.get("r")), ("137", "60"))
check("not pre-upscaled (256x224)", (k0.get("s"), k0.get("v")), ("256", "224"))
sizes = per_frame_bytes(t)
print(f"  direct: {len(t.frames)} frames, avg {sum(sizes)/max(1,len(sizes)):.0f} tty bytes/frame, "
      f"max chunks/frame {max(len(f['chunks']) for f in t.frames) if t.frames else 0}")
quit_checks(t, k0.get("i"))

print("== forced --kitty-transmit direct --kitty-upscale 2 --integer-scale ==")
t = Term(["--kitty-transmit", "direct", "--kitty-upscale", "2", "--integer-scale"]); t.pump(2.0)
check("renderer", (t.renderer() or "").split(" ")[0], "kitty/direct")
check("only the t=d query (shm not probed)", [k.get("t") for k, _ in t.queries], ["d"])
frame_checks(t, "d")
k0 = t.frames[0]["keys"] if t.frames else {}
check("upscale 2 (512x448)", (k0.get("s"), k0.get("v")), ("512", "448"))
# integer scale 5 on 10x20 cells: 1280x1120 px = 128 x 56 cells
check("integer-scale placement", (k0.get("c"), k0.get("r")), ("128", "56"))
quit_checks(t, k0.get("i"))

print("== terminal ignores the graphics query (answers DA1) -> half-block ==")
t = Term([], gfx="none"); t.pump(1.5)
check("renderer", (t.renderer() or "").split(" ")[0], "halfblock")
check("input backend kitty", t.status()[0] if t.status() else None, "kitty")
check("no image frames", len(t.frames), 0)
t.send(b"\x1b[113u"); check("exit code", t.finish(), 0)

print("== --renderer halfblock: no graphics query ==")
t = Term(["--renderer", "halfblock"]); t.pump(1.0)
check("no APC sent", len(t.apcs), 0)
check("renderer", (t.renderer() or "").split(" ")[0], "halfblock")
t.send(b"\x1b[113u"); check("exit code", t.finish(), 0)

print("FAILURES:", fails); sys.exit(1 if fails else 0)
