# Production repair status

Updated 2026-09-01.

## Product boundary

Print Junk owns finished-PDF inspection, imposition, marks, and output, plus a separate Typst authoring tool for plain text, Markdown, and HTML. It no longer owns EPUB parsing, structural editing, publisher-CSS compatibility, or ebook pagination.

The supported ebook workflow is:

1. Export a normal single-page PDF with Calibre.
2. Inspect that PDF for editorial and pagination defects.
3. Open it in Imposition.
4. Confirm finished size, bleed, printable area, marks, fold convention, signature schedule, and creep.

The retired Fulgur and WeasyPrint implementations, publisher-runtime packaging, publication edit model, fallback approvals, focus proofs, EPUB archive payloads, and renderer comparison harness have been removed. Historical v6 project references migrate to an actionable ebook notice. They are not silently treated as HTML.

## Completed production repairs

### Signature allocation and creep

- Signature policies are explicit: full-size padding, short final, and balanced.
- New jobs balance; migrated v2 jobs preserve full-size padding.
- Optional minimum-size and last-N balancing overrides are validated centrally.
- A planned signature owns its source range, sheets, blanks, and nesting depth.
- Ordering, creep, marks, statistics, preflight, and rendering consume the plan.
- Manual creep is evaluated per actual signature; a one-sheet signature receives zero creep with a diagnostic.

### Geometry and printable area

- Source normalization retains Form BBox/Matrix semantics, nonzero origins, `UserUnit`, and quarter turns.
- Placements carry the complete source-to-sheet transform. Rendering does not reconstruct alignment, rotation, scale, or creep.
- Supplied coverage and effective repaired coverage are reported separately.
- Manual press margins are non-printable sheet exclusions.
- The planned production envelope includes mark stroke width and both duplex faces.
- Negative clearance is a blocking geometry error.
- Raster dimensions and estimated allocation are checked before the 512 MiB ceiling.

### Async ownership and persistence

- Coordinator-owned session, request, revision, destination, and lane identities route results.
- Replaceable previews coalesce within their lane; exports and saves do not.
- Stale jobs cannot install a viewer document or mutate a new project.
- Project reads and writes run off the UI thread.
- Explicit project archives use immutable snapshots, content-addressed shared blobs, bounded archive reads, and atomic replacement.
- Multi-file imposition exports use centralized names and staged promotion.

### Verification

- Production regressions cover signature invariants, page order, fold/duplex orientation, transforms, asymmetric bleed, printable-area fit, source replacement, save failures, job reordering, and bounded raster allocation.
- Coordinate output is independently checked with Poppler pixels by `tools/pdf-quality/check_coordinates.py`.
- CI builds/tests on macOS Intel/ARM, Windows x64, and Linux x64; WASM no-default-features compilation remains a compile gate only.

## Deliberately retired findings

The original publication-edit resolver, publisher fallback approvals, fixed/reflowable EPUB handling, publisher renderer capability transforms, EPUB source snapshot invalidation, and ebook focus-proof defects are closed by removing that product surface. They must not be reintroduced as one-off adapters. A future ebook feature would require a new product decision and an end-to-end design rather than restoring these paths.

## Remaining qualification work

- Run and review every visual imposition fixture on representative production PDFs, especially asymmetric duplex margins and all fold conventions.
- Complete clean-checkout release builds on every supported native target after this format-7 migration.
- Continue reducing workspace-level Clippy exceptions in `Cargo.toml`; do not add local lint suppressions.
- The WASM browser-filesystem gap remains: compilation does not establish browser import, persistence, or export functionality.
- Calibre-produced PDFs can still contain poor pagination, missing fonts, or damaged content. Print Junk can preflight PDF/press geometry, but editorial visual review remains required before imposition.

## Acceptance commands

```bash
cargo fmt --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --locked
cargo build --workspace --no-default-features --locked
cargo build -p print-junk-gui --target wasm32-unknown-unknown --no-default-features --locked
```
