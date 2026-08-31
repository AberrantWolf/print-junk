# Publisher renderer decision: recommend bundled WeasyPrint

2026-08-31. **Recommendation ready; migration not approved; production
qualification incomplete.** This concerns EPUB/publisher HTML pagination, not
the PDF viewer or the Typst retypesetting engine.

## Decision

Recommend WeasyPrint 69.0 in a version-pinned, bundled, offline worker process.
Its measured book-pagination behavior is a better fit for Print Junk than either
Fulgur 0.40.0 or Chromium/Paged.js. Keep the shared publication model, production
geometry/preflight, and explicit presentation approvals outside the renderer.

This is not a recommendation to pipe arbitrary EPUB HTML into WeasyPrint and
declare it production-ready. Native MathML, oversized artwork, unsupported CSS,
font substitution, and whole-book integration still need explicit handling.
Missing content or changed mathematical meaning must block output, not become
an acceptable presentation fallback. A backend replacement requires the user's
separate approval; no application backend was changed in this evaluation.

## What was actually tested

- Ten local EPUBs inventoried. One declares encrypted resources and was skipped
  without attempting decryption. No book contents were uploaded or committed.
- Eighteen complete standalone source documents from nine usable books: the
  longest text document and an image-heavy document from each. This includes
  prose, code, tables, publisher CSS, ornamental initials, SVG wrappers, and
  chapters with up to 115 images. These are **not nine complete rendered books**.
- Eight synthetic cases: nested paragraphs; floats/oversized SVG; Unicode;
  mirrored margins/blank/recto-verso/contents/destinations; long tables; a
  four-corner raster; CJK/bidi/native MathML; and resource isolation.
- Patched Fulgur built with `--release`; upstream pyfulgur 0.40.0; WeasyPrint
  69.0; Google Chrome 151.0.7922.175 with Paged.js 0.4.3. Current Fulgur release
  checked against [upstream](https://github.com/fulgur-rs/fulgur/releases/tag/v0.40.0).
- All candidates received the same flattened, local resources and publisher
  CSS, with 120 x 180 mm page geometry. No Fulgur drop-cap/image-fit workarounds
  were applied. Source documents remained separate to avoid confounding engine
  behavior with CSS merging or structural editing.
- pypdf and Poppler text checks, PDFMiner painted-object bounds, and Poppler
  visual inspection were used together. Samples of rendered page images were
  reviewed, not every page of every output.

The preparation harness initially omitted an HTML UTF-8 declaration when
converting XML EPUB content to HTML. A second oracle issue treated unresolved
XML `&mdash;` entities as literal text. Both were corrected, the affected outputs
rerendered or rescored as appropriate, and regression tests added. Initial
pre-correction metrics must not be used to rank engines.

WeasyPrint's documented `presentational_hints=True` is necessary to honor HTML
image width/height attributes, which browsers honor by default. It is enabled
in the final adapter and results. The default-off run incorrectly overflowed
the otherwise fitted synthetic image. This is an explicit integration setting,
not a source-artwork alteration.

Anonymous final measurements: `tools/renderer-evaluation/decision-2026-08-31.json`.
The earlier `baseline-2026-08-31.json` remains a distinct initial experiment
using different font settings; its 12-token loss is not the 9-token loss below.

## Output findings

| Check | Patched Fulgur | Upstream Fulgur | WeasyPrint | Chrome + Paged.js |
| --- | --- | --- | --- | --- |
| Nested 300-token paragraph | 291 tokens extracted | 300 extracted, but 2,159 characters painted off-page | 300, no off-page text | 300, no off-page text |
| Recto/verso starts | First recto starts on page 4; 6 pages total | Same failure | Correct pages 3/4; 4 pages total | Correct pages 3/4; 4 pages total |
| Contents target page numbers | Missing | Missing | Correct 3/4 | Correct 3/4 |
| Repeated table header over 8 pages | Header once | Header once | Header on all 8 pages | Header once |
| Four-corner fitted raster | All present | All present | All present with HTML hints enabled | All present |
| Native MathML fraction | Flattened to inline text | Flattened to inline text | Flattened to inline text | Fraction laid out correctly |
| Page dimensions | Exact within measurement tolerance | Exact | Exact | Height short by 0.2362 pt (about 0.083 mm) |

The book fixture has two identically titled headings with distinct IDs. Both
WeasyPrint and Chromium preserve correct outline page destinations; WeasyPrint
also exports the expected `first`, `second`, and `title` named destinations.
Mirrored left/right body positions and the intentional blank were checked.
Fulgur's blank first paragraph page and the missing table headers were visually
confirmed, not inferred solely from extracted text.

CJK and one mixed Arabic/Latin/numeric/Hebrew line rendered plausibly in
WeasyPrint and Chromium. Fulgur showed missing numeral glyphs in this probe.
This is a narrow visual check, **not comprehensive bidi, RTL-book, vertical CJK,
or Unicode-extraction certification**. WeasyPrint's own
[feature documentation](https://doc.courtbouillon.org/weasyprint/stable/api_reference.html#css-level-2-revision-1)
still lists RTL/bidi limitations; the successful example must not overrule that.

### Real-book text and images

Across 6,091 sampled normalized 32-character source probes:

| Candidate | Probes not found in extracted text |
| --- | ---: |
| Patched Fulgur | 506 |
| Upstream Fulgur | 356 |
| WeasyPrint | 6 |
| Chrome + Paged.js | 13 |

These are **triage measurements, not counts of lost passages**. Reading order,
generated page numbers, repeated headings, and extraction differences can break
a probe. The remaining WeasyPrint/Chromium discrepancies in Gutenberg front
matter and long prose still need complete reconciliation. Do not certify a book
on this score alone. Fulgur's independent synthetic content-loss failure is
already sufficient to reject it as the production direction.

In the 96-image craft chapter, PDFMiner observes 96 painted images in both
WeasyPrint and Chromium, but seven extend outside the physical page. Visual
inspection confirms clipping of tall composite illustrations. Fulgur paints
none of these unsized images in the raw harness, although the explicit-size
synthetic image works. Its speed/memory measurements therefore do not represent
equivalent complete rendering work.

Required integration behavior: derive image/figure fit from final trim and
caption space, preserve all artwork, and require approval for presentation
changes. A successful PDF write cannot waive clipping or missing content.

## Runtime and packaging evidence

Host: macOS ARM64. Fresh subprocesses, potentially warm filesystem/font caches.
Process-tree RSS sampled every 100 ms, capped at 2 GiB, 90-second job deadline.
Shared memory is counted more than once in Chromium's process-tree total;
short Fulgur jobs can finish between samples. No universal memory claim is made.

| Measurement | WeasyPrint | Chrome + Paged.js |
| --- | ---: | ---: |
| Median of 18 chapter/document cold-process runs | 0.793 s | 3.086 s |
| Slowest of those runs | 1.583 s | 5.684 s |
| Highest observed process-tree RSS | 183.8 MiB | 1,390.6 MiB |
| Four retained-worker renders of the long technical chapter | 1.22-1.27 s each | 4.32-4.60 s each |

The retained-worker timings exclude process startup, include layout/PDF writing,
and reuse the font configuration or browser instance. They are small local
benchmarks, not whole-book or cross-platform performance guarantees.

WeasyPrint cancellation during rendering ended at 0.679 s for a 0.6 s deadline;
an intentionally low 80 MiB memory ceiling killed another render at 83.9 MiB.
Chromium cancellation ended at 1.529 s for a 1.5 s deadline. Matching worker
processes were absent afterwards. This validates the evaluation supervisor's
kill mechanism, not yet the application's cancellation contract. Memory limits
based on polling can overshoot; production needs platform resource controls.

Both evaluation adapters blocked a remote image and an outside-job file URL.
Chromium used a fresh profile and job-only request routing; WeasyPrint used a
canonical-root `URLFetcher`. These are useful checks, not a security audit.
Use manifest-granted resources and OS process restrictions in production:
[WeasyPrint warns about untrusted HTML/CSS](https://doc.courtbouillon.org/weasyprint/stable/common_use_cases.html#security).

### An actual bundled-runtime prototype

A macOS ARM `--onedir` PyInstaller 6.22.2 bundle was built locally: about **63 MiB
uncompressed**, including Python 3.12.13 and the discovered native libraries.
This is a prototype size, not the final installer increment or compressed size.

- The first launch without a library search path failed to locate GObject.
- Pointing the child's library search path at its bundled `_internal` directory
  succeeded. Dynamic-library tracing showed the relevant Python/Pango/HarfBuzz
  libraries coming from the bundle, not Homebrew.
- A clean-environment launch with job-only font configuration and a supplied
  Noto font rendered all 300 tokens on four correctly sized pages. The TTF was
  derived locally from the licensed vendored WOFF2 for Fontconfig discovery.
- The prototype passes ad-hoc `codesign --verify --deep --strict`. It has **not**
  been Developer-ID signed, hardened-runtime qualified, notarized, or tested on
  a clean machine. Its build-host native library deployment targets need audit.

Windows upstream already publishes a 29,832,155-byte ZIP containing its standalone
build ([release](https://github.com/Kozea/WeasyPrint/releases/tag/v69.0)); its
[build workflow](https://github.com/Kozea/WeasyPrint/blob/v69.0/.github/workflows/exe.yml)
uses Python, MSYS2 Pango and PyInstaller. That demonstrates a packaging route,
not validation of our restricted worker. Our native verification still needs:

| Target | Remaining packaging proof |
| --- | --- |
| macOS ARM | Relocation on a clean host, minimum OS, hardened runtime, signing/notarization |
| macOS Intel | Native x64 Python/Pango closure, same fixtures and signing |
| Windows x64 | Our worker/resource restrictions, DLL closure, Authenticode/AV checks |
| Linux x64 | Chosen minimum glibc baseline, bundled native closure, Fontconfig isolation |

The installed universal Chrome application measured about 1.4 GiB and Paged.js
about 5.9 MiB. That is **not** a minimal redistributable Chromium package estimate.
A pinned browser distribution and its own update/signing process would still
be required; using the user's installed browser is not the proposed product.

## Migration proposal, subject to approval

### DRY

1. Keep one resolved publication/geometry/resource snapshot shared by full
   preview, focus, export and Send to Impose. Renderer adapters must not resolve
   source hierarchy or reinvent source preparation.
2. Define an immutable renderer request: source fingerprint, resolved HTML,
   resource manifest/bytes, physical geometry, font policy, destination IDs,
   job identity and cancellation. Return PDF, physical anchors, page geometry,
   structured diagnostics and presentation findings.
3. Reuse the existing math conversion/escaping helpers. Existing math support is
   primarily TeX/Typst with SVG fallback; it is **not a complete native MathML
   converter**. Bare MathML needs a verified shared adapter or an explicit
   non-waivable unsupported-content error. Never emit `x+12` for a fraction.

### Best practices

4. Package one pinned WeasyPrint worker and its native dependencies per platform.
   No runtime downloads, shell command interpolation, installed-Python/browser
   dependency, or unrestricted URL fetches. Audit transitive licenses and fonts.
5. Keep worker startup/lifecycle in the existing job coordinator. Bound jobs and
   allocations, close stale viewers, validate the complete output before atomic
   promotion, and invalidate approvals on renderer/resource/layout changes.
6. Make engine upgrades fixture-gated. WeasyPrint explicitly notes that releases
   can change layout despite API continuity
   ([versioning policy](https://doc.courtbouillon.org/weasyprint/stable/api_reference.html#versioning)).

### Usefulness for printers and bookbinders

7. Retain exact trim/bleed geometry, mirrored binding margins, physical page-start
   rules and finishing preflight. Make oversized-figure handling and unsupported
   CSS visible; missing content/geometry errors remain non-waivable.
8. Finish whole-book fixtures for source-qualified links, exclusions/re-inclusion,
   generated matter, fixed/reflowable mixing, footnotes, widows/orphans, floats,
   CJK/RTL/font coverage and independent text/image completeness. Reconcile the
   outstanding source probes and review actual production page images.
9. Only after native packaging and output gates pass, switch publisher output and
   remove Fulgur plus its workaround path/vendor patch. Do not retain a permanent
   backend selector. Typst retypesetting and the existing viewer remain separate.

The remaining gates are real work, not reasons to retain Fulgur as the long-term
choice. **Approve the WeasyPrint migration direction separately from production
sign-off.** If native MathML without preparation is a hard requirement, Chromium
is the stronger candidate for that specific feature, at the measured cost of
weaker table pagination, size precision and a larger runtime.

## Reproducing the evaluation

Install `tools/renderer-evaluation/requirements-candidates.txt` into a temporary
environment. Native Pango dependencies and a separately pinned Chromium/Paged.js
installation are also needed; none were added to the application dependency graph.

```sh
cargo build --release -p pj-html --features publisher --example renderer_fixture --locked
python tools/renderer-evaluation/prepare_corpus.py /path/to/local-epubs /private/evaluation/corpus
python tools/renderer-evaluation/prepare_probes.py /private/evaluation/corpus
python tools/renderer-evaluation/compare_corpus.py /private/evaluation/corpus /private/evaluation/results --backend weasyprint
python tools/renderer-evaluation/inspect_layout.py /private/evaluation/results
python -m unittest discover -s tools/renderer-evaluation -p 'test_*.py'
```

Use `--backend patched`, `upstream`, or `chromium` for the other candidates.
Chromium needs `PJ_NODE`, `PJ_PLAYWRIGHT`, `PJ_CHROMIUM`, and `PJ_PAGEDJS` paths.
`PJ_REPEATS=4` exercises retained WeasyPrint/Chromium workers. `review_pages.py`
renders chosen pages through Poppler for visual inspection. Keep prepared HTML,
assets, text oracles, PDFs, screenshots and detailed logs local and out of git.
