"""Independent output check: run publication_fixture first, then pass its directory.

Requires pypdf. Kept outside the producing Rust PDF stack deliberately: the
current Fulgur CMap dialect is not accepted by lopdf's text extractor.
"""
import pathlib
import sys

from pypdf import PdfReader

directory = pathlib.Path(sys.argv[1])
for name in ("retypeset", "publisher", "retypeset-focus", "publisher-focus"):
    reader = PdfReader(directory / f"{name}.pdf")
    text = "".join("".join(page.extract_text() or "" for page in reader.pages).split())
    for marker in ("KEEPBEFORE", "KEEPAFTER", "RENAMEDLAST"):
        assert marker in text, (name, "missing", marker, text)
    for marker in ("REMOVEDBODY", "REMOVEDCHILD"):
        assert marker not in text, (name, "excluded content survived", marker)
    if not name.endswith("-focus"):
        for marker in ("GENERATEDTITLE", "GENERATEDSUBTITLE", "AUTHORNAME"):
            assert marker in text, (name, "missing generated matter", marker, text)
    print(f"PASS {name}: {len(reader.pages)} pages, inclusion/title/generated markers verified")
