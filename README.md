# Print Junk

A connected suite of 3 dual-mode (`CLI + GUI`) print-production and bookbinding tools for printers, bookbinders, and people making physical books and study decks.

Run any tool **with no flags** (or pass positional file paths) to open its interactive **Pressroom GUI**, or pass **CLI flags / Unix pipes** to run headless in scripts and pipelines without downloading or loading tools you don't need:

- **`pj-impose` (Print Junk Impose)** — Signature imposition (`Folio`, `Quarto`, `Octavo` for single-nested Saddle-Stitch, multi-signature Sewn Case, and Gathered Perfect), printshop `Cut & Stack` flat layouts, Left-to-Right & Right-to-Left (`RTL`) reading progressions, Sheet-to-Page Auto-Sizing, caliper-based paper creep, bleed analysis & vector/raster repair, authentic bindery marks (outer-spine stepped collation blocks, inner-valley sewing ticks, waste-margin sheet slugs), duplex registration calibration, screen-only Duplex X-Ray & Book Dummy proof views, and absorbed PDF box/text-map inspection. 100% offline (zero Typst or network dependencies).
- **`pj-typeset` (Print Junk Typeset)** — Book typesetting studio converting Markdown, Plain Text, HTML/XHTML, web URLs, and `arXiv` papers (with high-resolution LaTeX vector figure upgrades) into print-ready PDFs stamped with explicit `/TrimBox` via Typst. Includes live file-watch reloading, interactive section outline curation, book presets, upstream press-sheet trim auto-sizing, and one-click **Open in Impose →** handoff.
- **`pj-cards` (Print Junk Cards)** — Duplex-registered flashcard & study deck generator from CSV, TSV, or pasted Anki/spreadsheet rows, with bundled CJK typography, Card Loupe inspection, cut-sheet X-Ray proof, and shared printer calibration. 100% offline.

## Connected-but-Separate Workflows

1. **Unix PDF Piping**: `pj-typeset` stamps explicit `/TrimBox` on every page and streams pure PDF bytes to `stdout`, while `pj-impose` reads `stdin` and auto-detects `/TrimBox`:
   ```bash
   pj-typeset manuscript.md --preset trade | pj-impose -b sewn -a quarto -s a3 -o signatures.pdf
   ```
   Or derive the exact book trim size upstream for 100% native font scale on your target press sheet:
   ```bash
   pj-typeset zine.md --fit-sheet letter --arrangement folio | pj-impose -o zine-booklet.pdf
   ```
2. **Live GUI Handoff & Disk Watching**: Click **Open in Impose →** in `pj-typeset` to write `<name>.block.pdf` atomically and open (or focus) `pj-impose`. With `⟳ Watching Disk` active in `pj-impose`, re-exporting from `pj-typeset`, `typst watch`, `latexmk`, or Calibre automatically updates the imposed signatures live.
3. **Shared Shop Printer Profiles**: `~/.config/print-junk/printers.json` shares calibrated `(Back X, Back Y, Skew°)` duplex offsets, non-printable hardware margins, default paper, and `mm`/`in` display units across `pj-impose` and `pj-cards`.

## Ebook Conversion Boundary

Print Junk deliberately does not edit or paginate EPUB files. Use [Calibre](https://calibre-ebook.com/download) to export an ordinary single-page PDF at your intended finished trim size (without pre-imposed spreads or crop marks), inspect it, then open that PDF in `pj-impose`.

## Quick Start

```bash
# Launch interactive Pressroom GUIs (zero flags, or positional file paths)
pj-impose
pj-impose novel.pdf
pj-typeset chapter1.md
pj-cards vocab.csv

# Headless CLI imposition, calibration, and PDF box inspection
pj-impose novel.pdf -b sewn -a folio --sheets-per-sig 4 --stock 80gsm --marks bindery -o imposed.pdf
pj-impose calibrate -s a4 --flip long -o duplex-cal.pdf
pj-impose inspect novel.pdf

# Headless CLI typesetting & arXiv import
pj-typeset arXiv:2310.12345 --preset preprint -o paper.pdf

# Headless CLI flashcards (from file or piped TSV)
pj-cards cards.csv --preset poker --duplex long -o deck.pdf
```

## Building from Source

```bash
# Build all 3 dual-mode tools (CLI + GUI)
cargo build --release --locked

# Build pure headless CLI binaries only (no GUI or PDF viewer dependencies)
cargo build --release --no-default-features --locked
```

See [INSTALL.md](INSTALL.md) for platform packages, macOS CLI symlink setup (`File ▾ → Install Command Line Tools…`), and Linux development headers.

## Architecture

```text
crates/
  pj-impose          Dual-mode CLI + GUI imposition & bindery studio (`.pjimpose`)
  pj-typeset         Dual-mode CLI + GUI Typst book typesetting studio (`.pjtypeset`)
  pj-cards           Dual-mode CLI + GUI duplex flashcard studio (`.pjcards`)
  pj-win-shim        Console-subsystem `.com` pass-through shim for Windows terminal piping
  pj-ui-kit          Shared Pressroom theme, fonts, transactional PDF viewer, printer dialog & IPC
  pj-runtime         Domain-agnostic async UI/worker job coordinator & viewer channels
  pj-imposition      Authoritative imposition planner, sheet-to-page solver, marks & PDF renderer
  pj-typesetting     Plain text / Markdown / HTML → Typst book compiler (stamps `/TrimBox`)
  pj-import          Local file, URL, and arXiv HTML + LaTeX vector figure acquisition
  pj-flashcards      CSV/TSV table mapping, duplex grid planner & subsetted CID PDF generator
  pj-calibration     2-page duplex registration calibration & verification PDF generator
  pj-geometry        Strict PDF box resolution, snapshots & pathological ToUnicode checks
  pj-project         Feature-gated studio archives (`.pjimpose`/`.pjtypeset`/`.pjcards`) + `.pjproj` import
  pj-storage         Atomic file publication, `printers.json` persistence & SHA-256 file watching
  pj-document        Centralized authoring format classification, EPUB boundary & asset resolvers
  pj-units           Paper sizes, stocks, printer profiles, affine transforms & unit math
```

## License

MIT
