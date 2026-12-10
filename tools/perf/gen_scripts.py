#!/usr/bin/env python3
"""Generate the Wave-5 perf scripts.

Each script runs ~10 s at 60 fps: an `idle` mark at 0.5 s, forced rebuilds from
~0.7 s to 10.0 s, and an `end` mark at 10.5 s (run with `--at mark:end`).

Forcing a rebuild: tap the Ask input to focus it, then alternate typing `x`
and Backspace every 40 ms. Every keystroke changes the question text, so poll
reports a change and the whole view (Home content / Ask thread / Meeting
summary) rebuilds that frame -- the hot path these scripts measure. A wheel
tick over the page scroll every half second adds ordinary scroll commits.
"""
import json
import pathlib

OUT = pathlib.Path(__file__).parent


def script(name: str, scroll_key: str) -> None:
    events = [{"t": 0.5, "type": "mark", "name": "idle"}]
    events.append({"t": 0.6, "type": "tap", "key": "ask-input"})
    t = 0.7
    i = 0
    while t < 10.0:
        if i % 2 == 0:
            events.append({"t": round(t, 3), "type": "type", "text": "x"})
        else:
            events.append({"t": round(t, 3), "type": "key", "name": "Backspace"})
        t += 0.04
        i += 1
    dy = 240.0
    t = 1.0
    while t < 10.0:
        events.append({"t": round(t, 3), "type": "wheel", "dy": dy, "key": scroll_key})
        dy = -dy
        t += 0.5
    events.append({"t": 10.5, "type": "mark", "name": "end"})
    events.sort(key=lambda e: e["t"])
    (OUT / name).write_text(json.dumps(events, indent=1) + "\n")
    print(name, len(events), "events")


script("home.json", "home-scroll")
script("ask.json", "thread-scroll")
script("meeting.json", "meeting-scroll")
