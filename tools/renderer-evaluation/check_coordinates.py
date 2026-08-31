"""Independent Poppler pixel QA for the coordinate fixture (requires Pillow).

The producer reports placement bounds only. Expected physical dimensions and
corner colors are specified independently here, in visible top-down page order.
No production transform helper is imported by this checker.
"""
import argparse
import pathlib
import subprocess

from PIL import Image


def main():
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument("directory", type=pathlib.Path)
    parser.add_argument("--fixture-binary", type=pathlib.Path, required=True)
    parser.add_argument("--pdftoppm", default="pdftoppm")
    args = parser.parse_args()
    args.directory.mkdir(parents=True, exist_ok=True)
    result = subprocess.run([str(args.fixture_binary.resolve()), str(args.directory)],
                            check=True, capture_output=True, text=True)
    red, green, blue, yellow = (255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 0)
    corners = {
        0: (blue, yellow, red, green),
        90: (red, blue, green, yellow),
        180: (green, red, yellow, blue),
        270: (yellow, green, blue, red),
    }
    checked = 0
    for line in result.stdout.splitlines():
        name, *values = line.split()
        _, rotation, _, unit = name.split("-")
        rotation, unit = int(rotation), int(unit)
        left, bottom, right, top = map(float, values)
        width, height = (100 * unit, 150 * unit) if rotation % 180 == 0 else (150 * unit, 100 * unit)
        assert abs(right - left - width) < 1e-6, (name, "physical width")
        assert abs(top - bottom - height) < 1e-6, (name, "physical height")
        prefix = args.directory / f"{name}-poppler"
        subprocess.run([args.pdftoppm, "-r", "72", "-f", "1", "-l", "1", "-singlefile", "-png",
                        str(args.directory / f"{name}-imposed.pdf"), str(prefix)], check=True)
        with Image.open(prefix.with_suffix(".png")) as image:
            assert image.size == (800, 800), (name, "sheet dimensions", image.size)
            offset = 7.5 * unit
            positions = ((left + offset, 800 - top + offset), (right - offset, 800 - top + offset),
                         (left + offset, 800 - bottom - offset), (right - offset, 800 - bottom - offset))
            for position, expected in zip(positions, corners[rotation]):
                actual = image.convert("RGB").getpixel(tuple(map(round, position)))
                assert all(abs(a - b) <= 2 for a, b in zip(actual, expected)), (name, position, actual, expected)
        checked += 1
        print(f"PASS {name}: physical size and all four independently rendered corners")
    assert checked == 8, f"Expected 8 coordinate fixtures, got {checked}"


if __name__ == "__main__":
    main()
