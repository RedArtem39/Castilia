"""test262 pass rates: Castilia next to V8 (Node's vm module; V8 is Chromium's JS engine).

usage: python3 tools/test262_bench.py TEST262_ROOT OUT [--engine castilia|v8|both] [--tag NAME] [--jobs N]
       python3 tools/test262_bench.py report OUT [--tag NAME] [--before TAG]
"""

from __future__ import annotations

import argparse
import json
import multiprocessing as mp
import resource
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CASTILIA = Path(os.environ.get("CASTILIA_T262") or ROOT / "target" / "release" / "examples" / "t262")


def area(rel: str) -> str:
    p = rel.split("/")
    return "/".join(p[1:3])


def tests(t262: Path):
    out = []
    for f in sorted((t262 / "test").rglob("*.js")):
        rel = f.relative_to(t262).as_posix()
        if "_FIXTURE" in rel or "/staging/" in rel or "/intl402/" in rel or "/annexB/" in rel:
            continue
        out.append(rel)
    return out


def limit_memory():
    # a runaway test must not take the machine down: 3 GB of address space per runner
    resource.setrlimit(resource.RLIMIT_AS, (3 << 30, 3 << 30))


def run_chunk(job):
    engine, t262, files = job
    results = {}
    pending = list(files)
    while pending:
        chunk, pending = pending[:150], pending[150:]
        lst = Path(f"/tmp/t262-{os.getpid()}.txt")
        lst.write_text("\n".join(chunk) + "\n")
        cmd = [str(CASTILIA), t262, str(lst)] if engine == "castilia" else ["node", "--experimental-vm-modules", str(ROOT / "tools/test262_node.js"), t262, str(lst)]
        try:
            out = subprocess.run(cmd, capture_output=True, text=True, timeout=900, errors="replace", preexec_fn=limit_memory).stdout
        except subprocess.TimeoutExpired as e:
            out = e.stdout.decode(errors="replace") if isinstance(e.stdout, bytes) else (e.stdout or "")
        for line in out.splitlines():
            if line.startswith("T262 "):
                parts = line.split(" ", 3)
                results[parts[1]] = parts[2] == "PASS"
        missing = [f for f in chunk if f not in results]
        if missing:
            results[missing[0]] = False  # the runner died on this one
            pending = missing[1:] + pending
    return results


def run(engine: str, t262: Path, out: Path, jobs: int, tag: str):
    files = tests(t262)
    if os.environ.get("T262_FILTER"):
        import re
        files = [f for f in files if re.search(os.environ["T262_FILTER"], f)]
    chunks = [files[i::jobs * 6] for i in range(jobs * 6)]
    res = {}
    with mp.Pool(jobs) as pool:
        for i, r in enumerate(pool.imap_unordered(run_chunk, [(engine, str(t262), c) for c in chunks])):
            res.update(r)
            print(f"  {engine}: {i + 1}/{len(chunks)}", file=sys.stderr)
    name = "v8" if engine == "v8" else f"castilia-{tag}"
    (out / f"test262-{name}.json").write_text(json.dumps(res))
    print(f"{engine}: {sum(res.values())}/{len(res)} pass")


def report(out: Path, tag: str, before: str | None):
    v8 = json.loads((out / "test262-v8.json").read_text())
    cas = json.loads((out / f"test262-castilia-{tag}.json").read_text())
    old = json.loads((out / f"test262-castilia-{before}.json").read_text()) if before else None
    groups = {}
    for t in v8:
        g = "/".join(t.split("/")[1:2])
        groups.setdefault(g, []).append(t)
    print("| Part | Tests | V8 (Chromium) | Castilia" + (" before | after |" if old else " |"))
    print("|---|---:|---:|---:|" + ("---:|" if old else ""))
    for g, ts in sorted(groups.items()):
        n = len(ts)
        row = f"| {g} | {n} | {100*sum(v8[t] for t in ts)/n:.1f}% | "
        if old:
            row += f"{100*sum(old.get(t, False) for t in ts)/n:.1f}% | "
        row += f"{100*sum(cas.get(t, False) for t in ts)/n:.1f}% |"
        print(row)
    # worst areas by gap
    areas = {}
    for t in v8:
        a = areas.setdefault(area(t), [0, 0, 0])
        a[0] += 1
        a[1] += v8[t]
        a[2] += cas.get(t, False)
    print("\nbiggest gaps (tests V8 passes and Castilia fails):")
    for a, (n, v, c) in sorted(areas.items(), key=lambda x: -(x[1][1] - x[1][2]))[:25]:
        print(f"  {a:45} {n:5}  v8 {v:5}  castilia {c:5}  gap {v - c}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("root")
    ap.add_argument("out")
    ap.add_argument("--engine", default="both")
    ap.add_argument("--tag", default="base")
    ap.add_argument("--before")
    ap.add_argument("--jobs", type=int, default=4)
    a = ap.parse_args()
    if a.root == "report":
        report(Path(a.out), a.tag, a.before)
        return
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    if a.engine in ("v8", "both"):
        run("v8", Path(a.root).resolve(), out, a.jobs, a.tag)
    if a.engine in ("castilia", "both"):
        run("castilia", Path(a.root).resolve(), out, a.jobs, a.tag)


if __name__ == "__main__":
    main()
