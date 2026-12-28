#!/usr/bin/env python3
"""Checks a converted folder: python3 check.py out. Every file of the manifest is there, and every GLB is sound."""
import json, struct, sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

SIZE = {5121: 1, 5122: 2, 5123: 2, 5126: 4}
WIDE = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4, "MAT4": 16}


def glb(path):
    b = Path(path).read_bytes()
    bad = []
    magic, version, total, n = struct.unpack_from("<4sIII", b)
    if (magic, version, total) != (b"glTF", 2, len(b)):
        return [f"{path}: header"]
    j, data = json.loads(b[20:20 + n]), b[28 + n:]
    acc, views, nodes = j.get("accessors", []), j.get("bufferViews", []), j["nodes"]

    def values(i):
        a = acc[i]
        v, count = views[a["bufferView"]], a["count"] * WIDE[a["type"]]
        kind = {5121: "B", 5122: "h", 5123: "H", 5126: "f"}[a["componentType"]]
        return struct.unpack_from(f"<{count}{kind}", data, v["byteOffset"])

    for i, a in enumerate(acc):
        v = views[a["bufferView"]]
        if a["count"] < 1 or a["count"] * WIDE[a["type"]] * SIZE[a["componentType"]] > v["byteLength"]:
            bad.append(f"accessor {i} size")
        if a["componentType"] == 5126 and any(x != x or abs(x) > 1e6 for x in values(i)):
            bad.append(f"accessor {i} has wild numbers")
    if any(v["byteOffset"] + v["byteLength"] > len(data) or v["byteOffset"] % 4 for v in views):
        bad.append("buffer views")
    for m in j.get("meshes", []):
        for p in m["primitives"]:
            count = acc[p["attributes"]["POSITION"]]["count"]
            if any(acc[k]["count"] != count for k in p["attributes"].values()) or max(values(p["indices"])) >= count:
                bad.append(f"mesh {m['name']}")
    for x in nodes:
        if "skin" in x:
            joints = len(j["skins"][x["skin"]]["joints"])
            if any(max(values(p["attributes"]["JOINTS_0"])) >= joints for p in j["meshes"][x["mesh"]]["primitives"]):
                bad.append(f"skin of {x['name']}")
    times = set()
    for a in j.get("animations", []):
        used = [(c["target"]["node"], c["target"]["path"]) for c in a["channels"]]
        if len(set(used)) != len(used):
            bad.append(f"{a['name']} moves a node twice")
        for s in a["samplers"]:
            times.add(s["input"])
            if acc[s["input"]]["count"] != acc[s["output"]]["count"]:
                bad.append(f"{a['name']} keys")
    for t in times:
        v = values(t)
        if v[0] < 0 or any(x >= y for x, y in zip(v, v[1:])):
            bad.append(f"times {t} do not grow")
    return [f"{path}: {x}" for x in bad[:5]]


def files(x):
    if isinstance(x, dict):
        if "folder" in x:
            yield from (f"{x['folder']}/{p}.png" for p in x["pictures"])
        for k, v in x.items():
            if k == "file":
                yield v
            else:
                yield from files(v)
    elif isinstance(x, list):
        for v in x:
            yield from files(v)


if __name__ == "__main__":
    out = Path(sys.argv[1])
    names = set(files(json.loads((out / "manifest.json").read_text())))
    bad = [f"{n}: missing or empty" for n in names if not (out / n).is_file() or not (out / n).stat().st_size]
    models = [str(out / n) for n in names if n.endswith(".glb") and (out / n).is_file()]
    with ProcessPoolExecutor() as pool:
        for r in pool.map(glb, models):
            bad += r
    print("\n".join(bad[:40]))
    print(f"{len(names)} files, {len(models)} models, {len(bad)} problems")
    sys.exit(bool(bad))
