#!/usr/bin/env python3
"""Export iOS template SVG assets from the shared icon set in contracts/icons."""
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SOURCE = ROOT / "contracts/icons"
DEST = ROOT / "apps/ios/WispScience/Assets.xcassets"
ICONS = ("image", "arrow-up", "chevron-right", "chevron-down", "chevron-left", "calendar", "research-trail",
         "list", "notebook", "camera", "square", "check-square", "edit", "book", "check", "gear", "inbox",
         "circle-help", "square-pen", "folder", "plus", "circle", "circle-check", "circle-alert", "chat",
         "adjustments")


def shared_drawing(name):
    """The drawing inside contracts/icons/<name>.svg, without its <svg> element."""
    path = SOURCE / f"{name}.svg"
    if not path.is_file():
        raise ValueError(f"Missing shared icon: {path}")
    text = path.read_text(encoding="utf-8").strip()
    if not text.startswith("<svg ") or not text.endswith("</svg>"):
        raise ValueError(f"Not a shared icon file: {path}")
    return text[text.index(">") + 1:-len("</svg>")]


def main():
    for name in ICONS:
        drawing = shared_drawing(name)
        svg = ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" '
               'fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" '
               'stroke-linejoin="round">' + drawing.replace("currentColor", "#000000") + '</svg>\n')
        directory = DEST / f"wisp-{name}.imageset"
        directory.mkdir(parents=True, exist_ok=True)
        (directory / "icon.svg").write_text(svg, encoding="utf-8")
        (directory / "Contents.json").write_text(json.dumps({
            "images": [{"filename": "icon.svg", "idiom": "universal"}],
            "info": {"author": "xcode", "version": 1},
            "properties": {"preserves-vector-representation": True, "template-rendering-intent": "template"},
        }, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
