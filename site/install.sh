#!/bin/sh
# Tidyfold installer for Linux and macOS. No root needed.
#
#   curl -fsSL https://tidyfold.pages.dev/install.sh | sh
#
# Downloads the latest release for your system from GitHub, checks its SHA-256 against the
# release's SHA256SUMS, then installs:
#   Linux: ~/.local/bin/tidyfold, plus an app menu entry and icon (another folder: TIDYFOLD_DIR=/some/dir)
#   macOS: /Applications/Tidyfold.app (or ~/Applications when /Applications isn't writable)
# Run it again to update. To remove it:  curl -fsSL https://tidyfold.pages.dev/install.sh | sh -s -- --uninstall
set -eu

REPO="saikatnjm/tidyfold"
URL="${TIDYFOLD_URL:-https://github.com/$REPO/releases/latest/download}"   # or one release: .../releases/download/v0.2.0
UNINSTALL=0
for a in "$@"; do [ "$a" = "--uninstall" ] && UNINSTALL=1; done

say() { printf '\033[32m>\033[0m %s\n' "$*"; }
die() { printf '\033[31mx %s\033[0m\n' "$*" >&2; exit 1; }

OS=$(uname -s)
case "$OS-$(uname -m)" in
  Linux-x86_64|Linux-amd64) ASSET=Tidyfold-linux-x86_64.tar.gz ;;
  Darwin-arm64)             ASSET=Tidyfold-macos-aarch64.app.tar.gz ;;
  Darwin-x86_64)            ASSET=Tidyfold-macos-x64.app.tar.gz ;;
  Linux-*) die "No ready-made Tidyfold for Linux on $(uname -m) yet. Build it from source: https://github.com/$REPO#build" ;;
  *) die "No ready-made Tidyfold for $OS $(uname -m). On Windows, in PowerShell: irm https://tidyfold.pages.dev/install.ps1 | iex" ;;
esac

BIN_DIR="${TIDYFOLD_DIR:-$HOME/.local/bin}"
case "$BIN_DIR" in /*) ;; *) BIN_DIR="$PWD/$BIN_DIR" ;; esac
SHARE="${XDG_DATA_HOME:-$HOME/.local/share}"
DESKTOP_FILE="$SHARE/applications/tidyfold.desktop"
ICON_FILE="$SHARE/icons/hicolor/256x256/apps/tidyfold.png"
if [ -w /Applications ]; then APPS=/Applications; else APPS="$HOME/Applications"; fi

if [ "$UNINSTALL" = 1 ]; then
  if [ "$OS" = Darwin ]; then
    rm -rf "/Applications/Tidyfold.app" "$HOME/Applications/Tidyfold.app"
  else
    rm -f "$BIN_DIR/tidyfold" "$DESKTOP_FILE" "$ICON_FILE"
  fi
  say "Tidyfold removed. Your files and settings were not touched."
  exit 0
fi

if command -v curl >/dev/null 2>&1; then get() { curl -fsSL "$1" -o "$2"; }
elif command -v wget >/dev/null 2>&1; then get() { wget -qO "$2" "$1"; }
else die "Needs curl or wget."; fi

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

say "Downloading $ASSET"
get "$URL/$ASSET" "$TMP/$ASSET" || die "Download failed. Check your internet connection. All releases: https://github.com/$REPO/releases"

# Never install a file we couldn't check.
get "$URL/SHA256SUMS" "$TMP/SHA256SUMS" 2>/dev/null || die "Couldn't download SHA256SUMS to check the file. Nothing was installed."
want=$(grep " \*\{0,1\}$ASSET\$" "$TMP/SHA256SUMS" | cut -d' ' -f1)
if command -v sha256sum >/dev/null 2>&1; then have=$(sha256sum "$TMP/$ASSET" | cut -d' ' -f1)
else have=$(shasum -a 256 "$TMP/$ASSET" | cut -d' ' -f1); fi
[ -n "$want" ] && [ "$want" = "$have" ] || die "Checksum mismatch: the download is damaged or was changed. Nothing was installed."
say "Checksum OK"

mkdir -p "$TMP/x"
tar -xzf "$TMP/$ASSET" -C "$TMP/x" || die "The download couldn't be unpacked."

if [ "$OS" = Darwin ]; then
  [ -d "$TMP/x/Tidyfold.app" ] || die "The download has no Tidyfold.app inside."
  mkdir -p "$APPS"
  rm -rf "$APPS/Tidyfold.app.new"
  cp -R "$TMP/x/Tidyfold.app" "$APPS/Tidyfold.app.new"
  rm -rf "$APPS/Tidyfold.app"
  mv "$APPS/Tidyfold.app.new" "$APPS/Tidyfold.app"
  say "Installed $APPS/Tidyfold.app"
  printf '\n  Open it from Launchpad or Spotlight ("Tidyfold"), or run:  open "%s/Tidyfold.app"\n' "$APPS"
else
  [ -f "$TMP/x/tidyfold" ] || die "The download has no tidyfold program inside."
  chmod 755 "$TMP/x/tidyfold"
  VER=$("$TMP/x/tidyfold" --version 2>/dev/null) || die "The downloaded app can't run on this system. Build it from source: https://github.com/$REPO#build"
  mkdir -p "$BIN_DIR" "$(dirname "$DESKTOP_FILE")" "$(dirname "$ICON_FILE")"
  # copy, then rename over the old one: safe even while Tidyfold is open
  cp "$TMP/x/tidyfold" "$BIN_DIR/.tidyfold.new" || { rm -f "$BIN_DIR/.tidyfold.new"; die "Couldn't write to $BIN_DIR (disk full, or no permission?). Nothing was changed."; }
  mv -f "$BIN_DIR/.tidyfold.new" "$BIN_DIR/tidyfold" || die "Couldn't replace $BIN_DIR/tidyfold."
  if [ -f "$TMP/x/tidyfold.png" ]; then cp "$TMP/x/tidyfold.png" "$ICON_FILE" || true; fi
  cat > "$DESKTOP_FILE" <<EOF
[Desktop Entry]
Type=Application
Name=Tidyfold
GenericName=File Manager
Comment=Your files, tidy and findable
Exec="$BIN_DIR/tidyfold" %U
Icon=tidyfold
Terminal=false
Categories=System;FileTools;FileManager;Utility;
Keywords=files;folders;file manager;explorer;clean;free up space;duplicates;storage;disk;
MimeType=inode/directory;
StartupWMClass=tidyfold
EOF
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$(dirname "$DESKTOP_FILE")" >/dev/null 2>&1 || true
  say "Installed $BIN_DIR/tidyfold ($VER)"
  case ":$PATH:" in *":$BIN_DIR:"*) ;; *) say "To start it from a terminal, add it to your PATH:  export PATH=\"$BIN_DIR:\$PATH\"" ;; esac
  printf '\n  Open "Tidyfold" from your app menu, or run:  tidyfold\n'
fi
