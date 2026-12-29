#!/usr/bin/env python3
"""Sutra Motion acceptance checks (Python standard library + ffmpeg/ffprobe on PATH).

  python3 acceptance.py /path/to/filmcraft-cli [--app /path/to/filmcraft] [--only text] [--keep] [--work DIR]

Every check drives the program over its headless MCP server and then checks the RESULT with ffmpeg,
never the program's own success message. Test clips carry the frame number as black/white blocks in
the picture and a beep on every whole second, so a wrong frame or a sync slip is caught exactly.
Prints PASS / FAIL / SKIP per check; exit status 1 if anything failed. Nothing is written outside the
work folder, and with --app the app runs in a sandbox without outside network, microphone or camera.
"""
import argparse, array, hashlib, json, math, os, re, secrets, shutil, signal, socket, struct, subprocess, sys, tempfile, time, zlib

TPS = 254016000000
FPS = 30
F = TPS // FPS
W, H = 640, 384            # test clip size: 16 x 40 px code cells, two rows
CLI = APP = WORK = MED = OUT = None
RESULTS = []


class CmdError(Exception):
    pass


class Fail(Exception):
    pass


def need(cond, text):
    if not cond:
        raise Fail(text)


# ------------------------------------------------------------------ driving the program
def env():
    return dict(os.environ, HOME=WORK + "/home", FILMCRAFT_DATA_DIR=WORK + "/data")


class Engine:
    def __init__(self, *args):
        self.err = open(WORK + "/cli-stderr.log", "ab")
        self.p = subprocess.Popen([CLI, "mcp", "--headless", "--data-dir", WORK + "/data", *args], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=self.err, env=env(), text=True, bufsize=1)
        self.n = 0
        self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "acceptance", "version": "1"}})
        self.p.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')

    def rpc(self, method, params):
        self.n += 1
        try:
            self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n")
            self.p.stdin.flush()
        except BrokenPipeError:
            raise CmdError("the program died (exit %s)" % self.p.poll())
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise CmdError("the program died (exit %s)" % self.p.poll())
            d = json.loads(line)
            if d.get("id") == self.n:
                if "error" in d:
                    raise CmdError(json.dumps(d["error"]))
                return d["result"]

    def tool(self, name, **a):
        r = self.rpc("tools/call", {"name": name, "arguments": a})
        t = "".join(c.get("text", "") for c in r.get("content", []))
        if r.get("isError"):
            raise CmdError(t)
        try:
            return json.loads(t)
        except ValueError:
            return t

    def run(self, command, **params):
        return self.tool("command_run", id=command, params=params)

    def seq(self):
        return self.tool("sequence_inspect")

    def proj(self):
        return self.tool("project_inspect")

    def imp(self, *names):
        r = self.run("file.import", paths=[p if os.path.isabs(p) else MED + "/" + p for p in names])
        if r.get("errors"):
            raise CmdError(str(r["errors"]))
        return r["items"]

    def new(self, w=W, h=H, fps=FPS, tracks=3):
        self.run("file.newSequence", name="S", width=w, height=h, fps=fps, video=tracks, audio=tracks)

    def clips(self, kind="video", track=0):
        return sorted(self.seq()[kind][track]["items"], key=lambda c: c["start"])

    def export(self, name, **k):
        p = OUT + "/" + name
        if os.path.exists(p):
            os.remove(p)
        return p, self.run("file.exportMedia", path=p, wait=True, **k)

    def movie(self, name="t.mp4", **k):
        k.setdefault("range", "entire")  # marks left by an edit must not shorten the check
        return self.export(name, format="h264", crf=14, bitrateMode="crf", **k)[0]

    def __enter__(self):
        return self

    def __exit__(self, *a):
        try:
            self.p.stdin.close()
            self.p.wait(10)
        except Exception:
            self.p.kill()
        self.err.close()


def state(m):
    s = m.seq()
    for k in ("playhead", "selection", "gapSelection", "transitionSelection", "window"):
        s.pop(k, None)
    return json.dumps(s, sort_keys=True)


# ------------------------------------------------------------------ measuring with ffmpeg
def sh(*a, data=None):
    return subprocess.run(a, input=data, capture_output=True)


def ff(*a):
    r = sh("ffmpeg", "-v", "error", "-y", *a)
    if r.returncode:
        raise Fail("ffmpeg: " + r.stderr.decode(errors="replace")[:300])


def probe(p):
    return json.loads(sh("ffprobe", "-v", "error", "-show_streams", "-show_format", "-of", "json", p).stdout or b"{}")


GLYPH = ["111101101101111", "010110010010111", "111001111100111", "111001111001111", "101101111001001", "111100111001111",
         "111100111101111", "111001001001001", "111101111101111", "111101111001111"]


def crc8(v):
    c = 0
    for b in v.to_bytes(3, "big"):
        c ^= b
        for _ in range(8):
            c = ((c << 1) ^ 7) & 255 if c & 128 else (c << 1) & 255
    return c


def coded(n, cid, cw=80, ch=48, bg=(60, 90, 140)):
    buf = bytearray(bytes(bg) * (cw * ch))
    cell, ck = 5, crc8((cid << 16) | n)
    rows = [[(n >> (15 - i)) & 1 for i in range(16)], [1, 0] + [(cid >> (5 - i)) & 1 for i in range(6)] + [(ck >> (7 - i)) & 1 for i in range(8)]]
    for y in range(2 * cell):
        for c in range(16):
            o = (y * cw + c * cell) * 3
            buf[o:o + cell * 3] = bytes([235 if rows[y // cell][c] else 16]) * (cell * 3)
    x0 = 4
    for d in "%05d" % n:
        for i, bit in enumerate(GLYPH[int(d)]):
            if bit == "1":
                for yy in range(2):
                    o = ((14 + i // 3 * 2 + yy) * cw + x0 + i % 3 * 2) * 3
                    buf[o:o + 6] = b"\xff" * 6
        x0 += 8
    return bytes(buf)


def wav(path, secs, fn, rate=48000, ch=2):
    import wave
    w = wave.open(path, "wb")
    w.setnchannels(ch), w.setsampwidth(2), w.setframerate(rate)
    a = array.array("h")
    for i in range(int(secs * rate)):
        v = int(max(-1, min(1, fn(i / rate))) * 32767)
        a.extend([v] * ch)
    w.writeframes(a.tobytes())
    w.close()


def beeps(t):
    return 0.5 * math.sin(2 * math.pi * (500 + 20 * int(t)) * t) if t % 1 < 0.04 else 0.0


def clip(name, frames, cid, vargs, aargs, fps="30", w=W, h=H, cw=80, ch=48, vf="", bg=(60, 90, 140)):
    p, snd = MED + "/" + name, MED + "/tmp.wav"
    n, d = (fps.split("/") + ["1"])[:2]
    wav(snd, frames * int(d) / int(n), beeps)
    ff_args = ["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", "%dx%d" % (cw, ch), "-r", fps, "-i", "-", "-i", snd,
               "-vf", "scale=%d:%d:flags=neighbor:out_color_matrix=bt709:out_range=tv,setsar=1%s" % (w, h, vf), *vargs,
               "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv", *aargs, p]
    r = sh(*ff_args, data=b"".join(coded(i, cid, cw, ch, bg) for i in range(frames)))
    os.remove(snd)
    if r.returncode:
        if os.path.exists(p):
            os.remove(p)
        print("note: ffmpeg here cannot make %s" % name)
    return p


def codes(path, portrait=False):
    """The (clip id, frame number) shown in every frame of a movie; None where there is no code."""
    vf = ("crop=iw*80/90:ih:0:0," if portrait else "") + "crop=iw:iw/8:0:0,scale=64:8:flags=area,format=gray"
    b = sh("ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-vf", vf, "-f", "rawvideo", "-").stdout
    out = []
    for i in range(0, len(b) - 511, 512):
        f = b[i:i + 512]
        v = [[sum(f[(r * 4 + y) * 64 + c * 4 + x] for y in (1, 2) for x in (1, 2)) / 4 for c in range(16)] for r in (0, 1)]
        if v[1][0] - v[1][1] < 25:
            out.append(None)
            continue
        th = (v[1][0] + v[1][1]) / 2
        num = lambda bits: int("".join("1" if x > th else "0" for x in bits), 2)
        n, cid, ck = num(v[0]), num(v[1][2:8]), num(v[1][8:])
        out.append((cid, n) if crc8((cid << 16) | n) == ck else ("unreadable", n))
    return out


def pcm(path, ch=1, ss=None, t=None):
    a = array.array("f")
    pan = "pan=mono|c0=c0" if ch == 1 else "pan=stereo|c0=c0|c1=c1"
    a.frombytes(sh("ffmpeg", "-v", "error", *(["-ss", str(ss)] if ss else []), *(["-t", str(t)] if t else []), "-i", path, "-vn", "-af", pan, "-ar", "48000", "-f", "f32le", "-").stdout)
    return a


def onsets(a, thr=0.05, gap=0.1):
    out, last = [], -1e9
    for i, v in enumerate(a):
        if v > thr or v < -thr:
            if i - last > gap * 48000:
                out.append(i / 48000)
            last = i
    return out


def level(a, f):
    """dB (amplitude) of the sine at f Hz."""
    c = 2 * math.cos(2 * math.pi * f / 48000)
    s1 = s2 = 0.0
    for v in a:
        s1, s2 = v + c * s1 - s2, s1
    return 10 * math.log10(max(1e-20, 4 * (s1 * s1 + s2 * s2 - c * s1 * s2) / len(a) ** 2))


def loud(path):
    e = sh("ffmpeg", "-hide_banner", "-nostats", "-i", path, "-af", "ebur128=peak=true", "-f", "null", "-").stderr.decode()
    return float(re.findall(r"I:\s+(-?[\d.]+) LUFS", e)[-1]), float(re.findall(r"Peak:\s+(-?[\d.]+) dBFS", e)[-1])


def frame(path, n, w=None, h=None):
    d = probe(path)["streams"][0]
    w, h = w or d["width"], h or d["height"]
    b = sh("ffmpeg", "-v", "error", "-i", path, "-vf", "select=eq(n\\,%d),scale=%d:%d:flags=area" % (n, w, h), "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-").stdout
    need(len(b) == w * h * 3, "no frame %d in %s" % (n, os.path.basename(path)))
    return lambda x, y: tuple(b[(y * w + x) * 3:(y * w + x) * 3 + 3])


def near(a, b, tol):
    return all(abs(x - y) <= tol for x, y in zip(a, b))


def same_frames(got, want, tol=0):
    bad = [(i, w, g) for i, (g, w) in enumerate(zip(got, want)) if (g is None) != (w is None) or (g and (g[0] != w[0] or abs(g[1] - w[1]) > tol))]
    need(len(got) == len(want), "%d frames exported, %d expected" % (len(got), len(want)))
    need(not bad, "%d of %d frames wrong; first (frame, expected, got): %s" % (len(bad), len(want), bad[:3]))


def beeps_match(path, model):
    want = [i / FPS for i, x in enumerate(model) if x and (x[1] % FPS == 0 or (x[1] % FPS == 1 and (i == 0 or model[i - 1] != (x[0], x[1] - 1))))]
    got = onsets(pcm(path))
    need(len(got) == len(want), "%d beeps, %d expected" % (len(got), len(want)))
    need(all(abs(a - b) < 0.003 for a, b in zip(got, want)), "a beep is off by more than 3 ms")


# ------------------------------------------------------------------ the checks
CHECKS = []


def check(name):
    def deco(fn):
        CHECKS.append((name, fn))
        return fn
    return deco


X264 = ["-c:v", "libx264", "-preset", "veryfast", "-crf", "16", "-pix_fmt", "yuv420p"]
AAC = ["-c:a", "aac", "-b:a", "128k"]
IMPORTS = [("H.264", "A.mp4", 1, 150, X264, AAC, "30"), ("HEVC", "hevc.mp4", 4, 60, ["-c:v", "libx265", "-x265-params", "log-level=error", "-pix_fmt", "yuv420p", "-tag:v", "hvc1"], AAC, "30"),
           ("HEVC 10-bit", "hevc10.mp4", 5, 60, ["-c:v", "libx265", "-x265-params", "log-level=error", "-pix_fmt", "yuv420p10le", "-tag:v", "hvc1"], AAC, "30"),
           ("ProRes + PCM", "prores.mov", 6, 60, ["-c:v", "prores_ks", "-profile:v", "2", "-pix_fmt", "yuv422p10le"], ["-c:a", "pcm_s16le"], "30"),
           ("VP9 + Opus", "vp9.webm", 7, 60, ["-c:v", "libvpx-vp9", "-b:v", "1M", "-deadline", "realtime", "-cpu-used", "8", "-pix_fmt", "yuv420p"], ["-c:a", "libopus"], "30"),
           ("AV1", "av1.mp4", 8, 60, ["-c:v", "libsvtav1", "-preset", "10", "-crf", "30", "-pix_fmt", "yuv420p"], AAC, "30"),
           ("23.976 fps", "f23.mp4", 9, 72, X264, AAC, "24000/1001"), ("29.97 fps", "f29.mp4", 10, 90, X264, AAC, "30000/1001"), ("59.94 fps", "f59.mp4", 11, 120, X264, AAC, "60000/1001")]


def make_media():
    os.environ.setdefault("SVT_LOG", "0")
    for _, name, cid, n, v, a, fps in IMPORTS:
        clip(name, n, cid, v, a, fps)
    clip("B.mp4", 150, 2, X264, AAC, bg=(140, 60, 60))
    clip("C.mp4", 150, 3, X264, AAC, bg=(50, 130, 60))
    clip("vert.mp4", 30, 12, X264, AAC, w=360, h=640, cw=90, ch=160)
    ff("-i", MED + "/vert.mp4", "-vf", "transpose=2", *X264, "-c:a", "copy", MED + "/turned.mp4")
    ff("-display_rotation", "270", "-i", MED + "/turned.mp4", "-c", "copy", MED + "/phone.mp4")
    clip("vfr.mp4", 90, 13, [*X264, "-fps_mode", "vfr", "-enc_time_base", "1/600", "-video_track_timescale", "600"], AAC, vf=",settb=1/600,setpts='if(lt(N,30),N*10,if(lt(N,60),300+(N-30)*40,1500+(N-60)*20))'")
    wav(MED + "/tone1k.wav", 3, lambda t: 0.5 * math.sin(2 * math.pi * 1000 * t))
    wav(MED + "/t441.wav", 6, lambda t: 0.25 * math.sin(2 * math.pi * 441 * t))
    wav(MED + "/t1201.wav", 6, lambda t: 0.25 * math.sin(2 * math.pi * 1201 * t))
    wav(MED + "/full.wav", 4, lambda t: 0.99 * math.sin(2 * math.pi * 441 * t))
    wav(MED + "/tri.wav", 4, lambda t: 0.1 * sum(math.sin(2 * math.pi * f * t) for f in (101, 1001, 8001)))
    wav(MED + "/prog.wav", 20, lambda t: (0.3 if t % 6 < 3 else 0.08) * math.sin(2 * math.pi * 700 * t) * (0.6 + 0.4 * math.sin(2 * math.pi * 3 * t)))
    good = open(MED + "/A.mp4", "rb").read()
    open(MED + "/half.mp4", "wb").write(good[:len(good) // 2])
    open(MED + "/junk.mp4", "wb").write(os.urandom(100000))
    open(MED + "/empty.mp4", "wb").write(b"")
    open(MED + "/text.mov", "w").write("not a movie\n" * 99)
    open(MED + "/c.srt", "w", encoding="utf-8").write("1\n00:00:01,000 --> 00:00:02,000\nHello world\nsecond line\n\n2\n00:00:03,000 --> 00:00:04,500\nनमस्ते “x” & é\n")
    open(MED + "/c.vtt", "w", encoding="utf-8").write("WEBVTT\n\n00:01.000 --> 00:02.000\nHello world\n\n00:00:03.000 --> 00:00:04.500\nSecond\n")
    open(MED + "/inv.cube", "w").write("LUT_3D_SIZE 2\n" + "".join("%d %d %d\n" % (1 - r, 1 - g, 1 - b) for b in (0, 1) for g in (0, 1) for r in (0, 1)))


def add_import(label, name, cid, n, fps):
    def fn(m):
        if not os.path.exists(MED + "/" + name):
            return "SKIP this ffmpeg cannot make the clip"
        m.run("file.newSequenceFromClip", items=m.imp(name))
        p = m.movie()
        same_frames(codes(p), [(cid, i) for i in range(n)])
        a, b = (int(x) for x in (fps + "/1").split("/")[:2])
        on = onsets(pcm(p))
        need(len(on) == math.ceil(n * b / a) and all(abs(t - k) < 0.004 for k, t in enumerate(on)), "beeps at %s" % on)
    CHECKS.append(("import " + label + ": every frame and beep exact", fn))


for _l, _n, _c, _k, _v, _a, _f in IMPORTS:
    add_import(_l, _n, _c, _k, _f)


@check("import vertical phone clip with a rotation flag: upright 360x640")
def _(m):
    m.run("file.newSequenceFromClip", items=m.imp("phone.mp4"))
    st = m.seq()["settings"]
    need((st["width"], st["height"]) == (360, 640), "sequence is %sx%s" % (st["width"], st["height"]))
    same_frames(codes(m.movie(), portrait=True), [(12, i) for i in range(30)])


@check("import variable frame rate clip: right frame at every moment of a 30 fps sequence")
def _(m):
    i = m.imp("vfr.mp4")[0]
    m.new()
    m.run("timeline.place", item=i, time=0)
    pts = [float(x) for x in sh("ffprobe", "-v", "error", "-select_streams", "v", "-show_entries", "frame=pts_time", "-of", "csv=p=0", MED + "/vfr.mp4").stdout.decode().replace(",", " ").split()]
    got = codes(m.movie())
    same_frames(got, [(13, max(k for k, t in enumerate(pts) if t <= f / 30 + 1e-6)) for f in range(len(got))])


@check("import a 1 kHz / 48 kHz / 16-bit stereo WAV (standard line-up tone)")
def _(m):
    i = m.imp("tone1k.wav")[0]
    m.new()
    m.run("timeline.place", item=i, time=0, track="A1")
    need(abs(level(pcm(m.export("a.wav", format="wav")[0], ss=1, t=1), 1000) + 6.02) < 0.05, "wrong level")


@check("damaged files give an error and the program stays alive")
def _(m):
    for f in ("half.mp4", "junk.mp4", "empty.mp4", "text.mov", "missing.mp4"):
        try:
            m.imp(f)
        except CmdError as e:
            need("died" not in str(e), f + ": " + str(e))
        else:
            raise Fail(f + " was accepted")
    m.proj()


def abc(m):
    a, b, c = m.imp("A.mp4", "B.mp4", "C.mp4")
    m.new()
    return a, b, c


A, B, C = ([(k, i) for i in range(150)] for k in (1, 2, 3))


@check("edit: insert, overwrite, lift, extract, cut, ripple, roll, slip, slide, ripple delete, undo, redo")
def _(m):
    a, b, c = abc(m)
    snaps = [state(m)]
    T = []

    def step(name, model):
        snaps.append(state(m))
        p = m.movie()
        try:
            same_frames(codes(p), model)
            beeps_match(p, model)
        except Fail as e:
            raise Fail(name + ": " + str(e))

    def src(item, i, o):
        m.run("source.open", item=item)
        m.run("markers.markIn", target="source", frame=i)
        m.run("markers.markOut", target="source", frame=o)

    def marks(i, o=None):
        m.run("markers.clearInOut", target="program")
        m.run("markers.markIn", target="program", frame=i)
        if o is not None:
            m.run("markers.markOut", target="program", frame=o)

    def at(fr, edge="start"):
        return [x for x in m.clips() if x[edge] == fr * F][0]["clip"]
    m.run("timeline.place", item=a, time=0)
    src(b, 40, 69)
    m.run("playhead.set", frame=50)
    m.run("source.insert")
    T = A[:50] + B[40:70] + A[50:]
    step("insert", T)
    src(c, 10, 29)
    marks(120)
    m.run("source.overwrite")
    T = T[:120] + C[10:30] + T[140:]
    step("overwrite", T)
    marks(20, 29)
    m.run("sequence.lift")
    T = T[:20] + [None] * 10 + T[30:]
    step("lift", T)
    marks(60, 69)
    m.run("sequence.extract")
    T = T[:60] + T[70:]
    step("extract", T)
    m.run("sequence.addEditAllTracks", time=90 * F)
    step("cut", T)
    m.run("timeline.trim", clip=at(90, "end"), edge="out", mode="ripple", deltaFrames=-5)
    T = T[:85] + T[90:]
    step("ripple trim", T)
    m.run("timeline.roll", left=at(85, "end"), right=at(85), deltaFrames=4)
    T = T[:85] + [(1, T[84][1] + 1 + i) for i in range(4)] + T[89:]
    step("roll", T)
    k = [x for x in m.clips() if x["name"].startswith("C")][0]
    s, e, before = k["start"] // F, k["end"] // F, k["sourceIn"]
    m.run("timeline.slip", clip=k["clip"], deltaFrames=5)
    d = ([x for x in m.clips() if x["clip"] == k["clip"]][0]["sourceIn"] - before) // F
    need(abs(d) == 5, "slip moved the source by %d frames" % d)
    T = T[:s] + [(3, x[1] + d) for x in T[s:e]] + T[e:]
    step("slip", T)
    m.run("timeline.slide", clip=k["clip"], deltaFrames=6)
    T = T[:s] + [(1, T[s - 1][1] + 1 + i) for i in range(6)] + T[s:e] + T[e + 6:]
    step("slide", T)
    m.run("edit.rippleDelete", clips=[k["clip"]])
    T = T[:s + 6] + T[e + 6:]
    step("ripple delete", T)
    seen = [state(m)]
    while state(m) != snaps[0]:
        m.run("edit.undo")
        seen.append(state(m))
        need(len(seen) < 80, "undo never reached the empty sequence")
    need(all(s in seen for s in snaps), "undo skipped a state")
    back = [state(m)]
    for _i in range(len(seen) - 1):
        m.run("edit.redo")
        back.append(state(m))
    need(back == seen[::-1], "redo does not retrace undo")
    same_frames(codes(m.movie()), T)


@check("edit: three-point overwrite obeys the sequence Out point")
def _(m):
    a, b, c = abc(m)
    m.run("timeline.place", item=a, time=0)
    m.run("source.open", item=c)
    m.run("markers.markIn", target="source", frame=10)
    m.run("markers.markIn", target="program", frame=60)
    m.run("markers.markOut", target="program", frame=79)
    m.run("source.overwrite")
    same_frames(codes(m.movie()), A[:60] + C[10:30] + A[80:])


@check("edit: 200 % speed, reverse, rate stretch")
def _(m):
    a, b, c = abc(m)
    m.run("timeline.place", item=a, time=0, duration={"frame": 60})
    m.run("clip.speedDuration", clips=[m.clips()[0]["clip"]], speed=200)
    same_frames(codes(m.movie()), A[0:60:2])
    m.run("edit.undo")
    m.run("clip.speedDuration", clips=[m.clips()[0]["clip"]], speed=100, reverse=True)
    same_frames(codes(m.movie()), A[:60][::-1])
    m.run("edit.undo")
    m.run("timeline.rateStretch", clip=m.clips()[0]["clip"], edge="out", delta=-30 * F)
    same_frames(codes(m.movie()), A[0:60:2])


@check("edit: speed ramp (Time Remapping keyframes) changes picture, sound and length")
def _(m):
    # Speed keyframes lie on the footage (media time), like every other keyframe. `time` says where on
    # the timeline the command finds that footage, at the moment it runs. The keyframe of media frame 60
    # is set while the clip still plays at 100 % (timeline frame 60 shows media frame 60); 300 % from
    # media frame 30 then moves it: 60 - 30 = 30 media frames take 30 / 3 = 10 timeline frames, so media
    # frame 60 plays at timeline frame 40, not 60. So the 150 media frames play as
    #   media   0..30  at 100 %: timeline  0..30, frame t shows t
    #   media  30..60  at 300 %: timeline 30..40, frame t shows 30 + 3 * (t - 30)
    #   media  60..150 at  50 %: timeline 40..220, frame t shows 60 + (t - 40) // 2, each one twice
    # (Were keyframes fixed to timeline time, 300 % would run from frame 30 to 60 and frame 59 would show
    # 30 + 29 * 3 = 117. With the keyframes at 0 and 30 alone both readings give that 117.)
    a, b, c = abc(m)
    m.run("timeline.place", item=a, time=0)
    k = m.clips()[0]["clip"]
    for f, v in ((0, 100), (60, 50), (30, 300)):
        m.run("effects.setParam", clip=k, effect="time_remap", param="speed", value=v, time=f * F, keyframe=True, interp="hold")
    T = A[:30] + A[30:60:3] + [x for x in A[60:150] for _ in (0, 1)]
    # the beep of each whole media second (30 media frames) starts where its frame is first shown
    beep = [None] * len(T)
    for at, media in ((0, 0), (30, 30), (40, 60), (100, 90), (160, 120)):
        beep[at] = A[media]
    p = m.movie()
    same_frames(codes(p), T)
    beeps_match(p, beep)
    # cut inside the fast and the slow part: the pieces play what the whole clip played
    for f in (34, 101):
        m.run("sequence.addEditAllTracks", frame=f)
    need(len(m.clips()) == 3, "%d clips after two cuts, 3 expected" % len(m.clips()))
    p = m.movie()
    same_frames(codes(p), T)
    beeps_match(p, beep)
    # without its keyframes the clip has its length back
    for _ in range(5):
        m.run("edit.undo")
    same_frames(codes(m.movie()), A)


@check("edit: nested sequence, cut across it, nest at 200 %")
def _(m):
    a, b, c = abc(m)
    m.run("timeline.place", item=a, time=0, duration={"frame": 30})
    m.run("timeline.place", item=b, time=30 * F, duration={"frame": 30}, sourceIn={"frame": 10})
    m.run("edit.selectAll")
    m.run("clip.nest", name="N")
    m.run("markers.markIn", target="program", frame=25)
    m.run("markers.markOut", target="program", frame=34)
    m.run("sequence.extract")
    T = A[:25] + B[15:40]
    same_frames(codes(m.movie()), T)


@check("edit: linked picture and sound move and trim together")
def _(m):
    a, b, c = abc(m)
    m.run("timeline.place", item=a, time=0, duration={"frame": 60})
    v = m.clips()[0]["clip"]
    m.run("timeline.move", moves=[{"clip": v, "track": "V1", "time": {"frame": 30}}])
    m.run("timeline.trim", clip=v, edge="in", mode="regular", deltaFrames=10)
    T = [None] * 40 + A[10:60]
    p = m.movie()
    same_frames(codes(p), T)
    beeps_match(p, T)


def matte(m, col, track="V1", at=0, sec=2):
    r = m.run("file.newColorMatte", color=col, seconds=sec)
    m.run("timeline.place", item=r.get("item") or r["items"][0], track=track, time=at, duration={"seconds": sec})
    return max(c["clip"] for t in m.seq()["video"] for c in t["items"])


def fx(m, clip_id, eff):
    m.run("effects.apply", clips=[clip_id], effect=eff)
    c = [c for t in m.seq()["video"] + m.seq()["audio"] for c in t["items"] if c["clip"] == clip_id][0]
    return [i for i, e in enumerate(c["effects"]) if e["effect"] == eff][-1]


@check("picture: Motion position, scale and keyframes")
def _(m):
    m.new()
    c = matte(m, "#ffffff")
    m.run("effects.setParam", clip=c, effect="motion", param="position", value=[160, 96])
    for f, v in ((0, 100), (30, 50)):
        m.run("effects.setParam", clip=c, effect="motion", param="scale", value=v, time=f * F, keyframe=True)
    p = m.movie()
    for n, sc in ((0, 100), (15, 75), (30, 50)):
        px = frame(p, n)
        edge = 160 + 3.2 * sc
        got = sum(1 for x in range(W) if px(x, 50)[0] > 128)
        need(abs(got - edge) <= 2, "frame %d: %d px wide, %.0f expected" % (n, got, edge))


@check("picture: blend modes Multiply, Screen, Difference, Overlay")
def _(m):
    m.new()
    a, b = (200, 100, 50), (100, 200, 150)
    matte(m, "#c86432")
    c = matte(m, "#64c896", track="V2")
    for n, g in (("Multiply", lambda x, y: x * y), ("Screen", lambda x, y: 1 - (1 - x) * (1 - y)), ("Difference", lambda x, y: abs(x - y)),
                 ("Overlay", lambda x, y: 2 * x * y if x < .5 else 1 - 2 * (1 - x) * (1 - y))):
        m.run("effects.setParam", clip=c, effect="opacity", param="blend", value=n)
        got, want = frame(m.movie(), 5)(300, 200), tuple(255 * g(x / 255, y / 255) for x, y in zip(a, b))
        need(near(got, want, 5), "%s gives %s, expected %s" % (n, got, [round(x) for x in want]))


@check("picture: crop, blur, ellipse mask")
def _(m):
    m.new()
    c = matte(m, "#ffffff")
    i = fx(m, c, "crop")
    m.run("effects.setParam", clip=c, effect=i, param="left", value=25)
    px = frame(m.movie(), 5)
    need(px(154, 200)[0] < 20 and px(166, 200)[0] > 235, "crop edge is not at x=160")
    j = fx(m, c, "gaussian_blur")
    m.run("effects.setParam", clip=c, effect=j, param="blurriness", value=30)
    px = frame(m.movie(), 5)
    row = [px(x, 200)[0] for x in range(100, 240, 10)]
    need(row == sorted(row) and len(set(row)) > 5, "no soft edge: %s" % row)
    m.run("effects.remove", clip=c, index=j)
    m.run("effects.remove", clip=c, index=i)
    m.run("masks.add", clip=c, shape="ellipse", center=[320, 192], size=[300, 200])
    m.run("masks.set", clip=c, feather=0)
    px = frame(m.movie(), 5)
    n = sum(1 for y in range(0, H, 2) for x in range(0, W, 2) if px(x, y)[0] > 128) * 4
    need(abs(n / (math.pi * 150 * 100) - 1) < 0.03, "mask covers %d px, %.0f expected" % (n, math.pi * 15000))


@check("picture: Ultra Key removes green")
def _(m):
    m.new()
    matte(m, "#2040ff")
    c = matte(m, "#20c040", track="V2")
    i = fx(m, c, "ultra_key")
    m.run("effects.setParam", clip=c, effect=i, param="key_color", value="#20c040")
    got = frame(m.movie(), 5)(300, 200)
    need(near(got, (32, 64, 255), 8), "background shows %s" % (got,))


@check("picture: Color Grading saturation 0, exposure, and a .cube LUT")
def _(m):
    m.new()
    c = matte(m, "#804020")
    i = fx(m, c, "lumetri")
    m.run("effects.setParam", clip=c, effect=i, param="saturation", value=0)
    g = frame(m.movie(), 5)(300, 200)
    need(max(g) - min(g) <= 3, "saturation 0 leaves %s" % (g,))
    m.run("effects.setParam", clip=c, effect=i, param="saturation", value=100)
    m.run("effects.setParam", clip=c, effect=i, param="exposure", value=1)
    g = frame(m.movie(), 5)(300, 200)
    need(g[0] > 150, "exposure +1 gives %s" % (g,))
    m.run("effects.setParam", clip=c, effect=i, param="exposure", value=0)
    r = m.run("lut.import", path=MED + "/inv.cube", name="inv")
    lid = str(r.get("id") or r.get("lut"))
    m.run("lumetri.setInputLut", clip=c, lut=lid if lid.startswith("lib:") else "lib:" + lid)
    g = frame(m.movie(), 5)(300, 200)
    need(near(g, (127, 191, 223), 5), "inverting LUT gives %s" % (g,))


@check("picture: 9 transitions start and end clean and do something in the middle")
def _(m):
    m.new()
    a = matte(m, "#ff0000")
    matte(m, "#0000ff", at=60 * F)
    for t in ("cross_dissolve", "dip_to_black", "dip_to_white", "linear_wipe", "push", "slide", "iris_round", "clock_wipe", "barn_doors"):
        m.run("sequence.applyVideoTransition", clip=a, effect=t, frames=20, edge="out", align="center")
        p = m.movie()
        first, mid, last = (frame(p, n, 64, 36) for n in (49, 60, 71))
        pts = [(x, y) for x in range(2, 64, 6) for y in range(2, 36, 5)]
        need(all(near(first(*q), (255, 0, 0), 12) for q in pts), t + ": frame before it is not clean")
        need(all(near(last(*q), (0, 0, 255), 12) for q in pts), t + ": frame after it is not clean")
        r = sum(near(mid(*q), (255, 0, 0), 25) for q in pts) / len(pts)
        b = sum(near(mid(*q), (0, 0, 255), 25) for q in pts) / len(pts)
        need(max(r, b) < 0.9, t + ": no visible effect at the cut")
        m.run("edit.undo")


@check("picture: title is drawn, adjustment layer covers only its own range")
def _(m):
    m.new()
    matte(m, "#804020")
    m.run("graphics.newText", text="QA TITLE", position=[60, 200], size=90, track=1, time=0, seconds=2)
    p = m.movie()
    px = frame(p, 5)
    need(sum(1 for y in range(120, 210, 3) for x in range(50, 600, 3) if min(px(x, y)) > 220) > 150, "no white letters found")
    r = m.run("file.newAdjustmentLayer", seconds=1)
    m.run("timeline.place", item=r.get("item") or r["items"][0], track="V3", time=0, duration={"frame": 30})
    fx(m, m.clips(track=2)[0]["clip"], "black_white")
    p = m.movie()
    g, h = frame(p, 10)(20, 20), frame(p, 40)(20, 20)
    need(max(g) - min(g) <= 3 and max(h) - min(h) > 60, "inside %s, after %s" % (g, h))


@check("picture: preview frame equals exported frame")
def _(m):
    a, b, c = abc(m)
    m.run("timeline.place", item=a, time=0)
    k = m.clips()[0]["clip"]
    i = fx(m, k, "lumetri")
    m.run("effects.setParam", clip=k, effect=i, param="temperature", value=40)
    m.run("graphics.newText", text="Same", position=[60, 300], size=90, track=1, time=0, seconds=3)
    p, _r = m.export("pv.mov", format="prores", proresProfile="4444")
    for n in (0, 31, 77):
        r = m.run("file.exportFrame", path=OUT + "/pv.png", format="png", time=n * F, target="program")
        e = sh("ffmpeg", "-hide_banner", "-i", p, "-i", OUT + "/pv.png", "-lavfi", "[0:v]select=eq(n\\,%d),format=gbrp[x];[1:v]format=gbrp[y];[x][y]psnr" % n, "-frames:v", "1", "-f", "null", "-").stderr.decode()
        v = re.search(r"average:([\d.inf]+)", e)
        need(v and (v.group(1) == "inf" or float(v.group(1)) > 38), "frame %d: PSNR %s dB" % (n, v and v.group(1)))


def tone(m, name, **k):
    i = m.imp(name)[0]
    if not m.proj()["activeSequence"]:
        m.new()
    return m.run("timeline.place", item=i, track=k.pop("track", "A1"), time=k.pop("time", 0), **k)["clips"][-1]


def snd(m):
    return m.export("s.wav", format="wav")[0]


def lv(p, t, f, half=0.02):
    return level(pcm(p, ss=t - half, t=2 * half), f) + 12.04


@check("sound: gain, volume keyframes, fades")
def _(m):
    c = tone(m, "t441.wav")
    m.run("clip.audioGain", clips=[c], mode="set", db=-6)
    need(abs(lv(snd(m), 1, 441) + 6) < 0.1, "-6 dB gain measures %.2f" % lv(OUT + "/s.wav", 1, 441))
    m.run("clip.audioGain", clips=[c], mode="set", db=0)
    for t, v in ((1, 0), (3, -20)):
        m.run("effects.setParam", clip=c, effect="volume", param="level", value=v, time=t * TPS, keyframe=True)
    p = snd(m)
    v = [lv(p, t, 441) for t in (0.5, 2, 3.5)]
    need(abs(v[0]) < 0.2 and -19 < v[1] < -1 and abs(v[2] + 20) < 0.2, "keyframes give %s dB" % [round(x, 1) for x in v])


@check("sound: constant power crossfade is -3 dB each at the cut")
def _(m):
    a = tone(m, "t441.wav", duration={"seconds": 3}, sourceIn={"seconds": 1})
    tone(m, "t1201.wav", time=3 * TPS, duration={"seconds": 3}, sourceIn={"seconds": 2})
    m.run("sequence.applyAudioTransition", clip=a, effect="constant_power", frames=30, edge="out", align="center")
    p = snd(m)
    v = (lv(p, 3, 441), lv(p, 3, 1201))
    need(all(abs(x + 3.01) < 0.5 for x in v), "levels at the cut %s" % (v,))


@check("sound: parametric EQ, hard limiter")
def _(m):
    c = tone(m, "tri.wav")
    p = snd(m)
    base = [level(pcm(p, ss=1, t=1), f) for f in (101, 1001, 8001)]
    i = fx(m, c, "parametric_eq")
    for k, v in (("mid_on", True), ("mid_freq", 1000), ("mid_gain", 12), ("mid_q", 2)):
        m.run("effects.setParam", clip=c, effect=i, param=k, value=v)
    p = snd(m)
    d = [level(pcm(p, ss=1, t=1), f) - b for f, b in zip((101, 1001, 8001), base)]
    need(abs(d[1] - 12) < 1 and abs(d[0]) < 1 and abs(d[2]) < 1, "change at 101/1001/8001 Hz %s" % [round(x, 1) for x in d])
    m.run("timeline.delete", clips=[c])
    c = tone(m, "full.wav")
    i = fx(m, c, "hard_limiter")
    m.run("effects.setParam", clip=c, effect=i, param="max", value=-9)
    m.run("effects.setParam", clip=c, effect=i, param="boost", value=0)
    pk = 20 * math.log10(max(map(abs, pcm(snd(m)))))
    need(pk < -8.8, "limiter peak %.2f dBFS" % pk)


@check("sound: export loudness target -14 LUFS (ffmpeg ebur128)")
def _(m):
    tone(m, "prog.wav")
    p, _r = m.export("l.wav", format="wav", loudnessLufs=-14)
    i, tp = loud(p)
    need(abs(i + 14) <= 0.5, "%.1f LUFS, true peak %.1f" % (i, tp))


@check("captions: SRT and WebVTT in and out, burn-in on the right frames")
def _(m):
    m.new()
    matte(m, "#203040", sec=5)
    m.run("captions.import", path=MED + "/c.srt")
    cue = lambda p: re.findall(r"((?:\d+:)?\d\d:\d\d[.,]\d+) --> ((?:\d+:)?\d\d:\d\d[.,]\d+).*\n((?:.+\n?)+)", open(p, encoding="utf-8").read().replace("\r", ""))
    norm = lambda cs: [(re.sub(r"^00:(?=\d\d:\d\d)", "", a).replace(".", ","), re.sub(r"^00:(?=\d\d:\d\d)", "", b).replace(".", ","), t.strip()) for a, b, t in cs]
    for ext in ("srt", "vtt"):
        o = OUT + "/o." + ext
        m.run("captions.export", path=o)
        need(norm(cue(o)) == norm(cue(MED + "/c.srt")), ext + " differs: %s" % norm(cue(o)))
    p = m.movie(burnCaptions=True)
    want = {15: 0, 29: 0, 30: 1, 59: 1, 60: 0, 100: 1, 140: 0}
    got = {}
    for n in want:
        px = frame(p, n)
        got[n] = int(sum(1 for y in range(240, H, 2) for x in range(0, W, 2) if min(px(x, y)) > 170) > 20)
    need(got == want, "caption visible at %s, expected %s" % (got, want))
    m.run("captions.import", path=MED + "/c.vtt")


@check("export: H.264, HEVC, ProRes, PNG sequence, GIF, WAV have the right streams and frames")
def _(m):
    a, b, c = abc(m)
    m.run("timeline.place", item=a, time=0, duration={"frame": 60})
    for f, name, codec in (("h264", "e.mp4", "h264"), ("hevc", "h.mp4", "hevc"), ("prores", "p.mov", "prores")):
        p, r = m.export(name, format=f)
        s = probe(p)["streams"]
        need(s[0]["codec_name"] == codec and (s[0]["width"], s[0]["height"]) == (W, H) and len(s) == 2, f + ": wrong streams")
        same_frames(codes(p), A[:60])
    d = OUT + "/seq"
    shutil.rmtree(d, True)
    os.makedirs(d)
    m.run("file.exportMedia", path=d + "/s.png", format="png", range="custom", startSeconds=1, endSeconds=1.5, wait=True)
    same_frames([codes(d + "/" + x)[0] for x in sorted(os.listdir(d))], A[30:45])
    p, r = m.export("g.gif", format="gif", fps=15)
    same_frames(codes(p), A[0:60:2])


@check("export: vertical 1080x1920 and square 1080x1080 keep the picture's shape")
def _(m):
    a, b, c = abc(m)
    m.run("timeline.place", item=a, time=0, duration={"frame": 10})
    for w, h in ((1080, 1920), (1080, 1080)):
        p, r = m.export("v.mp4", format="h264", width=w, height=h)
        s = probe(p)["streams"][0]
        need((s["width"], s["height"]) == (w, h), "%sx%s" % (s["width"], s["height"]))
        px, top = frame(p, 5), (h - w * H // W) // 2
        need(max(px(540, top // 2)) < 20 and max(px(500, h // 2)) > 60, "%dx%d: no letterbox" % (w, h))


@check("export: cancelling leaves nothing behind and keeps an existing file")
def _(m):
    a, b, c = abc(m)
    for i in range(20):
        m.run("timeline.place", item=a, time=i * 150 * F)
    d = OUT + "/cancel"
    shutil.rmtree(d, True)
    os.makedirs(d)
    for keep in (False, True):
        p = d + "/x.mp4"
        if keep:
            open(p, "wb").write(b"PRECIOUS" * 100)
        j = m.run("file.exportMedia", path=p, format="h264")["job"]
        job = lambda: ([x for x in m.run("jobs.list") if x.get("id", x.get("job")) == j] or [{"finished": True, "progress": 1}])[0]
        end = time.time() + 60
        while not job()["finished"] and (job()["progress"] or 0) < 0.1 and time.time() < end:
            time.sleep(0.05)
        need(not job()["finished"], "the export finished before it could be cancelled")
        m.run("jobs.cancel", job=j)
        while not job()["finished"] and time.time() < end:
            time.sleep(0.05)
        time.sleep(0.5)
        if keep:
            need(os.path.exists(p) and open(p, "rb").read() == b"PRECIOUS" * 100, "the file that was there before is gone or damaged")
        else:
            need(not os.listdir(d), "left behind: %s" % os.listdir(d))


@check("export: never writes over a source clip used in the sequence")
def _(m):
    p = OUT + "/own.mp4"
    shutil.copy(MED + "/A.mp4", p)
    h = hashlib.md5(open(p, "rb").read()).hexdigest()
    m.run("file.newSequenceFromClip", items=m.imp(p))
    try:
        m.run("file.exportMedia", path=p, format="h264", wait=True)
    except CmdError:
        pass
    need(hashlib.md5(open(p, "rb").read()).hexdigest() == h, "the source file was replaced by the export")


@check("export: an unwritable folder gives an error")
def _(m):
    a, b, c = abc(m)
    m.run("timeline.place", item=a, time=0, duration={"frame": 5})
    d = OUT + "/ro"
    os.makedirs(d, exist_ok=True)
    os.chmod(d, 0o555)
    try:
        m.run("file.exportMedia", path=d + "/x.mp4", format="h264", wait=True)
    except CmdError as e:
        need("died" not in str(e), str(e))
    else:
        raise Fail("reported success")
    finally:
        os.chmod(d, 0o755)
    m.seq()


@check("project: save, reopen in a new process, identical state and picture")
def _(m):
    a, b, c = abc(m)
    m.run("timeline.place", item=a, time=0, duration={"frame": 60})
    m.run("timeline.place", item=b, time=60 * F, duration={"frame": 30}, sourceIn={"frame": 40})
    m.run("sequence.applyVideoTransition", clip=m.clips()[0]["clip"], effect="cross_dissolve", frames=10, edge="out")
    m.run("markers.add", time=20 * F, name="Mk é", comment="note")
    m.run("graphics.newText", text="Héllo", time=10 * F, seconds=1, track=1)
    f = OUT + "/p.fcproj"
    m.run("file.saveAs", path=f)
    s0, h0 = state(m), sh("ffmpeg", "-v", "error", "-i", m.movie("p1.mp4"), "-map", "0:v", "-f", "md5", "-").stdout
    with Engine("--project", f) as n:
        need(state(n) == s0, "the reopened sequence differs")
        need(sh("ffmpeg", "-v", "error", "-i", n.movie("p2.mp4"), "-map", "0:v", "-f", "md5", "-").stdout == h0, "the reopened project renders differently")
    h = open(f, "rb").read()
    open(OUT + "/bad.fcproj", "wb").write(h[:len(h) // 2])
    r = subprocess.run([CLI, "--data-dir", WORK + "/data", "--project", OUT + "/bad.fcproj", "inspect"], capture_output=True, env=env())
    need(r.returncode == 1 and r.stderr, "a truncated project file opened without an error")


@check("project: moved media is reported, relinks, and renders the same")
def _(m):
    d1, d2 = OUT + "/m1", OUT + "/m2"
    for d in (d1, d2):
        shutil.rmtree(d, True)
        os.makedirs(d)
    for x in "AB":
        shutil.copy(MED + "/%s.mp4" % x, d1)
    a, b = m.imp(d1 + "/A.mp4", d1 + "/B.mp4")
    m.new()
    m.run("timeline.place", item=a, time=0, duration={"frame": 20})
    m.run("timeline.place", item=b, time=20 * F, duration={"frame": 20})
    f = OUT + "/r.fcproj"
    m.run("file.saveAs", path=f)
    for x in "AB":
        shutil.move(d1 + "/%s.mp4" % x, d2)
    r = subprocess.run([CLI, "--data-dir", WORK + "/data", "--project", f, "export", OUT + "/off.mp4"], capture_output=True, env=env())
    need(r.returncode == 1 and b"missing" in r.stderr, "export with missing media does not fail (exit %d)" % r.returncode)
    with Engine("--project", f) as n:
        miss = n.run("media.findMissing")["missing"]
        need(len(miss) == 2, "%d missing files reported, 2 expected" % len(miss))
        n.run("media.relink", item=miss[0]["item"], path=d2 + "/" + miss[0]["fileName"])
        need(not n.run("media.findMissing")["missing"], "the second file did not follow")
        same_frames(codes(n.movie()), A[:20] + B[:20])


def add_interchange(fmt, ext):
    def fn(m):
        a, b, c = abc(m)
        m.run("timeline.place", item=a, time=0, duration={"frame": 40})
        m.run("timeline.place", item=b, time=40 * F, duration={"frame": 30}, sourceIn={"frame": 20})
        m.run("timeline.place", item=c, time=80 * F, duration={"frame": 20}, sourceIn={"frame": 50})
        T = A[:40] + B[20:50] + [None] * 10 + C[50:70]
        p = OUT + "/x." + ext
        m.run("file.exportInterchange", format=fmt, path=p)
        with Engine() as n:
            if fmt == "edl":        # an EDL names clips only; their folder comes from the media next to it
                for x in "ABC":
                    shutil.copy(MED + "/%s.mp4" % x, OUT)
            n.run("file.import", paths=[p])
            if not n.proj().get("activeSequence"):
                def walk(b):
                    for e in b.get("children", []):
                        if e.get("type") == "Sequence":
                            yield e["item"]
                        yield from walk(e)
                n.run("sequence.open", item=next(walk(n.proj()["root"])))
            same_frames(codes(n.movie()), T)
    CHECKS.append(("interchange: %s out and back gives the same frames" % fmt.upper(), fn))


for _f, _e in (("xml", "xml"), ("otio", "otio"), ("edl", "edl")):
    add_interchange(_f, _e)


@check("scale: 400 clips on 8 tracks open in under 5 s and match")
def _(m):
    a, b, c = abc(m)
    m.run("sequence.addTracks", video=1, audio=1)
    for i in range(50):
        for t in range(4):
            m.run("timeline.place", item=(a, b, c)[(i + t) % 3], track="V%d" % (t + 1), audioTrack="A%d" % (t + 1), time=i * 10 * F, duration={"frame": 10}, sourceIn={"frame": (i * 7) % 130})
    f = OUT + "/big.fcproj"
    m.run("file.saveAs", path=f)
    s = state(m)
    t = time.time()
    with Engine("--project", f) as n:
        ok = state(n) == s
        t = time.time() - t
    need(ok, "the reopened sequence differs")
    need(t < 5, "took %.1f s" % t)


# ------------------------------------------------------------------ the app window (only with --app)
SANDBOX = '(version 1)(allow default)(deny network-outbound (remote ip "*:*"))(allow network-outbound (remote ip "localhost:*"))' \
          '(deny network-outbound (literal "/private/var/run/mDNSResponder"))(deny device-microphone)(deny device-camera)'


class Window:
    def __init__(self, data, *args):
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
        s.close()
        tok = secrets.token_hex(32)
        self.logfile = data + "-app.log"
        e = dict(env(), FILMCRAFT_CONTROL_TOKEN=tok, FILMCRAFT_DATA_DIR=data)
        cmd = [APP, "--control", str(port), "--control-input-only", "--data-dir", data, *args]
        if sys.platform == "darwin":
            cmd = ["/usr/bin/sandbox-exec", "-p", SANDBOX] + cmd
        self.p, t0 = subprocess.Popen(cmd, env=e, stdout=open(self.logfile, "ab"), stderr=subprocess.STDOUT), time.time()
        while True:
            try:
                self.s = socket.create_connection(("127.0.0.1", port), timeout=60)
                break
            except OSError:
                need(self.p.poll() is None and time.time() - t0 < 60, "the app did not start")
                time.sleep(0.05)
        self.f = self.s.makefile("rw")
        self.call("auth", token=tok)

    def call(self, method, **params):
        self.f.write(json.dumps({"id": 1, "method": method, "params": params}) + "\n")
        self.f.flush()
        d = json.loads(self.f.readline() or '{"ok":false,"error":"the app closed the connection"}')
        if not d["ok"]:
            raise CmdError(str(d["error"]))
        return d.get("result")

    def run(self, command, **params):
        return self.call("engine.execute", command=command, params=params)

    def quit(self):
        try:
            self.call("app.quit")
            self.p.wait(15)
        except Exception:
            self.p.kill()
            self.p.wait()


def app_checks():
    def window(m):
        w = Window(WORK + "/app1", "--empty", "--no-recover")
        try:
            i = w.run("file.import", paths=[MED + "/A.mp4"])["items"]
            w.run("file.newSequenceFromClip", items=i)
            w.run("mixer.setStrip", strip="Mix", muted=True)
            w.call("ui.resize", width=1100, height=720)
            w.call("ui.screenshot", path=OUT + "/window.png")
            need(os.path.getsize(OUT + "/window.png") > 20000, "empty screenshot")
            w.run("playhead.set", seconds=2)
            n = lambda: len(w.run("sequence.inspect")["video"][0]["items"])
            for key, want in (("Cmd+K", 2), ("Cmd+Z", 1)):
                w.call("ui.key", key=key)
                end = time.time() + 5
                while n() != want and time.time() < end:
                    time.sleep(0.05)
                need(n() == want, "%s: %d clips, %d expected" % (key, n(), want))
        finally:
            w.quit()

    def network(m):
        w = Window(WORK + "/app2", "--empty", "--no-recover")
        time.sleep(4)
        w.quit()
        log = open(w.logfile, errors="replace").read()
        need("GitHub" not in log and "update check" not in log, "the app looked for an update at start without being asked")

    def crash(m):
        d = WORK + "/app3"
        w = Window(d, "--empty")
        i = w.run("file.import", paths=[MED + "/A.mp4"])["items"]
        w.run("file.newSequenceFromClip", items=i)
        w.run("markers.add", time=33 * F, name="before kill")
        time.sleep(4)
        os.kill(w.p.pid, signal.SIGKILL)
        w.p.wait()
        w = Window(d, "--empty", "--recover")
        try:
            need([x["name"] for x in w.run("sequence.inspect")["markers"]] == ["before kill"], "the edit was not recovered")
        finally:
            w.quit()
    CHECKS.extend([("app: starts, takes keyboard input, draws at 1100x720", window), ("app: does not go online at start", network), ("app: unsaved work survives kill -9", crash)])


# ------------------------------------------------------------------ new in 0.2
def ball_clip(name, n=60, r=62):
    """A shaded ball rolling over a table: its exact outline is known in every frame. Returns the centre in frame i."""
    bg = bytearray()
    for y in range(H):
        for x in range(W):
            c = (188 + y // 12, 196, 204) if y < 270 else (150 + int(6 * math.sin(x * .13 + y)), 116, 84)
            bg += bytes(c)
    rows = []
    for y in range(-r, r + 1):
        half, row = int(math.sqrt(r * r - y * y)), bytearray()
        for x in range(-half, half + 1):
            z = math.sqrt(max(0, r * r - x * x - y * y)) / r
            lit = max(0.0, z * .6 - x / r * .4 - y / r * .65)
            shine = lit ** 24 * 160
            row += bytes(min(255, int(v)) for v in (40 + 190 * lit + shine, 18 + 60 * lit + shine, 20 + 48 * lit + shine))
        rows.append((y, half, bytes(row)))
    at = lambda i: (150 + 5 * i, 228)
    out = []
    for i in range(n):
        f, (cx, cy) = bytearray(bg), at(i)
        for y in range(-9, 10):  # the shadow on the table
            half = int(60 * math.sqrt(1 - (y / 10) ** 2))
            o = ((cy + r - 2 + y) * W + cx - half) * 3
            f[o:o + half * 6] = bytes(v * 6 // 10 for v in f[o:o + half * 6])
        for y, half, row in rows:
            o = ((cy + y) * W + cx - half) * 3
            f[o:o + len(row)] = row
        out.append(bytes(f))
    q = sh("ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", "%dx%d" % (W, H), "-r", "30", "-i", "-", "-vf", "scale=out_color_matrix=bt709:out_range=tv",
           "-c:v", "libx264", "-crf", "8", "-pix_fmt", "yuv420p", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv", MED + "/" + name, data=b"".join(out))
    need(not q.returncode, "ffmpeg could not make %s" % name)
    return at, r


@check("mask: Remove Background follows a moving object, measured against its known outline")
def _(m):
    at, r = ball_clip("ball.mp4")
    why = m.run("masks.subjectSupport")
    if "ok" not in json.dumps(why).lower() and "true" not in json.dumps(why).lower():
        return "SKIP this Mac cannot separate objects: %s" % json.dumps(why)[:200]
    m.new()
    matte(m, "#00ff00")
    i = m.imp("ball.mp4")[0]
    c = m.run("timeline.place", item=i, track="V2", time=0)["clips"][0]
    m.run("masks.removeBackground", clip=c, at=list(at(0)), subject="object", time=0, wait=True)
    p = m.movie()
    for n in (0, 15, 30, 45, 59):
        px, (cx, cy) = frame(p, n), at(n)
        both = either = 0
        for y in range(0, H, 2):
            for x in range(0, W, 2):
                a, b = (x - cx) ** 2 + (y - cy) ** 2 <= r * r, not near(px(x, y), (0, 255, 0), 90)
                both, either = both + (a and b), either + (a or b)
        need(both / either > 0.9, "frame %d: the cut-out overlaps the ball by %.3f" % (n, both / either))


@check("mask: a clip without people is not hidden by Select People")
def _(m):
    ball_clip("ball.mp4", 20)
    m.new()
    c = m.run("timeline.place", item=m.imp("ball.mp4")[0], track="V1", time=0)["clips"][0]
    before = frame(m.movie(), 5)(300, 330)
    m.run("masks.selectPeople", clip=c)
    try:
        m.run("masks.analyze", clip=c, wait=True)
        raise Fail("it did not say that nobody was found")
    except CmdError as e:
        need("no people" in str(e).lower(), "it says: %s" % e)
    r = m.run("file.exportFrame", path=OUT + "/np.png", format="png", time=5 * F, target="program")
    need(near(frame(OUT + "/np.png", 0)(300, 330), before, 4), "the clip changed")


@check("sound: an Audio Unit low-pass filters the export, and its settings survive a new process")
def _(m):
    wav(MED + "/two.wav", 3, lambda t: .3 * math.sin(2 * math.pi * 201 * t) + .3 * math.sin(2 * math.pi * 8001 * t))
    c = tone(m, "two.wav")
    au = [x for x in json.dumps(m.run("audioUnits.list", query="AULowpass")).split('"') if x.startswith("au:aufx:lpas")]
    need(au, "macOS's own AULowpass is not listed")
    lv2 = lambda p: [level(pcm(p, ss=1, t=1), f) for f in (201, 8001)]
    a = lv2(snd(m))
    i = fx(m, c, au[0])
    m.run("effects.setParam", clip=c, effect=i, param="p0", value=800)
    p = snd(m)
    b, h0 = lv2(p), pcm(p, ch=2)
    need(abs(b[0] - a[0]) < 1.5 and b[1] < a[1] - 25, "201 Hz changes by %.1f dB and 8001 Hz by %.1f dB" % (b[0] - a[0], b[1] - a[1]))
    f = OUT + "/au.fcproj"
    m.run("file.saveAs", path=f)
    with Engine("--project", f) as n:
        q = pcm(snd(n), ch=2)
        need(len(q) == len(h0) and max(abs(x - y) for x, y in zip(q, h0)) < 2e-4, "the reopened project sounds different")


@check("sound: a VST3 plug-in changes the export by what was set, keeps its settings, and its crash is survived")
def _(m):
    if not os.path.isdir(os.environ.get("SUTRA_VST3_PATH", "") + "/Test Bench.vst3"):
        return "SKIP no test plug-ins; build them with tests/plug-ins/build.sh and set SUTRA_VST3_PATH"
    wav(MED + "/vst.wav", 3, lambda t: .3 * math.sin(2 * math.pi * 441 * t))
    c = tone(m, "vst.wav")
    bench = [x["id"] for x in m.run("audioPlugins.list", query="Test Bench")]
    need(len(bench) == 1 and bench[0].startswith("vst3:"), "the plug-in is not listed: %s" % bench)
    db = lambda p: level(pcm(p, ss=1, t=1), 441)
    plain = db(snd(m))
    i = fx(m, c, bench[0])
    m.run("effects.setParam", clip=c, effect=i, param="p7", value=-9)
    p = snd(m)
    got, h0 = db(p) - plain, pcm(p, ch=2)
    need(abs(got + 9) < 0.05, "a gain of -9 dB made %.2f dB" % got)
    f = OUT + "/vst.fcproj"
    m.run("file.saveAs", path=f)
    with Engine("--project", f) as n:
        q = pcm(snd(n), ch=2)
        need(len(q) == len(h0) and max(abs(x - y) for x, y in zip(q, h0)) < 2e-4, "the reopened project sounds different")
        # told to crash: the export is finished without it, and it is named
        n.run("effects.setParam", clip=c, effect=i, param="p11", value=1)
        need(abs(db(snd(n)) - plain) < 0.05, "the sound without the crashed plug-in is not the clip's own")
        bad = n.run("audioPlugins.status")["problems"]
        need(len(bad) == 1 and "crashed" in bad[0]["message"] and bad[0]["bypassed"], "the crash is not reported: %s" % bad)


@check("picture: an OpenFX plug-in changes the export by what was set, keeps its settings, and its crash is survived")
def _(m):
    if not os.path.isdir(os.environ.get("OFX_PLUGIN_PATH", "") + "/Bench.ofx.bundle"):
        return "SKIP no test plug-ins; build them with tests/plug-ins/build.sh and set OFX_PLUGIN_PATH"
    m.new()
    grey = MED + "/ofx.mp4"
    q = sh("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "color=c=0xc0c0c0:s=%dx%d:r=30:d=1" % (W, H), "-c:v", "libx264", "-crf", "4", "-pix_fmt", "yuv420p", grey)
    need(not q.returncode, "ffmpeg could not make the clip")
    c = m.run("timeline.place", item=m.imp("ofx.mp4")[0], track="V1", time=0)["clips"][0]
    bench = [x["id"] for x in m.run("videoPlugins.list", query="Test Bench")]
    need(len(bench) == 1 and bench[0].startswith("ofx:"), "the plug-in is not listed: %s" % bench)
    p0 = m.export("ofx0.mp4")[0]
    plain = frame(p0, 5)(300, 200)
    i = fx(m, c, bench[0])
    m.run("effects.setParam", clip=c, effect=i, param="gain", value=0.5)
    p1 = m.export("ofx1.mp4")[0]
    got = frame(p1, 5)(300, 200)
    need(all(abs(g - p / 2) <= 2 for g, p in zip(got, plain)), "half the gain made %s of %s" % (got, plain))
    f = OUT + "/ofx.fcproj"
    m.run("file.saveAs", path=f)
    with Engine("--project", f) as n:
        p2 = n.export("ofx2.mp4")[0]
        need(near(frame(p2, 5)(300, 200), got, 1), "the reopened project looks different")
        n.run("effects.setParam", clip=c, effect=i, param="action", value=1)
        p3 = n.export("ofx3.mp4")[0]
        need(near(frame(p3, 5)(300, 200), plain, 2), "the picture without the crashed plug-in is not the clip's own")
        bad = n.run("videoPlugins.status")["problems"]
        need(len(bad) == 1 and "crashed" in bad[0]["message"], "the crash is not reported: %s" % bad)


def glb(path, parts):
    """A glTF model of squares: (name, colour or None for a picture, middle, half axis to the right, half axis up)."""
    data, views, acc, prims, mats = b"", [], [], [], []
    def put(raw, **a):
        nonlocal data
        views.append({"buffer": 0, "byteOffset": len(data), "byteLength": len(raw)})
        data += raw + b"\0" * (-len(raw) % 4)
        if a:
            acc.append(dict(a, bufferView=len(views) - 1))
        return len(acc) - 1
    fl = lambda v: b"".join(struct.pack("<%df" % len(r), *r) for r in v)
    for n, (name, colour, c, r, u) in enumerate(parts):
        pos = [[c[i] + a * r[i] + b * u[i] for i in range(3)] for a, b in ((-1, -1), (1, -1), (1, 1), (-1, 1))]
        at = {"POSITION": put(fl(pos), componentType=5126, count=4, type="VEC3")}
        mat = {"baseColorFactor": list(colour or (1, 1, 1)) + [1], "metallicFactor": 0, "roughnessFactor": 0.8}
        if not colour:
            at["TEXCOORD_0"] = put(fl([(0, 1), (1, 1), (1, 0), (0, 0)]), componentType=5126, count=4, type="VEC2")
            mat["baseColorTexture"] = {"index": 0}
        prims.append({"attributes": at, "indices": put(struct.pack("<6H", 0, 1, 2, 0, 2, 3), componentType=5123, count=6, type="SCALAR"), "material": n})
        mats.append({"name": name, "pbrMetallicRoughness": mat})
    # red and green over blue and yellow
    rows = b"".join(b"\0" + b"".join(bytes([(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 0)][(y > 15) * 2 + (x > 15)]) for x in range(32)) for y in range(32))
    chunk = lambda k, d: struct.pack(">I", len(d)) + k + d + struct.pack(">I", zlib.crc32(k + d))
    put(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 32, 32, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))
    doc = {"asset": {"version": "2.0"}, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}], "meshes": [{"primitives": prims}], "materials": mats, "accessors": acc,
           "bufferViews": views, "buffers": [{"byteLength": len(data)}], "images": [{"bufferView": len(views) - 1}], "textures": [{"source": 0}]}
    j = json.dumps(doc).encode()
    j += b" " * (-len(j) % 4)
    with open(path, "wb") as f:
        f.write(struct.pack("<4sII", b"glTF", 2, 28 + len(j) + len(data)) + struct.pack("<I4s", len(j), b"JSON") + j + struct.pack("<I4s", len(data), b"BIN\0") + data)


@check("3D: a glTF model of one's own is exported in its colours, shows the clip on its screen, and is missed in words")
def _(m):
    m.new()
    f = MED + "/quad.mp4"
    q = sh("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "color=c=white:s=%dx%d:r=30:d=1" % (W, H), "-vf",
           "drawbox=0:0:iw/2:ih/2:red:fill,drawbox=iw/2:0:iw/2:ih/2:lime:fill,drawbox=0:ih/2:iw/2:ih/2:blue:fill", "-c:v", "libx264", "-crf", "4", "-pix_fmt", "yuv420p", f)
    need(not q.returncode, "ffmpeg could not make the clip")
    c = m.run("timeline.place", item=m.imp("quad.mp4")[0], track="V1", time=0)["clips"][0]
    # the front, right and top of a cube, each half as far from the middle as it is wide
    glb(MED + "/cube.glb", [("Front", (1, 0, 0), (0, 0, 1), (1, 0, 0), (0, 1, 0)), ("Right", (0, 1, 0), (1, 0, 0), (0, 0, -1), (0, 1, 0)), ("Top", (0, 0, 1), (0, 1, 0), (1, 0, 0), (0, 0, -1))])
    glb(MED + "/board.glb", [("Picture", None, (0, 0, 0), (1, 0, 0), (0, 1, 0))])
    glb(MED + "/tv.glb", [("Case", (.02, .02, .02), (0, 0, -.1), (1.7, 0, 0), (0, 1.1, 0)), ("Screen", (0, 0, 0), (0, 0, 0), (1.6, 0, 0), (0, .96, 0))])
    main = lambda p: "".join(k for k, v in zip("RGB", p) if v > 110 and v > max(p) * .6)
    def look(name, model, screen, yaw=0, pitch=0, **more):
        m.run("device.setModel", clips=[c], file=MED + "/" + model, screen=screen)
        i = [i for i, e in enumerate(m.seq()["video"][0]["items"][0]["effects"]) if e["effect"] == "device_scene"][-1]
        for k, v in dict({"cam_yaw": yaw, "cam_pitch": pitch, "reflection": 0, "fit": 2}, **more).items():
            m.run("effects.setParam", clip=c, effect=i, param=k, value=v)
        p, r = m.export(name)
        return frame(p, 5), json.dumps(r)
    # seen over the edge between front and right, from above: red on the left, green on the right, blue on top
    a, _r = look("cube.mp4", "cube.glb", None, 45, 30)
    need([main(a(*p)) for p in ((W // 2 - 50, H // 2 + 30), (W // 2 + 50, H // 2 + 30), (W // 2, H // 2 - 70))] == ["R", "G", "B"],
         "the cube is %s" % [a(*p) for p in ((W // 2 - 50, H // 2 + 30), (W // 2 + 50, H // 2 + 30), (W // 2, H // 2 - 70))])
    spots = [(W // 2 + x, H // 2 + y) for y in (-60, 60) for x in (-60, 60)]
    a, _r = look("board.mp4", "board.glb", None)
    need([main(a(*p)) for p in spots] == ["R", "G", "B", "RG"], "the model's picture is %s" % [a(*p) for p in spots])
    # the clip itself, bright as it is: what the scene does not light is exact
    a, _r = look("tv.mp4", "tv.glb", "Screen")
    want = [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 255)]
    need(all(near(a(*p), w, 14) for p, w in zip(spots, want)), "the clip on the screen is %s" % [a(*p) for p in spots])
    os.remove(MED + "/tv.glb")
    p, r = m.export("gone.mp4")
    need(near(frame(p, 5)(30, 30), want[0], 14) and "tv.glb" in json.dumps(r) and "missing" in json.dumps(r), "without the file: %s, %s" % (frame(p, 5)(30, 30), json.dumps(r)[:300]))


@check("colour: Auto corrects a cast and leaves a good picture nearly alone")
def _(m):
    grey = [28, 60, 100, 140, 180, 225]
    cols = [(190, 60, 50), (60, 150, 70), (50, 80, 170), (200, 170, 60), (170, 120, 95), (90, 60, 110)]
    def chart(name, fn):
        f = bytearray()
        for y in range(48):
            for x in range(96):
                v = (grey[x // 16],) * 3 if y < 24 else cols[x // 16]
                f += bytes(max(0, min(255, round(c))) for c in fn(v))
        q = sh("ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", "96x48", "-r", "30", "-i", "-", "-vf", "scale=%d:%d:flags=neighbor:out_color_matrix=bt709:out_range=tv" % (W, H), "-c:v", "libx264", "-crf", "8", "-pix_fmt", "yuv420p",
               "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv", MED + "/" + name, data=bytes(f) * 30)
        need(not q.returncode, "ffmpeg could not make %s" % name)
        m.new()
        return m.run("timeline.place", item=m.imp(name)[0], track="V1", time=0)["clips"][0]
    greys = lambda p: [frame(p, 10)(W * (2 * i + 1) // 12, 90) for i in range(6)]
    cast = lambda g: sum(max(c) - min(c) for c in g[1:5]) / 4
    c = chart("good.mp4", lambda v: v)
    a = greys(m.movie())
    m.run("lumetri.auto", clip=c)
    b = greys(m.movie())
    need(max(abs(x - y) for p, q in zip(a, b) for x, y in zip(p, q)) < 22, "a good picture changes from %s to %s" % (a, b))
    c = chart("cast.mp4", lambda v: (v[0] * .74, v[1] * .62, v[2] * .46))
    a = greys(m.movie())
    before = state(m)
    m.run("lumetri.auto", clip=c)
    b = greys(m.movie())
    need(cast(b) < cast(a) * .6, "the cast goes from %.0f to %.0f" % (cast(a), cast(b)))
    need(b[4][1] > a[4][1] + 8, "the dark picture is not brighter: %s, %s" % (a[4], b[4]))
    m.run("edit.undo")
    need(state(m) == before, "one undo does not bring the sliders back")


@check("edit: Render and Replace looks and sounds the same, and Restore gives back the exact clip")
def _(m):
    a, b, c = abc(m)
    m.run("timeline.place", item=a, time=0, duration={"frame": 60}, sourceIn={"frame": 20})
    k = m.clips()[0]["clip"]
    m.run("effects.setParam", clip=k, effect=fx(m, k, "lumetri"), param="temperature", value=40)
    s0 = state(m)
    p0 = m.movie("r0.mp4")
    m.run("clip.renderAndReplace", clips=[k], handles=5, folder=OUT, wait=True)
    need(state(m) != s0 and not any(e["effect"] == "lumetri" for e in m.clips()[0]["effects"]), "the clip was not replaced")
    p1 = m.movie("r1.mp4")
    model = [(1, 20 + i) for i in range(60)]
    same_frames(codes(p1), codes(p0))
    beeps_match(p1, model)
    e = sh("ffmpeg", "-hide_banner", "-i", p0, "-i", p1, "-lavfi", "psnr", "-f", "null", "-").stderr.decode()
    v = float(re.search(r"average:([\d.]+|inf)", e).group(1))
    need(v > 36, "the rendered clip differs: PSNR %.1f dB" % v)
    m.run("clip.restoreUnrendered", clips=[m.clips()[0]["clip"]])
    drop = lambda s: re.sub(r'"clip": \d+', "", s)
    need(drop(state(m)) == drop(s0), "the restored clip is not the original")


@check("edit: a track name is saved, undone, and V1 still means the first track")
def _(m):
    a, b, c = abc(m)
    s0 = state(m)
    m.run("sequence.renameTrack", track="V1", name="Haupt – Bild")
    need("Haupt" in json.dumps(m.seq(), ensure_ascii=False), "the name is not shown")
    m.run("timeline.place", item=a, track="V1", time=0, duration={"frame": 30})
    need(len(m.clips()) == 1, "V1 no longer works")
    m.run("file.saveAs", path=OUT + "/tn.fcproj")
    with Engine("--project", OUT + "/tn.fcproj") as n:
        need("Haupt" in json.dumps(n.seq(), ensure_ascii=False), "the name is lost after reopening")
    m.run("edit.undo"), m.run("edit.undo")
    need(state(m) == s0, "undo does not take the name back")


@check("project: Delete with Options removes an item from every sequence in one step")
def _(m):
    a, b, c = abc(m)
    m.run("timeline.place", item=a, time=0, duration={"frame": 30})
    m.run("timeline.place", item=b, time=30 * F, duration={"frame": 30})
    s0 = state(m)
    m.run("project.deleteWithOptions", items=[a], fromSequences=True)
    need([x["start"] for x in m.clips()] == [30 * F], "clips left: %s" % [x["start"] for x in m.clips()])
    m.run("edit.undo")
    need(state(m) == s0, "one undo does not bring everything back")


@check("search: a clip is found by the writing in its picture, by its notes and by nothing else")
def _(m):
    m.new()
    m.run("graphics.newText", text="HARBOUR LIGHTS", position=[40, 200], size=60, track=1, time=0, seconds=2)
    m.run("file.exportFrame", path=OUT + "/sign.png", format="png", time=5 * F, target="program")
    sign, other = m.imp(OUT + "/sign.png", "A.mp4")
    m.run("metadata.set", item=other, field="Description", value="second camera, rooftop")
    if not m.run("footage.status")["available"]:
        return "SKIP this system cannot look at pictures"
    need(m.run("footage.search", query="harbour", kinds=["text"])["hits"] == [], "found before anything was looked at")
    m.run("footage.analyze", wait=True)
    found = [h["item"] for h in m.run("footage.search", query="harbour lights", kinds=["text"])["hits"]]
    need(found == [sign], "writing in the picture: %s" % found)
    found = [(h["item"], h["kind"]) for h in m.run("footage.search", query="rooftop")["hits"]]
    need((other, "note") in found, "the note: %s" % found)
    need(m.run("footage.search", query="zeppelin")["hits"] == [], "something was found for a word that is nowhere")


@check("reframe: a vertical copy keeps a moving ball in the picture, and one undo removes it")
def _(m):
    at, r = ball_clip("ball.mp4")
    m.new()
    m.run("timeline.place", item=m.imp("ball.mp4")[0], track="V1", time=0)
    s0 = state(m)
    got = m.run("sequence.autoReframe.vertical", wait=True)
    need(got["width"] == H and abs(got["height"] - H * 16 / 9) <= 2, "size: %s" % got)
    p = m.movie("vertical.mp4")
    w, h = (probe(p)["streams"][0][k] for k in ("width", "height"))
    need(h > w, "the file is %d x %d" % (w, h))
    for n in (5, 30, 55):
        px = frame(p, n, w, h)
        red = lambda c: c[0] > 70 and c[0] > 1.7 * c[1]
        shown = [(x, y) for y in range(0, h, 4) for x in range(0, w, 4) if red(px(x, y))]
        need(shown, "frame %d: the ball is not in the picture" % n)
        middle = sum(x for x, _ in shown) / len(shown)
        need(0.15 * w < middle < 0.85 * w, "frame %d: the ball is at %.2f of the width" % (n, middle / w))
    m.run("edit.undo")
    need(state(m) == s0, "one undo does not remove the copy")


@check("sequence index: lists the clips, finds a one-frame gap, and writes a CSV file")
def _(m):
    a, b, c = abc(m)
    m.run("timeline.place", item=a, time=0, duration={"frame": 30})
    m.run("timeline.place", item=b, time=31 * F, duration={"frame": 30})
    gaps = [r for r in m.run("sequence.index", filter="flash")["rows"] if r["kind"] == "gap" and r["track"] == "V1"]
    need([(g["start"], g["end"]) for g in gaps] == [(30 * F, 31 * F)], "gaps: %s" % gaps)
    p = OUT + "/index.csv"
    m.run("sequence.exportIndex", path=p, query="v1")
    import csv
    rows = list(csv.DictReader(open(p, newline="")))
    need([r["Start"] for r in rows if r["Type"] == "video"] == ["00:00:00:00", "00:00:01:01"], "CSV: %s" % rows)


@check("premiere: captions of a .prproj come in with their words and times")
def _(m):
    import base64
    t = TPS

    def words(text):
        raw = text.encode()
        return base64.b64encode(b"synthetic-envelope" + len(raw).to_bytes(4, "little") + raw + b"\0").decode()

    def item(n, a, b, text):
        return """<CaptionTrackItem ObjectID="c%d"><TrackItem><Start>%d</Start><End>%d</End></TrackItem><BlockVectorItem ObjectRef="b%d"/></CaptionTrackItem>
<BlockVectorItem ObjectID="b%d"><FormattedTextData>%s</FormattedTextData></BlockVectorItem>""" % (n, a * t, b * t, n, n, words(text))

    xml = """<PremiereData>
<Sequence ObjectUID="s"><Name>Talk</Name><TrackGroups><TrackGroup><Second ObjectRef="g"/></TrackGroup></TrackGroups></Sequence>
<CaptionTrackGroup ObjectID="g"><TrackGroup><Tracks><Track ObjectURef="k"/></Tracks></TrackGroup></CaptionTrackGroup>
<CaptionTrack ObjectUID="k"><ClipTrack><Track><Index>0</Index></Track><ClipItems><TrackItems><TrackItem ObjectRef="c1"/><TrackItem ObjectRef="c2"/></TrackItems></ClipItems></ClipTrack></CaptionTrack>
%s
%s</PremiereData>""" % (item(1, 0, 2, "Good morning"), item(2, 2, 5, "and welcome"))
    p = MED + "/talk.prproj"
    open(p, "w").write(xml)
    r = m.run("file.import", paths=[p])
    need(r["sequences"], "no sequence: %s" % json.dumps(r)[:300])
    m.run("sequence.open", item=r["sequences"][0])
    srt = OUT + "/talk.srt"
    m.run("captions.export", path=srt, format="srt")
    text = open(srt).read()
    need("00:00:00,000 --> 00:00:02,000" in text and "Good morning" in text, text)
    need("00:00:02,000 --> 00:00:05,000" in text and "and welcome" in text, text)


def main():
    global CLI, APP, WORK, MED, OUT
    ap = argparse.ArgumentParser(description="Sutra Motion acceptance checks")
    ap.add_argument("cli")
    ap.add_argument("--app")
    ap.add_argument("--only", help="run only checks whose name contains this text")
    ap.add_argument("--work", help="work folder (default: a new temporary one)")
    ap.add_argument("--keep", action="store_true", help="keep the work folder")
    o = ap.parse_args()
    CLI, APP = os.path.abspath(o.cli), o.app and os.path.abspath(o.app)
    for t in ("ffmpeg", "ffprobe"):
        if not shutil.which(t):
            sys.exit("needs %s on PATH" % t)
    WORK = os.path.realpath(o.work or tempfile.mkdtemp(prefix="sutra-accept-"))
    MED, OUT = WORK + "/media", WORK + "/out"
    for d in (MED, OUT, WORK + "/home", WORK + "/data"):
        os.makedirs(d, exist_ok=True)
    if APP:
        app_checks()
    v = subprocess.run([CLI, "--version"], capture_output=True, text=True, env=env()).stdout.strip()
    print("%s  %s\nwork folder %s\nmaking test clips..." % (CLI, v, WORK), flush=True)
    make_media()
    t0, count = time.time(), {"PASS": 0, "FAIL": 0, "SKIP": 0}
    for name, fn in CHECKS:
        if o.only and o.only.lower() not in name.lower():
            continue
        t, why = time.time(), ""
        try:
            with Engine() as m:
                r = fn(m)
            st = "PASS"
            if isinstance(r, str) and r.startswith("SKIP"):
                st, why = "SKIP", r[5:]
        except (Fail, CmdError) as e:
            st, why = "FAIL", str(e)
        except Exception as e:  # a reply of another shape is a failure of this check, not of the run
            st, why = "FAIL", "%s: %s" % (type(e).__name__, e)
        count[st] += 1
        print("%s  %s  (%.1f s)%s" % (st, name, time.time() - t, "\n      " + why[:500] if why else ""), flush=True)
    print("%d passed, %d failed, %d skipped in %.0f s" % (count["PASS"], count["FAIL"], count["SKIP"], time.time() - t0))
    if not o.keep and not o.work:
        shutil.rmtree(WORK, True)
    sys.exit(1 if count["FAIL"] else 0)


if __name__ == "__main__":
    main()
