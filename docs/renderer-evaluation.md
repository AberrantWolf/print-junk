# Renderer evaluation — initial recommendation, not replacement approval

## Outcome

WeasyPrint 69.0 is the strongest candidate in the **initial local synthetic
comparison**. Continue qualifying it before proposing a bundled replacement.
Do not replace Fulgur yet: packaging, resource isolation, cancellation and the
full book/fixture matrix are still unverified.

The current patched Fulgur backend fails a non-waivable content-completeness
case. A 300-token nested paragraph loses 12 tokens. Upstream Fulgur is not a
drop-in fix: it retains the text in the PDF stream but paints 1,879 characters
outside the page, with a visually empty first page. Neither result is suitable
for production approval merely because a PDF was generated.

## Measured initial results

Host: macOS ARM64. All inputs were synthetic and remained local. Raw metrics
are preserved in `tools/renderer-evaluation/baseline-2026-08-31.json`.

| Candidate | Nested paragraph | Physical page size | Main current concern |
| --- | --- | --- | --- |
| Patched Fulgur 0.40.0 | 12 of 300 tokens missing, 3 pages | Within 0.1 pt | Content loss; local patch ownership |
| Upstream Fulgur 0.40.0 wheel | Raw tokens present, 1,879 off-page characters, 2 pages | Within 0.1 pt | Clipping; raw extraction alone gives a false pass |
| WeasyPrint 69.0 | All tokens present and on-page, 4 pages | Within 0.1 pt | Native dependency bundling not tested |
| Chrome 151.0.7922.175 + Paged.js 0.4.3 | All tokens present and on-page, 4 pages | Height about 0.236 pt short | Physical-size precision; browser packaging and deprecated transitive dependencies |

The oversized-figure/drop-cap/table and Unicode/math fixtures also ran, but
have not received complete visual/semantic sign-off. Missing-word checks around
floats can be extraction-order artifacts; CJK/RTL, font embedding and math need
explicit inspection. No local user EPUB books were qualified in this run.

The two timings per fixture use fresh subprocesses, not retained engines.
Patched Fulgur used a Rust debug build; upstream used a Python wheel. These are
not fair optimized cold/warm performance comparisons. Peak child RSS is a
process high-water mark, not a per-fixture allocation measurement.

## Maintenance and packaging implications

- Fulgur preserves the current embedded-Rust deployment, but its audited patch
  does not establish general nested-flow correctness. No new long-term backend
  workaround was added. Required source/provenance/license paths are exposed by
  narrow vendor ignore exceptions; the application backend is unchanged.
- The local WeasyPrint evaluation needed Pango/GObject libraries in addition to
  Python packages. A distribution must bundle and pin the runtime, native
  libraries and fonts. Bundle size, signing, relocatability and update procedures
  have **not** been measured or validated on the four desktop architectures.
- Chromium needs a managed browser binary plus the pagination script. The
  evaluated Paged.js dependency tree included deprecated core-js 2/Babel
  polyfill packages. Rendering used an isolated profile and blocked requests;
  that is an evaluation precaution, not a finished application sandbox.

## Required before a replacement recommendation is final

1. Complete the agreed content, links, generated matter, fixed/reflowable,
   mirrored margin, recto/verso, blank-page, CJK/RTL/font/math fixture matrix.
2. Run licensed/user-supplied books locally; inspect page images, text/image
   completeness, named destinations and PDF structure together.
3. Measure optimized cold/warm runtime, bounded peak memory, cancellation,
   offline resource enforcement and packaged size.
4. Prove bundled-runtime packaging/signing on macOS Intel/ARM, Windows x64 and
   Linux x64. Native CI on those hosts remains required.
5. Define immutable renderer inputs/resources/geometry/diagnostics/anchors and
   cancellation, then request explicit approval for the proposed migration.
   Retire the old backend if a migration is subsequently approved.

## Running the fixtures

`tools/renderer-evaluation/evaluate.py` accepts a backend command with `{input}`
and `{output}` placeholders. Use a temporary evaluation environment; do not
install candidate runtimes into the application or render with network access.

The application-level publication regression can be reproduced with:

```sh
cargo run -p pdf-typeset --example publication_fixture --locked -- /tmp/pj-publication-fixture
python tools/renderer-evaluation/check_publication.py /tmp/pj-publication-fixture
```

The Python checker requires pypdf and independently verifies retained/excluded
text, renamed headings and generated title-page content in full and focused
outputs. Poppler visual review confirmed separate title/body pages in both
current output paths. This fixture does not certify all publisher layout.
