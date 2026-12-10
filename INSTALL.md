# Installation Guide

## From a Release

Download either the **full Print Junk Suite** (`Print-Junk-Suite-vX.Y.Z-...`) or any **individual tool** (`pj-impose`, `pj-typeset`, `pj-cards`) from the [Releases page](https://github.com/AberrantWolf/print-junk/releases).

Every binary is **dual-mode (`CLI + GUI`)**:
- Double-clicking an app (or running `pj-impose` / `pj-impose book.pdf` in a terminal with no flags) opens the interactive **Pressroom GUI**.
- Passing CLI flags (`-o`, `--help`, `calibrate`, etc.) or Unix pipes (`pj-typeset doc.md | pj-impose > out.pdf`) runs pure headless CLI without opening a window.

| Platform | Suite Archive | Individual Tool Archives |
|---|---|---|
| macOS Apple Silicon | `Print-Junk-Suite-vX.Y.Z-macos-arm64.zip` | `pj-impose-...zip`, `pj-typeset-...zip`, `pj-cards-...zip` |
| macOS Intel | `Print-Junk-Suite-vX.Y.Z-macos-x64.zip` | `pj-impose-...zip`, `pj-typeset-...zip`, `pj-cards-...zip` |
| Linux x64 | `Print-Junk-Suite-vX.Y.Z-linux-x64.tar.gz` | `pj-impose-...tar.gz`, `pj-typeset-...tar.gz`, `pj-cards-...tar.gz` |
| Windows x64 | `Print-Junk-Suite-vX.Y.Z-windows-x64.zip` | `pj-impose-...zip`, `pj-typeset-...zip`, `pj-cards-...zip` |

### macOS CLI Symlinks

After dragging **Print Junk Impose.app**, **Print Junk Typeset.app**, and/or **Print Junk Cards.app** into `/Applications`, open any of them and choose **`File ▾ → Install Command Line Tools…`** to symlink `pj-impose`, `pj-typeset`, and `pj-cards` into `~/.local/bin` for terminal use.

If an unsigned build is blocked by Gatekeeper, right-click the `.app` and select **Open**, or run:

```bash
xattr -cr "/Applications/Print Junk Impose.app"
```

### Windows Console Piping (`.com` + `.exe`)

Each Windows archive includes both `<tool>.exe` (GUI subsystem, so double-clicking in Explorer never flashes a black console window) and a tiny `<tool>.com` pass-through shim in the same folder. Add the folder to your `PATH`; PowerShell and `cmd.exe` automatically resolve `.com` first for terminal commands and pipes.

Install the [Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist) if not already installed.

### Linux Runtime Dependencies

```bash
# Debian/Ubuntu
sudo apt install libxcb-render0 libxcb-shape0 libxcb-xfixes0 libxkbcommon0 libgl1 libgtk-3-0

# Fedora
sudo dnf install libxcb libxkbcommon mesa-libGL gtk3

# Arch
sudo pacman -S libxcb libxkbcommon mesa gtk3
```

## Ebook Input

Print Junk accepts PDF as the ebook-to-print handoff and does not open EPUB files directly. Install [Calibre](https://calibre-ebook.com/download) to export a single-page PDF at your intended finished trim size, inspect it, then open that PDF in `pj-impose`.

## Building from Source

```bash
# Build all 3 dual-mode executables (CLI + GUI)
cargo build --release --locked

# Build just one tool (e.g. offline imposition without Typst)
cargo build --release --locked -p pj-impose

# Build pure headless CLI binaries without GUI/viewer dependencies
cargo build --release --no-default-features --locked
```

Linux GUI development headers:

```bash
sudo apt install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxkbcommon-dev libgl1-mesa-dev libgtk-3-dev libatk1.0-dev
```
