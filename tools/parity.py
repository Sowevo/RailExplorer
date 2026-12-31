"""Compare two local CLI executables on one frozen PBF. Only needed by maintainers."""
import argparse
import collections
import json
import math
from pathlib import Path
import random
import sqlite3
import subprocess


def samples(path, seed, count):
    """Select different station pairs in OSM route order, with or without via."""
    rng = random.Random(seed)
    routes = collections.defaultdict(list)
    with sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True) as db:
        for rid, mode, ident, name, lat, lon in db.execute("""
            SELECT r.id, r.route, s.osm_id, s.name, s.lat, s.lon
            FROM relations r JOIN members m ON m.relation_id=r.id
            JOIN stations s ON s.osm_id=m.kind||m.member_id
            WHERE r.type='route' AND r.route IN ('train','subway','light_rail','monorail')
            AND s.name<>'' AND (m.role LIKE 'stop%' OR m.role LIKE 'platform%')
            ORDER BY r.id,m.seq"""):
            stops = routes[rid, "rail" if mode == "train" else mode]
            if not stops or name != stops[-1][1]:
                stops.append((ident, name, lat, lon))
    keys = [k for k, stops in routes.items() if len(stops) >= 2]
    seen = set()
    for _ in range(count * 20):
        if len(seen) == count:
            return
        rid, mode = rng.choice(keys)
        stops = routes[rid, mode]
        start = rng.randrange(len(stops) - 1)
        end = rng.randint(start + 1, min(len(stops) - 1, start + 8))
        a, b = stops[start], stops[end]
        if (a[0], b[0]) in seen or a[1] == b[1]:
            continue
        seen.add((a[0], b[0]))
        case = len(seen)
        leg = {"from": a[0], "to": b[0], "mode": mode}
        if case % 3 == 0:
            leg["from"] = list(a[2:])
        if case % 4 == 0 and end - start > 1:
            leg["via"] = [stops[(start + end) // 2][0]]
        if case % 2 == 0:
            leg["line"] = f"r{rid}"
        yield leg
    raise ValueError("Not enough distinct station pairs in this extract")


def run(command, db, cases, out):
    with out.open("wb") as target:
        result = subprocess.run([*command, "batch", "--offline", "--details", "--db",
                                 db, "--input", cases], stdout=target)
    # Status 1 is expected when the file includes negative cases.
    if result.returncode not in (0, 1):
        raise RuntimeError(result)
    return [json.loads(row) for row in out.read_text(encoding="utf-8").splitlines()]


def diff(a, b, path=""):
    if isinstance(a, dict) and isinstance(b, dict):
        for k in sorted(a.keys() | b.keys()):
            if (k not in a or k not in b) and k != "display_name":
                return f"{path}.{k} missing"
            mismatch = diff(a.get(k), b.get(k), f"{path}.{k}")
            if mismatch:
                return mismatch
    elif isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b):
            return f"{path} length {len(a)} != {len(b)}"
        for i, (x, y) in enumerate(zip(a, b)):
            mismatch = diff(x, y, f"{path}[{i}]")
            if mismatch:
                return mismatch
    elif a != b:
        if isinstance(a, (float, int)) and isinstance(b, (float, int)):
            if math.isclose(a, b, rel_tol=0, abs_tol=1e-8):
                return None
        return f"{path}: {a} != {b}"
    return None


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--oracle", nargs="+", required=True, help="Python CLI command")
    p.add_argument("--rust", default="target/release/rail")
    p.add_argument("--v2", required=True, type=Path)
    p.add_argument("--v3", required=True, type=Path)
    p.add_argument("--cases", type=Path)
    p.add_argument("--sample", type=int, default=0)
    p.add_argument("--seed", type=int, default=42)
    p.add_argument("--out", required=True, type=Path)
    args = p.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    inputs = args.out / "requests.jsonl"
    rows = args.cases.read_text(encoding="utf-8").splitlines() if args.cases else []
    rows += [json.dumps(req, ensure_ascii=False) for req in samples(args.v3, args.seed, args.sample)] if args.sample else []
    if not rows or any(not row.strip() for row in rows):
        p.error("provide non-empty JSONL cases or --sample")
    inputs.write_text("\n".join(rows) + "\n", encoding="utf-8")
    py = run(args.oracle, args.v2, inputs, args.out / "python.jsonl")
    rs = run([args.rust], args.v3, inputs, args.out / "rust.jsonl")
    stats = collections.Counter()
    failures = []
    for i, (case, a, b) in enumerate(zip(rows, py, rs, strict=True), 1):
        if a["row"] != i or b["row"] != i:
            raise ValueError(f"row ordering changed at {i}")
        mismatch = diff(a["ok"], b["ok"])
        if not mismatch:
            if a["ok"]:
                mismatch = diff(a["legs"], b["legs"]) or diff(a["distance_m"], b["distance_m"])
            else:
                for key in ["code", "leg", "segment", "selector", "point", "radius_m", "limit_m"]:
                    mismatch = diff(a.get(key), b.get(key), key)
                    if mismatch:
                        break
        if mismatch:
            failures.append({"row": i, "case": json.loads(case), "difference": mismatch})
        stats[a.get("code", "success")] += 1
    result = {"requests": len(rows), "reference": dict(stats), "differences": failures}
    (args.out / "comparison.json").write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding="utf-8")
    print(len(rows), stats, "differences", len(failures), failures[:3])
    return int(bool(failures))


if __name__ == "__main__":
    raise SystemExit(main())
