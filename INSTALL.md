# Installation Guide

## From a release

Download the GUI or CLI from the [Releases page](https://github.com/AberrantWolf/print-junk/releases).

### GUI

| Platform | Download | Install |
|---|---|---|
| macOS Apple Silicon | `Print-Junk-vX.Y.Z-macos-arm64.zip` | Unzip and drag **Print Junk.app** to Applications. |
| macOS Intel | `Print-Junk-vX.Y.Z-macos-x64.zip` | Unzip and drag **Print Junk.app** to Applications. |
| Linux x64 | `Print-Junk-vX.Y.Z-linux-x64.AppImage` | `chmod +x` the file, then run it. |
| Windows x64 | `Print-Junk-vX.Y.Z-windows-x64.zip` | Unzip and run `print-junk-gui.exe`. |

### CLI

| Platform | Download |
|---|---|
| macOS Apple Silicon | `pdft-vX.Y.Z-macos-arm64.tar.gz` |
| macOS Intel | `pdft-vX.Y.Z-macos-x64.tar.gz` |
| Linux x64 | `pdft-vX.Y.Z-linux-x64.tar.gz` |
| Windows x64 | `pdft-vX.Y.Z-windows-x64.zip` |

Extract `pdft` somewhere on your `PATH`. It has no bundled Python or publisher-renderer runtime.

## Ebook input

Print Junk accepts PDF as the ebook-to-print handoff. It does not open EPUB files.

Install [Calibre](https://calibre-ebook.com/download) separately if you need to convert an ebook. Export a single-page PDF at the intended finished size, inspect it, then open that PDF in Print Junk's Imposition mode. Do not pre-impose spreads or add printer marks in Calibre.

## Platform notes

### macOS Gatekeeper

If the unsigned app is blocked, right-click the app and select **Open**, or run:

```bash
xattr -cr "Print Junk.app"
```

### Linux runtime dependencies

The AppImage bundles its dependencies. A directly installed binary may need:

```bash
# Debian/Ubuntu
sudo apt install libxcb-render0 libxcb-shape0 libxcb-xfixes0 libxkbcommon0 libgl1 libgtk-3-0

# Fedora
sudo dnf install libxcb libxkbcommon mesa-libGL gtk3

# Arch
sudo pacman -S libxcb libxkbcommon mesa gtk3
```

### Windows

Install the [Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist) if it is not already present.

## From source

Supported release targets are macOS Intel/Apple Silicon, Linux x64, and Windows x64.

```bash
cargo build --release --locked
```

To build without the PDF viewer:

```bash
cargo build --release --no-default-features --locked
```

Linux GUI development headers:

```bash
# Debian/Ubuntu
sudo apt install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxkbcommon-dev libgl1-mesa-dev libgtk-3-dev libatk1.0-dev
```

## Troubleshooting

When reporting a problem, include the operating system, architecture (`uname -m` where available), the complete error, and whether the input is an authored source or a finished PDF.
