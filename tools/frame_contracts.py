"""Declarative frame cases and checks for their Rune snapshot, tree and crop."""
from collections import defaultdict
import hashlib
import json
import math
import re
import struct


MATRIX = {(size, scale, theme) for size in ((1320, 820), (390, 780))
          for scale in (1, 1.25) for theme in ("light", "dark")}
OUTPUTS = {"png": "frame.png", "tree": "tree.json", "crop": "crop.png"}
FPS = 60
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
    require(number(at) and at >= 0 and isinstance(events, list) and all(
        isinstance(event, dict) and named(event.get("type"))
        and number(event.get("t"))
        and 0 <= event["t"] <= min(at, math.floor(at * FPS + 0.5) / FPS + 1e-9)
        for event in events
    ), "invalid script or snapshot time")
    require(case.get("geometry") in ("exact", "adapted", "unspecified")
            and case.get("outputs") == OUTPUTS, "invalid geometry provenance or outputs")
    crop = case.get("crop")
    require(rect(crop) and min(crop) >= 0, "invalid crop")
    x, y, w, h = pixels(crop, scale)
    width, height = pixels(size, scale)
    require(w > 0 and h > 0 and x + w <= width and y + h <= height, "crop outside frame")
    expected, relationships = case.get("expected"), case.get("relationships")
    require(isinstance(expected, list) and expected and all(
        isinstance(item, dict) and isinstance(item.get("key"), str) and item["key"]
        and item.keys() <= {"key", "rect", "visible", "props"} and len(item) > 1
        and ("rect" not in item or rect(item["rect"]))
        and type(item.get("visible", True)) is bool and isinstance(item.get("props", {}), dict)
        for item in expected
    ), "invalid expected elements")
    require(isinstance(relationships, list) and all(
        isinstance(relation, list) and len(relation) == 5
        and all(isinstance(v, str) and v for v in relation[:4])
        and relation[1] in EDGES and relation[3] in EDGES and number(relation[4])
        for relation in relationships
    ), "invalid bounds relationships")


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


def png_size(path):
    with path.open("rb") as stream:
        header = stream.read(24)
        require(len(header) == 24 and header[:16] == b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR",
                f"{path.name}: invalid PNG header")
        stream.seek(-12, 2)
        require(stream.read() == b"\x00\x00\x00\x00IEND\xaeB`\x82", f"{path.name}: incomplete PNG")
    return struct.unpack(">II", header[16:])


def assert_composed(directory, receipt):
    require(receipt["returncode"] == 0, "child failed or skipped scene")
    case = receipt["case"]
    for key, name in OUTPUTS.items():
        path = directory / name
        require(not path.is_symlink() and path.is_file(), f"missing artifact {name}")
        require(sha256(path) == receipt["artifacts"].get(key), f"stale artifact {name}")
    require(png_size(directory / OUTPUTS["png"]) == pixels(case["size"], case["scale"]),
            "frame PNG dimensions differ from the requested viewport")
    require(png_size(directory / OUTPUTS["crop"]) == pixels(case["crop"][2:], case["scale"]),
            "crop PNG dimensions differ from the requested region")
    tree = json.loads((directory / OUTPUTS["tree"]).read_text(encoding="utf-8"))
    require(tree["warnings"] == [], f"tree warnings: {tree['warnings']}")
    require(tree["viewport"] == case["size"] and tree["scale"] == case["scale"]
            and tree["dark_system"] == (case["theme"] == "dark")
            and abs(tree["t"] - case["at"]) <= 0.5 / FPS + 1e-6, "tree frame metadata differs")
    # Rune reports logical points. A scale of 1.25 does not change these coordinates.
    elements = defaultdict(list)
    for item in tree["elements"]:
        elements[item.get("key")].append(item)
    width, height = case["size"]
    for expected in case["expected"]:
        key = expected["key"]
        found = elements[key]
        visible = [e for e in found if e.get("opacity", 1) > 0 and e["rect"][2] > 0
                   and e["rect"][3] > 0 and e["rect"][0] < width and e["rect"][1] < height
                   and EDGES["right"](e["rect"]) > 0 and EDGES["bottom"](e["rect"]) > 0]
        if expected.get("visible") is False:
            require(not visible, f"{key}: element is visible")
            if expected.keys() == {"key", "visible"}:
                continue
        matches = visible if expected.get("visible") is True else found
        require(len(matches) == 1, f"{key}: expected one matching element")
        item = matches[0]
        require(all(prop in item and item[prop] == value
                    for prop, value in expected.get("props", {}).items()), f"{key}: wrong element state")
        if "rect" in expected:
            require(rect(item["rect"]) and all(abs(a - b) <= 1 for a, b in zip(item["rect"], expected["rect"])),
                    f"{key}: wrong bounds {item['rect']}")
    for lhs, first, rhs, second, delta in case["relationships"]:
        require(len(elements[lhs]) == len(elements[rhs]) == 1, f"missing or ambiguous {lhs}/{rhs}")
        gap = EDGES[first](elements[lhs][0]["rect"]) - EDGES[second](elements[rhs][0]["rect"])
        require(abs(gap - delta) <= 1, f"{lhs}.{first} to {rhs}.{second}: wrong offset {gap}")
