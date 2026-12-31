"""Run web-platform-tests through Castilia and through Chromium and compare pass rates.

usage:
  python3 tools/wpt_bench.py collect WPT_ROOT OUT            # make OUT/reftests.json and OUT/harness.json
  python3 tools/wpt_bench.py chromium WPT_ROOT OUT [--jobs N]  # reference engine results (cached)
  python3 tools/wpt_bench.py castilia WPT_ROOT OUT [--jobs N] [--tag NAME]
  python3 tools/wpt_bench.py report OUT [--tag NAME] [--before TAG]

Reftests: a test passes when its screenshot equals its reference's screenshot in the *same*
engine (or differs, for rel=mismatch), honouring `<meta name=fuzzy>`. Castilia's output is an SVG
of its display list, rasterized by Chromium, so the comparison measures Castilia's layout and paint
commands, not its rasterizer. Harness tests: testharness.js results, counted per subtest.

The Chromium binary is taken from $CHROMIUM (chrome-headless-shell works).
"""

from __future__ import annotations

import argparse
import functools
import hashlib
import http.server
import json
import multiprocessing as mp
import os
import re
import socketserver
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WIDTH, HEIGHT = 800, 600
CASTILIA = Path(os.environ.get("CASTILIA_WPT") or ROOT / "target" / "release" / "examples" / "wpt")
REPORT_JS = (
    "add_completion_callback(function(tests,status){var o={status:status.status,message:status.message||null,tests:[]};"
    "for(var i=0;i<tests.length;i++)o.tests.push({name:tests[i].name,status:tests[i].status,message:tests[i].message?String(tests[i].message).slice(0,200):null});"
    "console.log('WPTRESULT '+JSON.stringify(o));});"
)
SKIP = re.compile(r"(\.sub\.|\.https\.|-manual|\.any\.|\.window\.|\.worker\.|/support/|/resources/|/reference/|/references/|-ref\.|-ref-|/print/|paged|-print|\.tentative\.)")
LINK = re.compile(r"<link\b[^>]*>", re.I)
ATTR = re.compile(r"""(\w[\w-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))""")
FUZZY = re.compile(r"""<meta\b[^>]*name\s*=\s*["']?fuzzy["']?[^>]*>""", re.I)

AREAS_HARNESS = os.environ.get("WPT_AREAS", "dom/nodes dom/events uievents html/semantics/forms html/editing").split()


def area_of(rel: str) -> str:
    parts = rel.split("/")
    if parts[0] == "css":
        return "/".join(parts[:2])
    if parts[0] in ("dom", "html"):
        return "/".join(parts[:3]) if parts[0] == "html" else "/".join(parts[:2])
    return parts[0]


def parse_fuzzy(text: str):
    """(maxDifference range, totalPixels range) from WPT's fuzzy meta, or None."""
    m = FUZZY.search(text)
    if not m:
        return None
    content = None
    for a in ATTR.finditer(m.group(0)):
        if a.group(1).lower() == "content":
            content = a.group(2) or a.group(3) or a.group(4)
    if not content:
        return None
    content = content.split(":")[-1]
    vals = []
    for part in content.split(";"):
        part = part.split("=")[-1].strip()
        lo, _, hi = part.partition("-")
        try:
            vals.append((int(lo), int(hi or lo)))
        except ValueError:
            return None
    return tuple(vals[:2]) if len(vals) >= 2 else None


def collect(wpt: Path, out: Path) -> None:
    out.mkdir(parents=True, exist_ok=True)
    reftests, harness = [], []
    for path in sorted(list(wpt.rglob("*.html")) + list(wpt.rglob("*.htm")) + list(wpt.rglob("*.xht"))):
        rel = path.relative_to(wpt).as_posix()
        if SKIP.search(rel) or rel.startswith(("resources/", "common/", "fonts/", "images/")):
            continue
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        refs = []
        for tag in LINK.findall(text):
            attrs = {a.group(1).lower(): (a.group(2) or a.group(3) or a.group(4) or "") for a in ATTR.finditer(tag)}
            rel_kind = attrs.get("rel", "").lower()
            if rel_kind in ("match", "mismatch") and attrs.get("href"):
                href = attrs["href"].split("#")[0].split("?")[0]
                target = (wpt / href.lstrip("/")) if href.startswith("/") else (path.parent / href)
                target = Path(os.path.normpath(target))
                if target.exists() and ".sub." not in target.name:
                    refs.append((rel_kind, target.relative_to(wpt).as_posix()))
        if refs:
            reftests.append({"test": rel, "refs": refs, "fuzzy": parse_fuzzy(text), "area": area_of(rel)})
        elif "testharness.js" in text and any(rel.startswith(a + "/") for a in AREAS_HARNESS):
            harness.append({"test": rel, "area": area_of(rel)})
    if (wpt / "acid/acid2/reftest.html").exists():
        reftests.append({"test": "acid/acid2/reftest.html", "refs": [["match", "acid/acid2/reference.html"]], "fuzzy": None, "area": "acid"})
    (out / "reftests.json").write_text(json.dumps(reftests))
    (out / "harness.json").write_text(json.dumps(harness))
    areas = {}
    for t in reftests:
        areas[t["area"]] = areas.get(t["area"], 0) + 1
    print(f"{len(reftests)} reftests, {len(harness)} harness tests")
    for a, n in sorted(areas.items(), key=lambda x: -x[1]):
        print(f"  {n:6} {a}")


# ---------------------------------------------------------------------------- servers / browsers

class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def end_headers(self):
        self.send_header("Cache-Control", "no-store")
        super().end_headers()


def serve(wpt: Path) -> int:
    Quiet.extensions_map = dict(Quiet.extensions_map, **{".xht": "application/xhtml+xml", ".js": "text/javascript", ".css": "text/css"})
    handler = functools.partial(Quiet, directory=str(wpt))
    srv = socketserver.ThreadingTCPServer(("127.0.0.1", 0), handler)
    srv.daemon_threads = True
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv.server_address[1]


def launch(playwright, port: int | None):
    exe = os.environ.get("CHROMIUM")
    args = ["--disable-lcd-text", "--font-render-hinting=none", "--no-sandbox", "--disable-gpu", "--disable-dev-shm-usage", "--hide-scrollbars"]
    if port:
        args.append(f"--host-resolver-rules=MAP web-platform.test 127.0.0.1:{port}")
    return playwright.chromium.launch(headless=True, executable_path=exe, args=args)


def png_digest(png: bytes) -> bytes:
    return png


# ---------------------------------------------------------------------------- reftest workers

def chromium_shots(job):
    """Screenshot each file at 800x600 in Chromium; return {rel: png bytes path}."""
    wpt, files, shot_dir = job
    from playwright.sync_api import sync_playwright
    port = serve(Path(wpt))
    results = {}
    with sync_playwright() as p:
        browser = launch(p, port)
        page = browser.new_page(viewport={"width": WIDTH, "height": HEIGHT}, device_scale_factor=1)
        for rel in files:
            dest = Path(shot_dir) / (hashlib.sha1(rel.encode()).hexdigest() + ".png")
            if dest.exists():
                results[rel] = str(dest)
                continue
            try:
                page.goto(f"http://web-platform.test:{port}/{rel}", wait_until="load", timeout=10000)
                page.evaluate("document.fonts ? document.fonts.ready.then(()=>0) : 0")
                page.wait_for_function("!document.documentElement.classList.contains('reftest-wait')", timeout=3000)
            except Exception:
                pass
            try:
                page.screenshot(path=str(dest))
                results[rel] = str(dest)
            except Exception:
                try:
                    page.close()
                except Exception:
                    pass
                page = browser.new_page(viewport={"width": WIDTH, "height": HEIGHT}, device_scale_factor=1)
        browser.close()
    return results


def castilia_shots(job):
    """Render each file with Castilia to SVG, rasterize the SVG in Chromium."""
    wpt, files, shot_dir = job
    from playwright.sync_api import sync_playwright
    raster = os.environ.get("WPT_RASTER") == "1"
    ext = "png" if raster else "svg"
    work = Path(tempfile.mkdtemp(prefix="cas-"))
    todo = [f for f in files]
    svgs = {}
    # render in chunks; a crash only loses the chunk's remaining files, which are retried one by one
    pending = list(todo)
    while pending:
        chunk, pending = pending[:40], pending[40:]
        lst = work / "list.txt"
        lst.write_text("\n".join(chunk) + "\n")
        for old in work.glob("[0-9]*." + ext):
            old.unlink()
        try:
            out = subprocess.run([str(CASTILIA), wpt, "raster" if raster else "reftest", str(lst), str(work)], capture_output=True, text=True, timeout=120).stdout
        except subprocess.TimeoutExpired as e:
            out = (e.stdout or b"").decode() if isinstance(e.stdout, bytes) else (e.stdout or "")
        done = set()
        for line in out.splitlines():
            if line.startswith("WPTDONE "):
                _, idx, rel, _ = line.split(" ", 3)
                svg = work / f"{idx}.{ext}"
                keep = work / ("k" + hashlib.sha1(rel.encode()).hexdigest() + "." + ext)
                if svg.exists():
                    svg.rename(keep)
                    svgs[rel] = keep
                done.add(rel)
            elif line.startswith("WPTERROR "):
                done.add(line.split(" ")[1])
        missing = [f for f in chunk if f not in done]
        if missing and len(chunk) > 1:
            # the process died on the first missing file: skip it, retry the rest
            pending = missing[1:] + pending
    results = {}
    if raster:
        import shutil
        for rel, png in svgs.items():
            dest = Path(shot_dir) / (hashlib.sha1(rel.encode()).hexdigest() + ".png")
            shutil.move(str(png), dest)
            results[rel] = str(dest)
        shutil.rmtree(work, ignore_errors=True)
        return results
    with sync_playwright() as p:
        browser = launch(p, None)
        page = browser.new_page(viewport={"width": WIDTH, "height": HEIGHT}, device_scale_factor=1)
        for rel, svg in svgs.items():
            dest = Path(shot_dir) / (hashlib.sha1(rel.encode()).hexdigest() + ".png")
            try:
                page.goto(svg.as_uri(), timeout=10000)
                page.screenshot(path=str(dest), clip={"x": 0, "y": 0, "width": WIDTH, "height": HEIGHT})
                results[rel] = str(dest)
            except Exception:
                page = browser.new_page(viewport={"width": WIDTH, "height": HEIGHT}, device_scale_factor=1)
        browser.close()
    return results


def compare(a: str | None, b: str | None, fuzzy):
    """True when the two screenshots match within the fuzzy allowance."""
    from PIL import Image, ImageChops
    if not a or not b:
        return None
    with Image.open(a) as ia, Image.open(b) as ib:
        ia = ia.convert("RGB")
        ib = ib.convert("RGB")
        if ia.size != ib.size:
            w, h = max(ia.width, ib.width), max(ia.height, ib.height)
            ca, cb = Image.new("RGB", (w, h), "white"), Image.new("RGB", (w, h), "white")
            ca.paste(ia)
            cb.paste(ib)
            ia, ib = ca, cb
        diff = ImageChops.difference(ia, ib)
        if diff.getbbox() is None:
            return True, 0, 0
        channels = diff.split()
        mx = ImageChops.lighter(ImageChops.lighter(channels[0], channels[1]), channels[2])
        hist = mx.histogram()
        maxd = max(i for i, n in enumerate(hist) if n)
        total = sum(hist[1:])
        if fuzzy:
            (dlo, dhi), (plo, phi) = fuzzy
            return (dlo <= maxd <= dhi and plo <= total <= phi), maxd, total
        return False, maxd, total


def run_reftests(engine: str, wpt: Path, out: Path, jobs: int, tag: str) -> None:
    tests = json.loads((out / "reftests.json").read_text())
    if os.environ.get("WPT_FILTER"):
        tests = [t for t in tests if re.search(os.environ["WPT_FILTER"], t["test"])]
    files = sorted({t["test"] for t in tests} | {r[1] for t in tests for r in t["refs"]})
    shot_dir = out / f"shots-{engine}-{tag}"
    shot_dir.mkdir(exist_ok=True)
    chunks = [files[i::jobs * 8] for i in range(jobs * 8)]
    worker = chromium_shots if engine == "chromium" else castilia_shots
    shots = {}
    with mp.Pool(jobs) as pool:
        for i, r in enumerate(pool.imap_unordered(worker, [(str(wpt), c, str(shot_dir)) for c in chunks])):
            shots.update(r)
            print(f"  {engine}: {i + 1}/{len(chunks)} chunks, {len(shots)} shots", file=sys.stderr)
    results = {}
    for t in tests:
        a = shots.get(t["test"])
        status, detail = "PASS", None
        for kind, ref in t["refs"]:
            c = compare(a, shots.get(ref), tuple(map(tuple, t["fuzzy"])) if t["fuzzy"] else None)
            if c is None:
                status = "ERROR"
                break
            ok, maxd, total = c
            if kind == "mismatch":
                ok = not ok and total > 0
            if not ok:
                status, detail = "FAIL", (ref, maxd, total)
                break
        results[t["test"]] = {"status": status, "area": t["area"], "detail": detail}
    (out / f"reftest-{engine}-{tag}.json").write_text(json.dumps(results, indent=0))
    summarize(results)


# ---------------------------------------------------------------------------- harness workers

def chromium_harness(job):
    wpt, files = job
    from playwright.sync_api import sync_playwright
    port = serve(Path(wpt))
    results = {}
    with sync_playwright() as p:
        browser = launch(p, port)
        page = browser.new_page(viewport={"width": WIDTH, "height": HEIGHT})
        page.route("**/resources/testharnessreport.js", lambda route: route.fulfill(status=200, content_type="text/javascript", body=REPORT_JS))
        box = {}
        page.on("console", lambda msg: box.__setitem__("r", msg.text[10:]) if msg.text.startswith("WPTRESULT ") else None)
        for rel in files:
            box.clear()
            try:
                page.goto(f"http://web-platform.test:{port}/{rel}", wait_until="load", timeout=15000)
                for _ in range(100):
                    if "r" in box:
                        break
                    page.wait_for_timeout(100)
            except Exception:
                pass
            results[rel] = json.loads(box["r"]) if "r" in box else None
        browser.close()
    return results


def castilia_harness(job):
    wpt, files = job
    work = Path(tempfile.mkdtemp(prefix="cash-"))
    results = {}
    pending = list(files)
    while pending:
        chunk, pending = pending[:25], pending[25:]
        lst = work / "list.txt"
        lst.write_text("\n".join(chunk) + "\n")
        try:
            out = subprocess.run([str(CASTILIA), wpt, "harness", str(lst)], capture_output=True, text=True, timeout=300).stdout
        except subprocess.TimeoutExpired as e:
            out = e.stdout.decode(errors="replace") if isinstance(e.stdout, bytes) else (e.stdout or "")
        done = set()
        for line in out.splitlines():
            if line.startswith("WPTRESULT "):
                _, rel, js = line.split(" ", 2)
                try:
                    results[rel] = json.loads(js)
                except ValueError:
                    results[rel] = None
                done.add(rel)
            elif line.startswith("WPTERROR "):
                rel = line.split(" ")[1]
                results[rel] = None
                done.add(rel)
        missing = [f for f in chunk if f not in done]
        if missing:
            results[missing[0]] = None
            if len(chunk) > 1:
                pending = missing[1:] + pending
    return results


def run_harness(engine: str, wpt: Path, out: Path, jobs: int, tag: str) -> None:
    tests = json.loads((out / "harness.json").read_text())
    if os.environ.get("WPT_FILTER"):
        tests = [t for t in tests if re.search(os.environ["WPT_FILTER"], t["test"])]
    files = [t["test"] for t in tests]
    chunks = [files[i::jobs * 4] for i in range(jobs * 4)]
    worker = chromium_harness if engine == "chromium" else castilia_harness
    raw = {}
    with mp.Pool(jobs) as pool:
        for i, r in enumerate(pool.imap_unordered(worker, [(str(wpt), c) for c in chunks])):
            raw.update(r)
            print(f"  {engine} harness: {i + 1}/{len(chunks)}", file=sys.stderr)
    (out / f"harness-{engine}-{tag}.json").write_text(json.dumps(raw))


# ---------------------------------------------------------------------------- reports

def summarize(results):
    areas = {}
    for r in results.values():
        a = areas.setdefault(r["area"], [0, 0])
        a[1] += 1
        a[0] += r["status"] == "PASS"
    for a, (p, n) in sorted(areas.items()):
        print(f"  {a:28} {p:5}/{n:<5} {100 * p / n:5.1f}%")


def load(path: Path):
    return json.loads(path.read_text()) if path.exists() else None


def harness_rates(raw, tests):
    """per area: (files fully passing, files, subtests passing, subtests)"""
    areas = {}
    for t in tests:
        a = areas.setdefault(t["area"], [0, 0, 0, 0])
        r = raw.get(t["test"]) if raw else None
        a[1] += 1
        if r and r.get("tests") is not None and r.get("status") == 0:
            sub = r["tests"]
            ok = sum(1 for s in sub if s["status"] == 0)
            a[2] += ok
            a[3] += max(len(sub), 1)
            a[0] += ok == len(sub) and len(sub) > 0
        else:
            a[3] += 1
    return areas


def report(out: Path, tag: str, before: str | None) -> None:
    ref_tests = json.loads((out / "reftests.json").read_text())
    harn_tests = json.loads((out / "harness.json").read_text())
    chrome = load(out / "reftest-chromium-base.json") or {}
    cas = load(out / f"reftest-castilia-{tag}.json") or {}
    old = load(out / f"reftest-castilia-{before}.json") if before else None
    areas = sorted({t["area"] for t in ref_tests})
    lines = ["| Area | Tests | Chromium | Castilia" + (" before | Castilia after |" if old else " |"), "|---|---:|---:|---:|" + ("---:|" if old else "")]
    tot = [0, 0, 0, 0]
    for a in areas:
        ts = [t["test"] for t in ref_tests if t["area"] == a]
        n = len(ts)
        c = sum(1 for t in ts if chrome.get(t, {}).get("status") == "PASS")
        k = sum(1 for t in ts if cas.get(t, {}).get("status") == "PASS")
        o = sum(1 for t in ts if (old or {}).get(t, {}).get("status") == "PASS")
        tot[0] += n; tot[1] += c; tot[2] += k; tot[3] += o
        row = f"| {a} | {n} | {100*c/n:.1f}% | "
        row += (f"{100*o/n:.1f}% | {100*k/n:.1f}% |" if old else f"{100*k/n:.1f}% |")
        lines.append(row)
    n = tot[0]
    lines.append(f"| **all reftests** | {n} | {100*tot[1]/n:.1f}% | " + (f"{100*tot[3]/n:.1f}% | {100*tot[2]/n:.1f}% |" if old else f"{100*tot[2]/n:.1f}% |"))
    print("\n".join(lines))
    print()
    hc = harness_rates(load(out / "harness-chromium-base.json"), harn_tests)
    hk = harness_rates(load(out / f"harness-castilia-{tag}.json"), harn_tests)
    ho = harness_rates(load(out / f"harness-castilia-{before}.json"), harn_tests) if before and (out / f"harness-castilia-{before}.json").exists() else None
    print("| Area | Files | Chromium subtests | Castilia subtests" + (" before | after |" if ho else " |"))
    print("|---|---:|---:|---:|" + ("---:|" if ho else ""))
    for a in sorted(hc):
        c, k = hc[a], hk.get(a, [0, 0, 0, 1])
        row = f"| {a} | {c[1]} | {100*c[2]/max(c[3],1):.1f}% | "
        if ho:
            o = ho.get(a, [0, 0, 0, 1])
            row += f"{100*o[2]/max(o[3],1):.1f}% | "
        row += f"{100*k[2]/max(k[3],1):.1f}% |"
        print(row)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd")
    ap.add_argument("args", nargs="*")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--tag", default="base")
    ap.add_argument("--before")
    ap.add_argument("--only", choices=["reftest", "harness"])
    a = ap.parse_args()
    if a.cmd == "collect":
        collect(Path(a.args[0]), Path(a.args[1]))
    elif a.cmd in ("chromium", "castilia"):
        wpt, out = Path(a.args[0]).resolve(), Path(a.args[1]).resolve()
        if a.only != "harness":
            run_reftests(a.cmd, wpt, out, a.jobs, "base" if a.cmd == "chromium" else a.tag)
        if a.only != "reftest":
            run_harness(a.cmd, wpt, out, a.jobs, "base" if a.cmd == "chromium" else a.tag)
    elif a.cmd == "report":
        report(Path(a.args[0]), a.tag, a.before)


if __name__ == "__main__":
    main()
