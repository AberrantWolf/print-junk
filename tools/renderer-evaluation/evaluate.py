"""Backend-neutral offline fixtures and independent PDF measurements.

Usage: evaluate.py --backend NAME OUTPUT_DIR COMMAND [COMMAND ...]
COMMAND placeholders: {input}, {output}. Run once per backend. Install pypdf
in the evaluation environment, not the application. All fixtures are synthetic
and licensed under the repository's MIT license. PDFs/results remain local.
"""
import argparse
import json
import pathlib
import resource
import subprocess
import time

from pypdf import PdfReader

STYLE = """@page {size:120mm 180mm; margin:12mm}
body {font:12pt serif; line-height:1.4; margin:0} p {widows:2; orphans:2}
table {border-collapse:collapse} td {border:1px solid black}
svg {max-width:100%} .recto {break-before:right} .drop {float:left;font-size:48pt}
"""


def fixtures():
    markers = [f"TOKEN{i:04d}" for i in range(300)]
    yield "nested", f"<section><div><h1 id='nested'>Nested paragraph</h1><p>{' '.join(markers)}</p></div></section>", markers
    markers = ["NASA", "CAPTION-END", "TABLE-END", "RECTO-END"]
    yield "production", """<h1 id='start'>Production</h1>
<p><span class='drop'>N</span>ASA keeps its capitalization.</p>
<figure><svg width='600' height='1000' viewBox='0 0 600 1000'>
<rect width='600' height='1000' fill='cyan'/><circle cx='300' cy='500' r='100' fill='red'/>
</svg><figcaption>CAPTION-END</figcaption></figure>
<table><tr><td>Header</td></tr><tr><td>TABLE-END</td></tr></table>
<section class='recto'><h2 id='destination'>Recto start</h2><a href='#start'>Back link</a><p>RECTO-END</p></section>""", markers
    yield "unicode", """<h1>Unicode and math</h1><p>日本語の組版 — café ﬁancée</p>
<p dir='rtl'>العربية עברית</p><math><mfrac><mi>x</mi><mn>2</mn></mfrac></math>
<p>UNICODE-END</p>""", ["UNICODE-END", "日本語", "café"]


def inspect(path, markers):
    reader = PdfReader(path)
    text = "\n".join(page.extract_text() or "" for page in reader.pages)
    compact = "".join(text.split())
    expected = (120 * 72 / 25.4, 180 * 72 / 25.4)
    sizes = [[float(p.mediabox.width), float(p.mediabox.height)] for p in reader.pages]
    return {"pages": len(reader.pages), "bytes": path.stat().st_size,
            "missing": [m for m in markers if m not in compact],
            "duplicates": [m for m in markers if compact.count(m) > 1],
            "exact_size": all(abs(w-expected[0]) < .1 and abs(h-expected[1]) < .1 for w, h in sizes),
            "page_sizes_pt": sizes, "extracted_characters": len(text)}


def main():
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument("output", type=pathlib.Path)
    parser.add_argument("--backend", required=True)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    results = []
    for name, body, markers in fixtures():
        source = args.output / f"{name}.html"
        source.write_text(f"<!DOCTYPE html><html><head><meta charset='utf-8'><style>{STYLE}</style></head><body>{body}</body></html>")
        for run in range(2):
            output = args.output / f"{args.backend}-{name}-{run}.pdf"
            command = [part.format(input=str(source), output=str(output)) for part in args.command]
            start = time.monotonic()
            try:
                result = subprocess.run(command, capture_output=True, text=True, timeout=120, check=False)
                row = {"fixture": name, "run": run, "seconds": time.monotonic()-start,
                       "exit": result.returncode, "stderr": result.stderr[-4000:]}
                if result.returncode == 0:
                    row.update(inspect(output, markers))
            except Exception as error:
                row = {"fixture": name, "run": run, "error": str(error)}
            results.append(row)
            print(json.dumps(row), flush=True)
    # ru_maxrss is the largest child high-water mark, not a sum or a per-fixture measurement.
    report = {"backend": args.backend, "child_peak_rss_platform_units": resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss,
              "results": results}
    (args.output / f"{args.backend}.json").write_text(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
