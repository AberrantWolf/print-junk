# Print Junk Fulgur patch

## Provenance and audit (2026-08-31)

Base: crates.io `fulgur` 0.40.0, upstream tag
<https://github.com/fulgur-rs/fulgur/releases/tag/v0.40.0>.
The upstream release was checked on 2026-08-31; 0.40.0 remains the latest.
The upstream dual license permits distribution under MIT; the included
`LICENSE-MIT` is copied verbatim from that tag. This checkout distributes this
Rust dependency code under that license. The bundled test font is separately
licensed under SIL OFL 1.1; its embedded copyright/license metadata was inspected
and the matching upstream license is included in `tests/fixtures/fonts/OFL.txt`.
License source: https://raw.githubusercontent.com/notofonts/latin-greek-cyrillic/main/OFL.txt.

A recursive comparison against the Cargo registry copy found exactly one
modified upstream file: `src/pagination_layout.rs`. Cargo metadata, library
sources and tests otherwise match. Registry cache markers, the upstream lock
file and the unnormalized manifest are not required for workspace builds.

Application clean-source builds pass with these vendored files. This is not a
claim that the upstream vendor package's own full test suite is self-contained:
three upstream unit-test `include_bytes!` paths still point outside the package
at `examples/.fonts/NotoSans-Regular.ttf`. The application regression harness
does not depend on those private/external fixtures. Resolving the upstream test
packaging gap remains part of vendor qualification, not a reason to add an
unreviewed rendering patch.

Audit scope: the patch replaces the overflow-tolerant line splitting loop,
routes nested inline roots through it, and tracks parent fragments across the
resulting pages. It does **not** implement parsed CSS widow/orphan values
(the fragmenter still uses two lines), general float pagination, or guarantee
completeness of arbitrary EPUB layout. Output fixtures must guard these gaps;
do not treat the patch as a general publisher-layout fix. Further long-term
compatibility changes are gated on the renderer comparison.

This directory contains the source of `fulgur` 0.40.0 from crates.io. Print
Junk uses it through the workspace's `[patch.crates-io]` entry so EPUB
publisher layout can paginate paragraphs nested below spine and chapter
containers.

Local changes are intentionally limited to `src/pagination_layout.rs`:

- split body-direct paragraphs in the remaining page strip when widow and
  orphan constraints permit, instead of always moving the whole paragraph;
- apply the same line-aware fragmentation to paragraphs inside ordinary block
  containers; and
- rebalance a split near the paragraph tail so the next page keeps the default
  two widow lines without allowing content to overflow the page.

The patch should be removed when an upstream Fulgur release provides equivalent
nested inline fragmentation and the Print Junk regression tests pass against
that release.
