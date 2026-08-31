# 📄 Print Junk

Collection of PDF processing and generation tools built with Rust.

## ✨ Features

- 🔍 **PDF Viewer** — Page navigation with caching and prefetch
- 🃏 **Flashcard Generator** — Create printable flashcard PDFs from CSV
- 📐 **PDF Imposition** — Signature, perfect, spiral, and case binding with folio/quarto/octavo arrangements, printer's marks, and more
- 📝 **Typesetting & Import** — _🧪 Experimental, desktop only._ Import Markdown, HTML/XHTML, EPUB 2/3, URLs, or arXiv papers. Retypeset semantic content with Typst or retain publisher HTML/CSS styling; fixed-layout comic pages are fitted to the selected trim without cropping. Chapter starts can continue, advance, or target recto/verso.

## 📦 Installation

Download the latest release for your platform from the [Releases page](https://github.com/AberrantWolf/print-junk/releases).

Both binaries are self-contained — PDF rendering is pure Rust, nothing extra to keep alongside them.

| Platform | Prerequisites |
|----------|---------------|
| 🍎 **macOS** | None. If Gatekeeper blocks the app, right-click → "Open" or run `xattr -cr print-junk-gui` |
| 🪟 **Windows** | [Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist) (likely already installed) |
| 🐧 **Linux** | A few system libraries (GUI only) — see [INSTALL.md](INSTALL.md) for package names |

## 🚀 Quick Start

```bash
# GUI
./print-junk-gui

# CLI help
./pdft --help

# Impose a PDF for signature binding
./pdft impose -i input.pdf -o output.pdf --binding saddle-stitch --arrangement folio --sheets-per-signature 4

# Generate flashcards from CSV
./pdft flashcards -i cards.csv -o output.pdf --rows 2 --columns 3

# 🧪 Experimental: typeset an arXiv paper to PDF, then impose it as a booklet
./pdft import 2310.12345 -o paper.pdf
./pdft impose -i paper.pdf -o booklet.pdf --binding saddle-stitch --arrangement folio

# Preserve an EPUB's publisher styling (the default for EPUB input)
./pdft import book.epub -o book.pdf --style publisher
```

New imposition jobs balance signatures across the book. Use `--signature-policy
pad-to-size` for fixed-size padded signatures, or `short-final` for a smaller
last signature. Balanced jobs also accept `--balance-last-signatures N` and
`--minimum-signature-sheets N`. Preflight requires an explicit finished-size
choice when the source has no TrimBox. Manual press margins are non-printable
areas: artwork, bleed and marks must fit inside them.

Explicit `.pjproj` saves embed imported sources and editable buffers by default;
automatic session restore retains paths/settings only. Reference-only project
saves cannot restore unsaved buffers. Publisher layout remains experimental:
specific presentation fallbacks require approval, and the current backend has
known content-completeness failures under evaluation. See the
[repair status](docs/production-repair-status.md) and
[renderer comparison](docs/renderer-evaluation.md); the repair is not yet complete.

WASM compilation is maintained, but native path-based file workflows have not
been replaced with browser storage APIs. Compilation is not browser I/O acceptance.

<details>
<summary>🔨 Building from source</summary>

```bash
# Build everything — PDF rendering is pure Rust (junk-libs-platen), nothing to download
cargo build --release --locked

# Run
cargo run --release --bin print-junk-gui
cargo run --release --bin pdft -- --help
```

The PDF viewer and the hi-res arXiv figure upgrade are on by default. For a lighter
binary without them (the Typesetting/Import mode still works, just without
print-resolution figures):

```bash
cargo build --release --no-default-features --locked
```

**Linux** needs a few development headers for the GUI (X11, OpenGL, GTK):

```bash
# Debian/Ubuntu
sudo apt install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxkbcommon-dev libgl1-mesa-dev libgtk-3-dev libatk1.0-dev
```

See [INSTALL.md](INSTALL.md) for other distributions and troubleshooting.

</details>

<details>
<summary>📋 Releasing a new version</summary>

1. Update the version in `Cargo.toml` → `[workspace.package]`
2. Commit and push to main
3. Tag and push:
   ```bash
   git tag v0.2.0
   git push origin v0.2.0
   ```
4. The [Release workflow](.github/workflows/release.yml) automatically builds for Linux (x86_64), macOS (x86_64 + ARM), and Windows (x86_64), then creates a GitHub Release with all archives attached.

</details>

## 🏗️ Architecture

```
print-junk/
├── crates/
│   ├── 🖥️ print-junk-cli      CLI (binary: pdft)
│   ├── 🪟 print-junk-gui      Desktop GUI (egui) + WASM web
│   ├── 📚 pj-document         Shared publication model, assets, diagnostics
│   ├── 📦 pj-project          Desktop project snapshots, migrations and portable archives
│   ├── 💾 pj-storage          Atomic writes and staged multi-output publication
│   ├── 📐 pdf-geometry        Immutable PDF sources, coordinates and bounded text-map checks
│   ├── 🌐 pj-html             Semantic HTML + offline publisher layout boundary
│   ├── 📦 pj-epub             Safe EPUB 2/3 package and fixed-layout importer
│   ├── 📐 pdf-impose          Imposition library
│   ├── 🃏 pdf-flashcards      Flashcard generation from CSV
│   ├── 📝 pdf-typeset         Publication orchestration → PDF (desktop)
│   ├── 📥 pdf-import          Fetch arXiv / URL / HTML documents + assets
│   ├── 📏 pdf-units           Paper sizes, margins, mm/pt conversions
│   └── ⚡ pdf-async-runtime   Async command/update channels
```

## 📄 License

MIT
