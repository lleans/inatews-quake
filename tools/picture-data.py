"""Makes what src/picture/ draws with, from public files. Run by hand, only to change the coastline, the towns or the font:

    uv run --with fonttools tools/picture-data.py LAND.geojson PLACES.geojson INTER_TTF_FOLDER

LAND and PLACES: ne_10m_land and ne_10m_populated_places_simple of Natural Earth (public domain).
INTER_TTF_FOLDER: the static fonts of Inter 4.1 (SIL Open Font License, src/picture/OFL.txt).
"""
import json, math, struct, subprocess, sys
from pathlib import Path

land, places, fonts = map(Path, sys.argv[1:4])
out = Path(__file__).parent.parent / "src" / "picture"

def near(lon, lat):  # Indonesia and around it, drawn finely
    return 88 <= lon <= 150 and -18 <= lat <= 16

def simplify(points):
    keep, stack = {0, len(points) - 1}, [(0, len(points) - 1)]
    while stack:
        a, b = stack.pop()
        (ax, ay), (bx, by) = points[a], points[b]
        dx, dy = bx - ax, by - ay
        length = math.hypot(dx, dy)
        worst, at = 0, None
        for i in range(a + 1, b):
            x, y = points[i]
            off = abs(dy * (x - ax) - dx * (y - ay)) / length if length else math.hypot(x - ax, y - ay)
            off /= 0.008 if near(x, y) else 0.06
            if off > worst:
                worst, at = off, i
        if worst > 1:
            keep.add(at)
            stack += [(a, at), (at, b)]
    return [points[i] for i in sorted(keep)]

rings = []
for feature in json.loads(land.read_text())["features"]:
    g = feature["geometry"]
    for polygon in g["coordinates"] if g["type"] == "MultiPolygon" else [g["coordinates"]]:
        for ring in polygon:
            ring = [tuple(p[:2]) for p in ring]
            size = max(max(c) - min(c) for c in zip(*ring))
            if size < (0.02 if near(*ring[0]) else 0.2):
                continue
            points = simplify(ring)[:-1]
            if len(points) > 2:
                rings.append(points)
# little-endian: per ring its number of points, then lon * 180 and lat * 360 of each
with open(out / "land.bin", "wb") as f:
    for ring in rings:
        f.write(struct.pack("<I", len(ring)))
        for lon, lat in ring:
            f.write(struct.pack("<hh", round(lon * 180), round(lat * 360)))
print(len(rings), "rings", sum(map(len, rings)), "points")

towns = []
for feature in json.loads(places.read_text())["features"]:
    p = feature["properties"]
    lon, lat = feature["geometry"]["coordinates"][:2]
    if p["adm0name"] == "Indonesia" or p["adm0cap"] or p["pop_max"] >= (50_000 if near(lon, lat) else 150_000):
        towns.append((p["nameascii"].strip(), round(lat, 3), round(lon, 3)))
(out / "towns.tsv").write_text("".join(f"{n}\t{a}\t{o}\n" for n, a, o in sorted(towns)))
print(len(towns), "towns")

for weight in ("Regular", "Bold"):
    subprocess.run([
        "pyftsubset", str(fonts / f"Inter-{weight}.ttf"), "--unicodes=U+20-7E,U+A0-FF,U+2013,U+2014,U+2018,U+2019,U+2026,U+2248",
        "--layout-features=", "--no-hinting", "--name-IDs=", f"--output-file={out / f'Inter-{weight}.ttf'}",
    ], check=True)
