#!/bin/sh
# Tidyfold installer for Linux and macOS. No root needed.
#
#   curl -fsSL https://tidyfold.pages.dev/install.sh | sh
#
# Downloads the latest release for your system from GitHub, checks its SHA-256 against the
# release's SHA256SUMS, then installs:
#   Linux: ~/.local/bin/tidyfold, plus an app menu entry and icon (another folder: TIDYFOLD_DIR=/some/dir)
#   macOS: /Applications/Tidyfold.app (or ~/Applications when /Applications isn't writable)
# Only the Movies part, as an app of its own (tidyfold-movies):
#   curl -fsSL https://tidyfold.pages.dev/install.sh | sh -s -- --movies
# Run it again to update. To remove it:  curl -fsSL https://tidyfold.pages.dev/install.sh | sh -s -- --uninstall
set -eu

REPO="saikatnjm/tidyfold"
URL="${TIDYFOLD_URL:-https://github.com/$REPO/releases/latest/download}"   # or one release: .../releases/download/v0.2.0
UNINSTALL=0
PROG="${TIDYFOLD_APP:-tidyfold}"
for a in "$@"; do
  case "$a" in
    --uninstall) UNINSTALL=1 ;;
    --movies) PROG=tidyfold-movies ;;
  esac
done
case "$PROG" in
  tidyfold-movies)
    NAME="Tidyfold Movies"; FILE=Tidyfold-Movies; PAGE=https://tidyfold.pages.dev/movies ;;
  *)
    PROG=tidyfold; NAME=Tidyfold; FILE=Tidyfold; PAGE=https://tidyfold.pages.dev/install ;;
esac

say() { printf '\033[32m>\033[0m %s\n' "$*"; }
die() { printf '\033[31mx %s\033[0m\n' "$*" >&2; exit 1; }

OS=$(uname -s)
case "$OS-$(uname -m)" in
  Linux-x86_64|Linux-amd64) ASSET=$FILE-linux-x86_64.tar.gz ;;
  Darwin-arm64)             ASSET=$FILE-macos-aarch64.app.tar.gz ;;
  Darwin-x86_64)            ASSET=$FILE-macos-x64.app.tar.gz ;;
  Linux-*) die "No ready-made $NAME for Linux on $(uname -m) yet. Build it from source: https://github.com/$REPO#build" ;;
  *) die "No ready-made $NAME for $OS $(uname -m). On Windows, see $PAGE" ;;
esac

BIN_DIR="${TIDYFOLD_DIR:-$HOME/.local/bin}"
case "$BIN_DIR" in /*) ;; *) BIN_DIR="$PWD/$BIN_DIR" ;; esac
SHARE="${XDG_DATA_HOME:-$HOME/.local/share}"
DESKTOP_FILE="$SHARE/applications/$PROG.desktop"
ICON_FILE="$SHARE/icons/hicolor/256x256/apps/$PROG.png"
if [ -w /Applications ]; then APPS=/Applications; else APPS="$HOME/Applications"; fi

if [ "$UNINSTALL" = 1 ]; then
  if [ "$OS" = Darwin ]; then
    rm -rf "/Applications/$NAME.app" "$HOME/Applications/$NAME.app"
  else
    rm -f "$BIN_DIR/$PROG" "$DESKTOP_FILE" "$ICON_FILE"
  fi
  say "$NAME removed. Your files and settings were not touched."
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
  [ -d "$TMP/x/$NAME.app" ] || die "The download has no $NAME.app inside."
  mkdir -p "$APPS"
  rm -rf "$APPS/$NAME.app.new"
  cp -R "$TMP/x/$NAME.app" "$APPS/$NAME.app.new"
  rm -rf "$APPS/$NAME.app"
  mv "$APPS/$NAME.app.new" "$APPS/$NAME.app"
  say "Installed $APPS/$NAME.app"
  printf '\n  Open it from Launchpad or Spotlight ("%s"), or run:  open "%s/%s.app"\n' "$NAME" "$APPS" "$NAME"
else
  [ -f "$TMP/x/$PROG" ] || die "The download has no $PROG program inside."
  chmod 755 "$TMP/x/$PROG"
  VER=$("$TMP/x/$PROG" --version 2>/dev/null) || die "The downloaded app can't run on this system. Build it from source: https://github.com/$REPO#build"
  mkdir -p "$BIN_DIR" "$(dirname "$DESKTOP_FILE")" "$(dirname "$ICON_FILE")"
  # copy, then rename over the old one: safe even while it is open
  cp "$TMP/x/$PROG" "$BIN_DIR/.$PROG.new" || { rm -f "$BIN_DIR/.$PROG.new"; die "Couldn't write to $BIN_DIR (disk full, or no permission?). Nothing was changed."; }
  mv -f "$BIN_DIR/.$PROG.new" "$BIN_DIR/$PROG" || die "Couldn't replace $BIN_DIR/$PROG."
  if [ -f "$TMP/x/$PROG.png" ]; then cp "$TMP/x/$PROG.png" "$ICON_FILE" || true; fi
  # GNOME keeps its list of icons until this folder's own date changes. Without this the dock and
  # the app menu show a plain gear until the next login.
  touch "$SHARE/icons/hicolor" 2>/dev/null || true
  # No MimeType for the films app: an entry in the home folder would quietly become the player for
  # every video. "Open with" still offers it.
  if [ "$PROG" = tidyfold-movies ]; then
    ABOUT="GenericName=Video Player
Comment=Your films, from this computer and your servers
Categories=AudioVideo;Video;Player;
Keywords=films;movies;series;video;player;ftp;media server;subtitles;"
  else
    ABOUT="GenericName=File Manager
Comment=Your files, tidy and findable
Categories=System;FileTools;FileManager;Utility;
Keywords=files;folders;file manager;explorer;clean;free up space;duplicates;storage;disk;
MimeType=inode/directory;"
  fi
  cat > "$DESKTOP_FILE" <<EOF
[Desktop Entry]
Type=Application
Name=$NAME
$ABOUT
Exec="$BIN_DIR/$PROG" %F
Icon=$PROG
Terminal=false
StartupWMClass=$PROG
EOF
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$(dirname "$DESKTOP_FILE")" >/dev/null 2>&1 || true
  say "Installed $BIN_DIR/$PROG ($VER)"
  case ":$PATH:" in *":$BIN_DIR:"*) ;; *) say "To start it from a terminal, add it to your PATH:  export PATH=\"$BIN_DIR:\$PATH\"" ;; esac
  printf '\n  Open "%s" from your app menu, or run:  %s\n' "$NAME" "$PROG"
  if [ "$PROG" = tidyfold-movies ] && command -v ldconfig >/dev/null 2>&1 && ! ldconfig -p 2>/dev/null | grep -q libmpv; then
    printf '  To play videos it needs the mpv library. The app shows the command for your system.\n'
  fi
fi
