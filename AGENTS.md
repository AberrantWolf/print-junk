# AGENTS.md

This file provides guidance for coding agents working in this repository.

## Purpose

Collection of PDF processing and generation tools — features wanted but not found in usable FOSS form. Targets real-world print production and bookbinding workflows through a connected suite of 3 focused dual-mode (`CLI + GUI`) executables.

## Commands

```bash
# Build the full suite (CLI + GUI)
cargo build --release --locked

# Build headless CLI-only (without GUI or PDF viewer)
cargo build --workspace --no-default-features --locked

# Run the 3 dual-mode tools (no flags = GUI; flags or pipes = headless CLI)
cargo run --release -p pj-impose
cargo run --release -p pj-impose -- --help
cargo run --release -p pj-typeset -- --help
cargo run --release -p pj-cards -- --help

# Tests
cargo test --workspace --locked         # whole workspace
cargo test -p pj-imposition             # one crate
cargo test -p pj-imposition --test production_regressions
cargo test -p pj-imposition spread      # tests matching a substring

# Lint — workspace lint config is strict; correctness/suspicious are deny-level
cargo clippy --workspace --all-targets --locked -- -D warnings

# Imposition example binaries (visual/format sanity checks)
cargo run -p pj-imposition --example production_formats
cargo run -p pj-imposition --example coordinate_fixture -- /tmp/print-junk-coordinates

# Typesetting sample (writes a typeset PDF for visual checks)
cargo run -p pj-typesetting --example sample -- /tmp/sample.pdf
```

Note: `platen_render_test` (in `pj-ui-kit`) requires the `pdf-viewer` feature; it is skipped under `--no-default-features`.

## Architecture

Cargo workspace. Three focused dual-mode (`CLI + GUI`) binaries share domain logic through library crates — **no PDF domain logic lives in the app crates**; it goes in the `pj-*` libraries so both CLI and GUI reuse it, and `pj-impose` / `pj-cards` stay 100% free of Typst and HTTP dependencies.

```
crates/
  pj-impose          Dual-mode CLI + GUI imposition & bindery studio (`.pjimpose`)
  pj-typeset         Dual-mode CLI + GUI Typst book typesetting studio (`.pjtypeset`)
  pj-cards           Dual-mode CLI + GUI duplex flashcard studio (`.pjcards`)
  pj-win-shim        Console-subsystem `.com` pass-through shim for Windows terminal piping
  pj-ui-kit          Shared Pressroom theme, fonts, transactional viewer, printer dialog & IPC
  pj-runtime         Domain-agnostic generic async job coordinator & viewer channels
  pj-imposition      Imposition planner, sheet-to-page auto-sizing solver, marks & PDF renderer
  pj-geometry        Source-coordinate normalization, PDF snapshots and text-map checks
  pj-calibration     2-page duplex back-side registration calibration & verification PDFs
  pj-document        Shared authoring-source classification, EPUB boundary & asset resolvers
  pj-storage         Atomic single/batch file writes, `printers.json` & SHA-256 file watching
  pj-project         Feature-gated studio archives (`.pjimpose`/`.pjtypeset`/`.pjcards`) + `.pjproj` import
  pj-flashcards      Flashcard table mapping, grid planner & subsetted CID PDF generation
  pj-typesetting     Plain text / Markdown / HTML → Typst book compiler (stamps `/TrimBox`)
  pj-import          Markdown / HTML / URL / arXiv acquisition and vector figure upgrades
  pj-units           Shared paper sizes, stock presets, printer profiles, transforms & unit math
```

### Connected Suite Seams & GUI Async Model

- **Dual-mode startup (`pj_ui_kit::classify_invocation`)**: Zero arguments or positional inputs only (when not piped) launches the GUI directly onto the workbench; CLI flags (`-o`, `--help`, subcommands), `-`, or redirected `stdin`/`stdout` run headless CLI without initializing `eframe`.
- **Unix PDF piping**: `pj-typesetting` stamps explicit `/TrimBox` and `/BleedBox` on generated pages so `pj-typeset doc.md | pj-impose - > out.pdf` carries exact finished trim geometry over standard streams.
- **Shared shop config & live handoff**: `~/.config/print-junk/printers.json` (`pj_units::ShopConfig` via `pj_storage`) shares calibrated printer profiles and display units across tools. `FileWatchTracker` reloads updated PDFs/manuscripts/CSVs on disk, and `pj_ui_kit::suite_ipc` powers one-click **"Open in Impose →"** from `pj-typeset`.
- **Non-blocking async UI**: The GUI never blocks on PDF or disk I/O. Each studio defines its own `RoutedCommand` / update enum over `pj-runtime` channels; `pj-ui-kit` provides the shared `ViewerBackend` (hayro/platen LRU page cache) and transactional `ViewerState` (swapping pending previews only once the target page raster arrives, with optional screen-space `OverlayPainter` callbacks).
- **Studio archives**: `pj-project` feature-gates `.pjimpose` (`imposition`), `.pjtypeset` (`typesetting`, embedding imported assets & editable text), and `.pjcards` (`flashcards`, embedding pasted rows), while transparently importing legacy `.pjproj` v3..v7 archives.

### pj-imposition structure

`config.rs` owns versioned production settings (`PRODUCTION_CONFIG_VERSION = 4`), `SourcePageSpec` curation, and `ExportScope`; `source.rs` resolves geometry (`FinishSizeBasis::Auto`), cover skipping, 2-up spread splitting, and auto-detected bleed from immutable source snapshots; `signatures.rs` owns allocation and per-signature creep; `plan.rs` owns `solve_sheet_cell_size` (`FinishSizeBasis::FitSheet`), RTL/LTR signature & cut-and-stack placement, and `scope_plan_outputs`; `statistics.rs` projects coverage and physical totals; `marks.rs` plans outer marks, stepped spine collation blocks, inner-valley sewing ticks, and waste-margin slugs; `preflight.rs` owns Tier-1 `AssumedSetting`s and Tier-2/3 `PreflightIssue`s with structured `PreflightFix` actions; `plan_render.rs` emits PDFs. Integration regressions live in `tests/production_regressions.rs`.

### Ebook conversion boundary

PDF is the only ebook-to-print handoff. Print Junk does not parse, edit, or paginate EPUB files and does not bundle a browser or Python renderer. Direct users to export a single-page PDF with Calibre, inspect it, then open it in `pj-impose`. Keep this rule centralized through `pj-document` source-format classification and its shared handoff guidance; file pickers, drag/drop, CLI, and project migrations must agree. Private ebooks and generated PDFs stay outside Git.

## Terminology (print/bookbinding domain)

- **Sheet**: a physical sheet of paper. **Printer Page**: one side of a sheet as printed.
- **Page**: one side of printed content. **Book Page**: one side of a leaf — multiple book pages fit on one printer page in signature binding.
- **Leaf**: front and back of a single piece of paper. **Recto**: front of a leaf. **Verso**: back of a leaf.
- **Signature**: a collated set of folded pages. **Book**: signatures bound together.
- **Spine**: the bound back of a book; also the fold line of a signature. **Spread**: verso + recto aligned with the spine in the middle.

## Development guidelines

1. Be concise, correct, direct.
2. Shared logic goes in library crates, never in the CLI/GUI app glue.
3. Responsive UIs only — async + channels, never block the UI thread.
4. Modular design: with any major change, ask whether a file should be split or logic extracted into a (reusable) crate.
5. **There is no stable API.** Always favor better design over preserving existing signatures. When a new system replaces an old one, delete the old one — don't leave both.
6. Never use dead/unmaintained crates; prefer the latest version.
7. **Never silence clippy with `#[allow(...)]`** — fix the underlying code. Workspace-level allows in root `Cargo.toml` are a temporary debt to be eliminated (see the TODO there); do not add new ones.

## Planning requirements

Every implementation plan must address three sections:

1. **DRY** — identify duplication to reduce and existing abstractions to reuse; consolidate patterns already present elsewhere.
2. **Best practices** — improve adherence to codebase conventions and Rust idioms; flag and propose fixes for anti-patterns the change touches.
3. **Usefulness for printers and bookbinders** — evaluate from the perspective of real print production; ensure terminology, defaults, and behavior match professional workflows.

## Notes

- PDF rendering is provided by the shared `junk-libs-platen` crate (git dep, gated behind the `pdf-viewer` feature) — a pure-Rust engine (hayro), so there is nothing to download, bundle, or bind at runtime, and pages can render in parallel.
- Releases are tag-driven: bump version in root `Cargo.toml` `[workspace.package]`, then push a `vX.Y.Z` tag — the GitHub release workflow builds all platforms. See `INSTALL.md` for runtime/build dependencies.
- `Imposition Details.md` contains in-depth reference on imposition math and arrangements.
