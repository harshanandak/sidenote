"""Declarative frame cases and checks for their Rune snapshot, tree and crop."""
from collections import defaultdict
import hashlib
from io import BytesIO
import json
import math
import re
import struct
import zlib


MATRIX = {(size, scale, theme) for size in ((1320, 820), (390, 780))
          for scale in (1, 1.25) for theme in ("light", "dark")}
OUTPUTS = {"png": "frame.png", "tree": "tree.json", "crop": "crop.png"}
FPS = 60
VISIBILITY_SCOPE = "Rune does not export ancestor clips or masks, so only viewport clipping is provable."
EDGES = {
    "left": lambda r: r[0], "top": lambda r: r[1],
    "right": lambda r: r[0] + r[2], "bottom": lambda r: r[1] + r[3],
    "width": lambda r: r[2], "height": lambda r: r[3],
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def named(value):
    return isinstance(value, str) and re.fullmatch(r"[a-zA-Z0-9-]+", value)


def number(value):
    return type(value) in (int, float) and math.isfinite(value)


def rect(value):
    return (isinstance(value, list) and len(value) == 4
            and all(map(number, value)) and min(value[2:]) >= 0)


def pixels(values, scale):
    # Rune rounds positive half-pixels upward.
    return tuple(math.floor(value * scale + 0.5) for value in values)


def snap_time(at):
    fraction, frame = math.modf(at * FPS)
    return (frame + (fraction >= 0.5)) * (1 / FPS)


def crop_pixels(case):
    crop = case.get("crop")
    require(rect(crop) and min(crop) >= 0 and all(type(v) is int for v in crop), "crop must use integers")
    x, y, w, h = pixels(crop, case["scale"])
    width, height = pixels(case["size"], case["scale"])
    require(w > 0 and h > 0 and x + w <= width and y + h <= height, "crop outside frame")
    return x, y, w, h


def relationship_parts(relation):
    """A bare comparison uses visible bounds. Only the layout wrapper opts out."""
    layout_only = isinstance(relation, dict)
    if layout_only:
        require(relation.keys() == {"basis", "compare"} and relation["basis"] == "layout",
                "invalid bounds relationships: expected basis 'layout' and compare")
        relation = relation["compare"]
    require(isinstance(relation, list) and len(relation) == 5
            and all(isinstance(v, str) and v for v in relation[:4])
            and relation[1] in EDGES and relation[3] in EDGES and number(relation[4]),
            "invalid bounds relationships")
    return layout_only, relation


def validate_case(case):
    require(isinstance(case, dict), "expected a frame case object")
    size, scale, theme = (case.get(key) for key in ("size", "scale", "theme"))
    require(isinstance(size, list) and all(type(v) is int for v in size)
            and number(scale) and isinstance(theme, str)
            and (tuple(size), scale, theme) in MATRIX, "invalid frame matrix entry")
    require(named(case.get("scene")) and named(case.get("state")), "invalid scene or state")
    frames, digest = case.get("nx_frames"), case.get("fixture_sha256")
    require(type(case.get("issue")) is int and case["issue"] > 0
            and isinstance(frames, list) and frames and all(map(named, frames))
            and named(case.get("fixture_revision")) and isinstance(digest, str)
            and re.fullmatch(r"[a-f0-9]{64}", digest), "invalid source or fixture identity")
    at, events = case.get("at"), case.get("events")
    require(number(at) and at >= 0 and math.isfinite(at * FPS) and isinstance(events, list) and all(
        isinstance(event, dict) and named(event.get("type"))
        and number(event.get("t"))
        and 0 <= event["t"] <= min(at, snap_time(at) + 1e-9)
        for event in events
    ), "invalid script or snapshot time")
    require(case.get("geometry") in ("exact", "adapted", "unspecified")
            and case.get("outputs") == OUTPUTS, "invalid geometry provenance or outputs")
    crop_pixels(case)
    expected, relationships = case.get("expected"), case.get("relationships")
    require(isinstance(expected, list) and expected and all(
        isinstance(item, dict) and isinstance(item.get("key"), str) and item["key"]
        and item.keys() <= {"key", "rect", "layout_rect", "visible", "props"} and len(item) > 1
        and ("rect" not in item or rect(item["rect"]))
        and ("layout_rect" not in item or rect(item["layout_rect"]))
        and type(item.get("visible", True)) is bool and isinstance(item.get("props", {}), dict)
        for item in expected
    ), "invalid expected elements")
    require(isinstance(relationships, list), "invalid bounds relationships")
    for relation in relationships:
        relationship_parts(relation)


def load_contract(path):
    raw = path.read_bytes()
    contract = json.loads(raw)
    require(isinstance(contract, dict) and type(contract.get("version")) is int
            and contract["version"] == 1, f"{path}: expected contract version 1")
    cases = contract.get("cases")
    require(isinstance(cases, list) and cases, f"{path}: no composed cases")
    by_state = defaultdict(set)
    for case in cases:
        validate_case(case)
        variant = tuple(case["size"]), case["scale"], case["theme"]
        variants = by_state[case["state"].casefold()]
        require(variant not in variants, f"{path}: duplicate case {case['state']} {variant}")
        variants.add(variant)
    require(all(variants == MATRIX for variants in by_state.values()), f"{path}: incomplete frame matrix")
    return dict(contract, sha256=hashlib.sha256(raw).hexdigest())


def png_chunk(stream):
    prefix = stream.read(8)
    require(len(prefix) == 8, "truncated PNG chunk")
    size, tag = struct.unpack(">I4s", prefix)
    payload, crc = stream.read(size), stream.read(4)
    require(len(payload) == size and crc == struct.pack(">I", zlib.crc32(tag + payload)),
            "invalid PNG chunk")
    return tag, payload


def png_filtered_rows(path, size):
    with BytesIO(path.read_bytes()) as stream:
        require(stream.read(8) == b"\x89PNG\r\n\x1a\n", f"{path.name}: invalid PNG signature")
        require(png_chunk(stream) == (b"IHDR", struct.pack(">IIBBBBB", *size, 8, 6, 0, 0, 0)),
                f"{path.name}: wrong PNG format or dimensions")
        tag, payload = png_chunk(stream)
        while tag[:1].islower():
            tag, payload = png_chunk(stream)
        compressed = bytearray()
        while tag == b"IDAT":
            compressed.extend(payload)
            tag, payload = png_chunk(stream)
        while tag[:1].islower():
            tag, payload = png_chunk(stream)
        require(tag == b"IEND" and not payload and not stream.read(1), "invalid PNG ending")
    stride = 1 + size[0] * 4
    length = stride * size[1]
    decoder = zlib.decompressobj()
    try:
        rows = decoder.decompress(compressed, length + 1)
    except zlib.error as error:
        raise ValueError("invalid PNG image data") from error
    require(decoder.eof and not decoder.unused_data and len(rows) == length
            and max(rows[::stride]) <= 4, "invalid PNG image data")
    return rows


def png_pixels(path, size):
    return list(unfilter(png_filtered_rows(path, size), 1 + size[0] * 4))


def paeth(left, up, corner):
    a, b, c = abs(up - corner), abs(left - corner), abs(left + up - 2 * corner)
    return left if a <= b and a <= c else up if b <= c else corner


def unfilter(rows, stride):
    # RGBA8 uses the previous pixel four bytes back, not the previous byte.
    prev = bytes(stride - 1)
    for i in range(0, len(rows), stride):
        kind, row = rows[i], bytearray(rows[i + 1:i + stride])
        if kind:
            for x, value in enumerate(row):
                left = row[x - 4] if x >= 4 else 0
                up = prev[x]
                if kind == 1:
                    predict = left
                elif kind == 2:
                    predict = up
                elif kind == 3:
                    predict = (left + up) // 2
                else:
                    predict = paeth(left, up, prev[x - 4] if x >= 4 else 0)
                row[x] = (value + predict) & 255
        yield row
        prev = row


def visible_rect(item, by_path, size):
    path = item["path"]
    while True:
        if (node := by_path.get(path)) is not None:
            box, opacity = node.get("rect"), node.get("opacity")
            require(rect(box) and number(opacity), f"{path}: invalid visibility geometry")
            if opacity <= 0:
                return None
        if "/" not in path:
            break
        path = path.rsplit("/", 1)[0]
    x, y, w, h = item["rect"]
    right, bottom = min(size[0], x + w), min(size[1], y + h)
    x, y = max(x, 0), max(y, 0)
    if right <= x or bottom <= y:
        return None
    ancestor = by_path.get(path, {}).get("key", path)
    require(path == item["path"], f"visibility unprovable: {ancestor} has no exported clip shape. {VISIBILITY_SCOPE}")
    return [x, y, right - x, bottom - y]


def layout_rect(item):
    """Return raw Rune bounds, without inferring anything about visibility."""
    bounds = item.get("rect")
    require(rect(bounds), f"layout-only: {item['key']}: invalid exported bounds")
    return bounds


def assert_composed(directory, receipt):
    require(receipt["returncode"] == 0, "child failed or skipped scene")
    case = receipt["case"]
    for key, name in OUTPUTS.items():
        path = directory / name
        require(not path.is_symlink() and path.is_file(), f"missing artifact {name}")
        require(sha256(path) == receipt["artifacts"].get(key), f"stale artifact {name}")
    x, y, w, h = crop_pixels(case)
    frame_rows = png_pixels(directory / OUTPUTS["png"], pixels(case["size"], case["scale"]))
    crop_rows = png_pixels(directory / OUTPUTS["crop"], (w, h))
    require(all(crop == row[x * 4:(x + w) * 4]
                for crop, row in zip(crop_rows, frame_rows[y:y + h])), "crop pixels differ from frame")
    tree = json.loads((directory / OUTPUTS["tree"]).read_text(encoding="utf-8"))
    require(tree["warnings"] == [], f"tree warnings: {tree['warnings']}")
    require(tree["viewport"] == case["size"] and tree["scale"] == case["scale"]
            and tree["dark_system"] == (case["theme"] == "dark")
            and number(tree["t"]) and tree["t"] == snap_time(case["at"]), "tree frame metadata differs")
    # Rune reports logical points. A scale of 1.25 does not change these coordinates.
    elements = defaultdict(list)
    for item in tree["elements"]:
        elements[item.get("key")].append(item)
    by_path = {item["path"]: item for item in tree["elements"]}
    require(len(by_path) == len(tree["elements"]), "duplicate element path")
    layout_results = []
    for expected in case["expected"]:
        key = expected["key"]
        found = elements[key]
        if expected.get("visible") is False:
            require(not any(visible_rect(e, by_path, case["size"]) for e in found), f"{key}: element is visible")
            if expected.keys() == {"key", "visible"}:
                continue
        require(len(found) <= 1, f"{key}: duplicate key")
        require(len(found) == 1, f"{key}: expected one matching element")
        item = found[0]
        require(all(prop in item and item[prop] == value
                    for prop, value in expected.get("props", {}).items()), f"{key}: wrong element state")
        if expected.get("visible") is True or "rect" in expected:
            bounds = visible_rect(item, by_path, case["size"])
            require(bounds is not None, f"{key}: expected one matching element with visible bounds")
            if "rect" in expected:
                require(all(abs(a - b) <= 1 for a, b in zip(bounds, expected["rect"])), f"{key}: wrong bounds {bounds}")
        if "layout_rect" in expected:
            target, bounds = expected["layout_rect"], layout_rect(item)
            label = f"layout-only: {key}"
            require(rect(target), f"{label}: invalid expected bounds")
            require(all(abs(a - b) <= 1 for a, b in zip(bounds, target)), f"{label}: wrong bounds {bounds}")
            layout_results.append(f"{label}: bounds {bounds}")
    for relation in case["relationships"]:
        layout_only, (lhs, first, rhs, second, delta) = relationship_parts(relation)
        prefix = "layout-only: " if layout_only else ""
        require(len(elements[lhs]) == len(elements[rhs]) == 1, f"{prefix}missing or ambiguous {lhs}/{rhs}")
        if layout_only:
            a, b = (layout_rect(elements[key][0]) for key in (lhs, rhs))
        else:
            a, b = (visible_rect(elements[key][0], by_path, case["size"]) for key in (lhs, rhs))
            require(a is not None and b is not None, f"no visible bounds for {lhs}/{rhs}")
        gap = EDGES[first](a) - EDGES[second](b)
        label = f"{prefix}{lhs}.{first} to {rhs}.{second}"
        require(abs(gap - delta) <= 1, f"{label}: wrong offset {gap}")
        if layout_only:
            layout_results.append(f"{label}: offset {gap}")
    for result in layout_results:
        print(f"PASS: {result}", flush=True)
