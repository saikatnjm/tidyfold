# Tidyfold

[![Listed on Rustyard](https://rustyard.store/badge.svg)](https://rustyard.store/apps/tidyfold/)

**Your files, tidy and findable.** A small, native file manager for Linux, Windows and macOS
with a built-in **Clean** screen: free up space, find duplicate files and large files, and clear
out old downloads and screenshots, safely.

An open-source file explorer alternative and a gentle, free CCleaner-style cleaner in one app.
Built in Rust and drawn natively with [egui](https://github.com/emilk/egui): no Electron, no
WebView, no account, nothing uploaded.

> Tidyfold is an independent open-source project. It's inspired by the *ideas* of phone file apps
> such as Files by Google, and is not affiliated with or endorsed by Google.

## Download

Free, about 11 MB. These links always give you the newest version:

| System | File |
| --- | --- |
| Windows 10/11 (64-bit) | [Tidyfold-windows-x64.exe](https://github.com/saikatnjm/tidyfold/releases/latest/download/Tidyfold-windows-x64.exe) (portable: just run it) |
| Mac with Apple Silicon (M1 and newer) | [Tidyfold-macos-aarch64.dmg](https://github.com/saikatnjm/tidyfold/releases/latest/download/Tidyfold-macos-aarch64.dmg) |
| Mac with Intel | [Tidyfold-macos-x64.dmg](https://github.com/saikatnjm/tidyfold/releases/latest/download/Tidyfold-macos-x64.dmg) |
| Ubuntu, Debian, Mint, Pop!_OS | [Tidyfold-linux-x86_64.deb](https://github.com/saikatnjm/tidyfold/releases/latest/download/Tidyfold-linux-x86_64.deb) |
| Any Linux (x86_64) | [Tidyfold-linux-x86_64.tar.gz](https://github.com/saikatnjm/tidyfold/releases/latest/download/Tidyfold-linux-x86_64.tar.gz) |

Or install from a terminal, in one line (run it again to update):

```bash
curl -fsSL https://tidyfold.pages.dev/install.sh | sh
```

```powershell
irm https://tidyfold.pages.dev/install.ps1 | iex
```

Step-by-step help for each system, including the first-run warnings on Windows and macOS (the
app isn't code-signed yet): [tidyfold.pages.dev/install](https://tidyfold.pages.dev/install).

**Updates:** when a new version is out, Tidyfold shows **Update now** at the top of the window.
It downloads the new version, checks it against the release's SHA256SUMS, installs it, and offers
to restart. It looks once a day by asking GitHub for the latest version number; it sends nothing
about your files, and you can turn it off in Settings.

## What it does today

- **Browse your folders** in a grid or a list. Sort by name, date, size or type, show hidden
  files, click the path to jump up, or press Ctrl+L to type one.
- **Browse by category:** Recent (the last two weeks), Images, Screenshots, Videos, Audio,
  Documents, Downloads, and Installers & archives, gathered from your whole home folder, each
  with its total size.
- **Apps:** every installed app, biggest first, with its real size (system packages, Flatpak,
  Snap; .app bundles on macOS; installed programs on Windows). Open one, or see how to remove it.
- **Drag and drop** files onto a folder or a sidebar place to move them (hold Ctrl to copy).
  Copies run in the background with a progress bar and a Stop button.
- **Right-click extras:** Open with (the apps that handle that file), Copy path, Open
  terminal here, and Rename for many files at once (replace text, or number them, with a
  preview; nothing is ever overwritten).
- **See where space goes:** folder sizes in every folder, how full each drive is in the
  sidebar, and a storage bar on the Clean screen showing what cleaning would free.
- **Favorites:** right-click any folder, "Add to sidebar". Grid or list, sort order, hidden
  files and the details panel are remembered between runs, in a plain text settings file.
- **Type to jump:** start typing a name in any list to select the first match.
- **Instant search:** filter the folder you're in, or search every file at once ("Everywhere"),
  as fast as you type. Type several words in any order (`tax 2025 pdf`); best matches come first.
  Filters: `ext:pdf`, `kind:video`, `size:>100mb`, `modified:<7d`, `modified:2025`, `*.iso`, and a
  folder part (`work/ invoice`).
- **See before you open.** A preview and details panel shows pictures, the start of any text
  or code file (READMEs, logs, configs, whatever the extension), and what's inside a folder.
  It also shows size in bytes, picture dimensions, modified, created and last-opened dates,
  permissions (`rwxr-xr-x`), where a link points, and the full path, ready to copy.
- **Picture thumbnails** in the grid and list, made in the background (on Linux it reuses the
  thumbnails your system already made, so they appear instantly).
- **Preview everywhere:** in folders, categories, search results and the Clean screen, click a
  file to see it in the side panel, and press ↑ ↓ to move through the list.
- **Quick Look:** press Space for a big preview, ← → to flip through files, and Esc to close.
- **Copy, cut, paste, rename, new folder, properties**, with the keyboard shortcuts you know.
- **Delete goes to the Trash, always, with Undo.** Tidyfold uses your system's own Trash (the
  freedesktop Trash on Linux, the Trash on macOS, the Recycle Bin on Windows), so you can also
  restore files from your usual file manager. On Linux, **Trash** in the sidebar lists what's
  there, with Restore and Delete forever (always asked first); elsewhere it opens the system's own.
- **Clean:** what's taking up space, in lists you review with checkboxes:
  - **Duplicate files**, checked byte for byte. One copy is always kept: Tidyfold guesses the
    original (a plain name over "copy" or "(1)", Pictures over Downloads, then the oldest), and
    "Keep this" picks another.
  - **Large files** over 100 MB.
  - **Old downloads** untouched for 90 days.
  - **Old screenshots** older than 30 days.
  - **Empty folders** with nothing inside, untouched for 30 days (never your top-level
    folders like Desktop or Documents).
  - **App caches** that apps make again by themselves, each with what it is.
  - **Leftover installers** of apps you already have, and **broken shortcuts**.

  Only the extra copies of exact duplicates are ticked for you. Everything else is your choice,
  and it all goes to the Trash with Undo. Clean leaves alone what you can't delete and the
  duplicates inside code projects and app data.
- **What's taking up space:** a map of a drive, folder by folder, from the Clean screen.
- **Tabs, a command palette** (Ctrl+K), and **zip and tar**: compress and extract from the menu.
- **Photos** (optional, off until you turn it on in Settings): your photos by the month they were
  taken, a viewer with fixes that never touch the original, slideshows, and look-alikes.
- **Movies** (optional, off until you turn it on in Settings): plays videos from this computer and
  from FTP or web media servers you add. All their films and series become one searchable list with
  posters, and if one copy won't play, the next one does. It loads up to 250 MB ahead, sorts by
  Recently added, keeps a Watch later list, your own playlists, Watched and Continue watching,
  suggests films by genre, shows IMDb ratings without a key, and finds Bangla and English subtitles.
  Every copy says its quality and size. The player shows what a film is about and has a sleep timer,
  a repeat for one part, and picture and tone controls. Needs your system's `libmpv`.
  Only want this part? **Tidyfold Movies** is the same screen as a small app of its own
  (`cargo run --bin tidyfold-movies`, page: `site/movies.html`).
- **Works with AI apps** (off until you turn it on in Settings, AI): Claude or any app that speaks MCP
  can search and suggest. Changes need your permission, an hour at a time, and each can be undone.
- **Safe folder:** a place in the sidebar for private files, encrypted on your computer
  (XChaCha20-Poly1305, with your password stretched by Argon2id). Right-click a file and choose
  **Move to Safe folder**; its name is encrypted too. Pictures and text preview without a
  decrypted copy on disk. It locks after 5 minutes without use. **Nobody can reset a forgotten
  password**: you get a recovery key once, so keep it. It can't erase traces an SSD or a backup
  kept of the original, and it hasn't had an outside security review yet. To lock whole apps
  behind a PIN, see [Lockdot](https://saikatnjm.github.io/Lockdot/), a separate free app.
- **Settings** (the sliders button, or Ctrl+,): theme (System, Light, Dark), palette
  (Blue, Ubuntu, FolderFox, Moss), text size, animations, start in Home or the last folder,
  grid or list, thumbnails, preview panel, hidden
  files, what Clean counts as large or old, and update checks. All kept in a plain text file you
  can open from there.
- **Default apps:** choose in Settings which app opens videos, folders, pictures, music, PDF and text on
  this computer (Linux; Windows and macOS keep that to their own settings).
- **Names in any script:** Bangla, Hindi, Chinese, Arabic and more are drawn with your system's
  own fonts, borrowed only when a name needs them.

## Coming next

**Optional built-in AI** ("find my tax PDFs from
last year", "tidy my Downloads") with your own model. See [PLAN.md](PLAN.md) for the roadmap.

## Light on purpose

The bottom-right corner shows it live: **Native Rust 99 MB · 0.3 s**, for example, is Tidyfold's own memory
use and how fast it started. Click it for "Under the hood": memory, CPU, start-up, app size and
processes, next to a typical Electron app.

| | Budget |
| --- | --- |
| Download | under ~15 MB |
| Start | under 1 second |
| CPU when idle | about 0% (no polling) |

## Keyboard

| Keys | Does |
| --- | --- |
| Enter / double-click | Open |
| Space | Quick Look (← → to move, Esc to close) |
| Ctrl+I | Show or hide the preview and details panel |
| F9 or Ctrl+B | Show or hide the sidebar (drag its edge to resize it) |
| Ctrl+C, Ctrl+X, Ctrl+V | Copy, cut, paste |
| Delete | Move to Trash |
| Ctrl+Z | Undo: Trash, rename, move, paste, new folder |
| F2 | Rename |
| Ctrl+Shift+N | New folder |
| Alt+Enter | Properties |
| Ctrl+F / Ctrl+L | Search / type a path |
| Ctrl+H | Show hidden files |
| Alt+← → ↑, Backspace | Back, forward, up |
| F5 | Refresh |
| F1 | About (version, GitHub, support) |
| Ctrl+, | Settings |
| Shift+↑ ↓, Home, End | Grow the selection, jump to the first or last |
| Ctrl+1 / Ctrl+2 | Grid / list |
| Ctrl+Shift+C | Copy the path |
| Ctrl+N | New window |
| Ctrl+T / Ctrl+W / Ctrl+Tab | New tab, close it, next tab |
| Ctrl+K | Command palette |
| Quick Look: scroll, + − 0, double-click | Zoom a picture, back to fit, actual size |
| Drag on empty space | Select with a box (Ctrl adds) |

## Build

```bash
cargo build --release
```

On Linux you may need `libxkbcommon-dev libwayland-dev libgl1-mesa-dev`.

## Credits

Movies asks these only when you press their button or turn them on:

- Ratings: Information courtesy of IMDb (https://www.imdb.com). Used with permission.
- Film stories: [Wikipedia](https://en.wikipedia.org), CC BY-SA. Directors and actors: Wikidata.
- Genres and Rotten Tomatoes scores: [Wikidata](https://www.wikidata.org), CC0.
- Subtitles: [SubSource](https://subsource.net) and [BanglaSubtitle](https://banglasubtitle.com);
  with your own key, [OpenSubtitles](https://www.opensubtitles.com).
- Posters and stories, with your own key: [OMDb](https://www.omdbapi.com), CC BY-NC 4.0.

## License

MIT. See [LICENSE](LICENSE).
