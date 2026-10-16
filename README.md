# Print Junk

Print-production PDF tools for printers, bookbinders, and people making physical books.

## Features

- **PDF imposition** — signature, perfect, spiral, and case binding; folio/quarto/octavo arrangements; balanced signatures; creep; bleed analysis and repair; duplex-aware press clearances; and production marks.
- **PDF viewer** — page navigation with caching and prefetch.
- **Flashcard generator** — printable duplex cards from CSV.
- **Authoring** — experimental desktop typesetting from plain text, Markdown, HTML/XHTML, URLs, and arXiv papers using Typst.

Print Junk deliberately does not edit or paginate EPUB files. Ebook conversion is a separate editorial decision with source-specific CSS, font, image, and pagination tradeoffs. Use Calibre to export a single-page PDF, inspect that PDF, then open it in Print Junk's Imposition mode.

For a production-friendly Calibre handoff:

1. Set the intended finished page size and comfortable book margins in Calibre.
2. Export ordinary single pages—not spreads, printer sheets, or a booklet.
3. Leave crop, registration, and collation marks to Print Junk.
4. Inspect headings, images, tables, page breaks, fonts, and the first/last page before imposition.
5. In Print Junk, confirm finished size and bleed before generating press sheets.

Calibre documents its current [PDF output options](https://manual.calibre-ebook.com/generated/en/ebook-convert.html#pdf-output-options). It is optional and is not bundled with Print Junk.

## Installation

Download the latest release for your platform from the [Releases page](https://github.com/AberrantWolf/print-junk/releases).

| Platform | Prerequisites |
|---|---|
| macOS | None. If Gatekeeper blocks the app, right-click → **Open** or run `xattr -cr print-junk-gui`. |
| Windows | [Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist), usually already installed. |
| Linux | GUI system libraries listed in [INSTALL.md](INSTALL.md). |

## Quick start

```bash
# GUI
./print-junk-gui

# CLI help
./pdft --help

# Impose a PDF for signature binding
./pdft impose -i input.pdf -o output.pdf \
  --binding saddle-stitch --arrangement folio --sheets-per-signature 4

# Generate flashcards from CSV
./pdft flashcards -i cards.csv -o output.pdf --rows 2 --columns 3

# Experimental: typeset an arXiv paper, then impose it
./pdft import 2310.12345 -o paper.pdf
./pdft impose -i paper.pdf -o booklet.pdf \
  --binding saddle-stitch --arrangement folio
```

Flashcard CSV files and pasted CSV/TSV accept `\n` within a cell for a new line on
either side. For example, `日本語\nにほんご,Japanese\nlanguage` makes one card with
two lines on each side. Use `\\` for a literal backslash (so `\\n` prints `\n`).
Standard quoted CSV cells with actual line breaks also work. The first line on
each side uses the base font size; later lines use the smaller detail size.

New imposition jobs balance signatures across the book. Use `--signature-policy pad-to-size` for fixed-size padded signatures or `short-final` for a smaller final signature. Balanced jobs also accept `--balance-last-signatures N` and `--minimum-signature-sheets N`.

Preflight requires an explicit finished-size choice when the source has no TrimBox. Manual press margins are non-printable sheet areas: artwork, bleed, and marks must fit inside them.

Explicit `.pjproj` saves embed imported sources and editable buffers by default. Automatic session restore retains paths and settings only. Reference-only project saves cannot restore unsaved buffers.

WASM compilation is maintained, but native path-based file workflows have not been replaced with browser storage APIs. Compilation is not browser I/O acceptance.

## Building from source

```bash
cargo build --release --locked
cargo run --release --bin print-junk-gui
cargo run --release --bin pdft -- --help
```

The PDF viewer and hi-resolution arXiv figure upgrade are enabled by default. For a lighter build:

```bash
cargo build --release --no-default-features --locked
```

See [INSTALL.md](INSTALL.md) for native dependencies and troubleshooting.

## Architecture

```text
crates/
  print-junk-cli      CLI (`pdft`)
  print-junk-gui      Desktop GUI plus WASM build
  pdf-async-runtime   Typed UI/worker job ownership
  pdf-geometry        Source snapshots, coordinates, bounded PDF checks
  pdf-impose          Planning, preflight, marks, and imposition rendering
  pdf-flashcards      Flashcard generation
  pdf-typeset         Typst authoring pipeline (desktop)
  pdf-import          Markdown/HTML, URL, and arXiv acquisition
  pdf-units           Paper, margin, and unit types
  pj-document         Shared authoring-source and asset primitives
  pj-project          Portable projects and migrations (desktop)
  pj-storage          Atomic files and staged multi-output promotion
```

## License

MIT
