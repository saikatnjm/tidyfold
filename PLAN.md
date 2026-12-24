# Tidyfold plan

**Your files, tidy and findable.** A small, native file manager for Linux, Windows and macOS
with a built-in Clean screen. Inspired by the *ideas* of phone file apps such as Files by Google
(browse by category, one-tap clean-up suggestions, fast search), rebuilt for the desktop. It
borrows no name, branding, icons or look from any of them.

> Tidyfold is an independent open-source project, not affiliated with or endorsed by Google.

## Why it should exist

### What phone file apps got right

Files by Google (5 billion+ installs on Android) made file management something casual users
actually do:

- **Browse by category** instead of by folder: Images, Videos, Audio, Documents, Downloads, Apps.
- **Clean suggestions** with a size on each card: junk and cache, duplicates, large files, old
  screenshots, memes, downloaded files, unused apps, with a single "Free up X" total.
- **Fast search** across every file, with filters.
- **Safe folder**: a PIN-locked, encrypted folder.
- **Offline share** to nearby devices without the internet.
- **Built-in viewers** for images, video, audio and PDFs.
- **Trash**: deleted files are kept for 30 days.

### What people search for on the desktop

Free autocomplete and Q&A data (a proxy, not exact search volume; see
[docs/research/search-demand.md](docs/research/search-demand.md)) puts the demand in this order:

1. **Getting space back**: "what is taking up space on my pc", "free up space windows 11",
   "storage cleaner mac". Ask Ubuntu's "free up disk space" question has about 764k views.
2. **Duplicates**: "duplicate file finder windows 11 / mac / free / linux" (Ask Ubuntu's
   thread has about 181k views). Linux answers are mostly command-line tools.
3. **A better file explorer**: "file explorer alternative windows 11 open source".
4. **CCleaner alternatives** that are free, open source and don't delete the wrong things.
5. "files by google for pc / windows / laptop": real, if small, desktop intent.

The usual complaints: cleaners that delete files people wanted, dated UIs (BleachBit), and
duplicate finders that only work from a terminal.

### What exists in Rust today, and the gap

| Project | What it is | Why it isn't this |
| --- | --- | --- |
| Spacedrive (~40k ★) | File explorer with a Rust core | Tauri/React WebView UI; heavy; centred on syncing a "virtual filesystem" across devices |
| COSMIC Files | Native Rust (iced) file manager | Mostly Linux, tied to the COSMIC desktop; no categories or Clean screen |
| yazi (~44k ★), broot | Fast file managers | Terminal only |
| czkawka (~37k ★) | Duplicate and junk finder | Cleans only, no browsing; a power-user UI |
| dua-cli, ncdu-style tools | Disk usage | Terminal; show sizes, no suggestions |
| BleachBit, Stacer | Cleaners (not Rust) | Dated or unmaintained (Stacer's last commit was in 2023); no file browsing |

**The gap:** no native, lightweight app, on all three desktops, that combines everyday file
browsing, *browse by category*, and *Clean suggestions* that are safe by default (everything
goes to the system Trash, with Undo), with **AI built in** (plain-language search, "tidy my
Downloads" plans, junk explained) using the user's own model, and an MCP server so any AI app
can organise and clean files too. That's Tidyfold.

## Principles

- **Super lightweight.** Plain Rust and egui. No WebView, no Electron, no runtime. New
  dependencies need a strong reason, and pure-Rust code wins over a crate when it's small.
- **Safe by default.** Nothing is ever deleted for good: Delete and Clean both go to the system
  Trash (freedesktop Trash on Linux, `~/.Trash` on macOS, the Recycle Bin on Windows) with
  Undo. Clean pre-selects only the extra copies of exact duplicates, never "large" or "old"
  files.
- **Simple first, depth on demand.** A casual user sees folders, categories and one Clean
  button. Power users get keyboard shortcuts, a typed path bar (Ctrl+L), hidden files and,
  later, tabs, dual pane and batch rename.
- **Local only.** No account, no telemetry, nothing uploaded. The file index lives in memory.
- **One palette:** "paper & moss", light and dark following the system, with one moss
  accent (`#5f7a1f` light, `#a8c862` dark), distinct from the author's other projects.

## Weight budget (checked before every release)

| Measure | Budget |
| --- | --- |
| Binary (release, stripped) | under ~15 MB per platform |
| Start to usable window | under 1 second |
| Memory, idle | under ~80 MB with a 100k-file home folder indexed |
| CPU when idle | about 0%: no polling, no timers; repaints only on input or finished background work |
| Home index (100k files) | a few seconds, in the background, never blocking the window |

Background work is limited to the one home walk at start, hashing only when Clean is opened, and
Trash moves. Coming back to the window re-reads the current folder (an event, not a timer).

## Roadmap

Versions are targets, not promises. Safety first, then comfort, then the heavier extras.

### v0.1: the MVP (this version)

- Browse folders: grid and list views, sort by name, date, size or type (natural order:
  `file2` before `file10`), show hidden files, breadcrumbs plus a typed path (Ctrl+L), and back,
  forward and up.
- Sidebar: Home, the standard folders (localised `user-dirs.dirs` on Linux, Movies on macOS),
  the computer root and mounted drives; categories Images, Videos, Audio, Documents, Downloads,
  and Apps & archives, each with its total size.
- Search in the current folder or view, or "Everywhere" across the home index.
- **Preview and details panel** (Ctrl+I): pictures (JPEG, PNG, WebP, GIF, BMP, ICO, decoded in
  the background and shrunk to fit), the start of any file that reads as text (by content, not
  extension), and folder contents with a background size count. Details: kind, size in bytes,
  dimensions, modified, created and last-opened dates, permissions, link target, and a
  copyable full path. Plain Linux file managers show far less.
- **Quick Look** (Space): a large preview over the window, with ← → to step through files.
- Copy, cut, paste (across drives: copy, then the original goes to the Trash), rename (stem
  pre-selected), new folder, properties (size of folders counted in the background).
- Delete to the system Trash with Undo (Ctrl+Z and a button on the toast).
- **Clean**: duplicates (size, then a sample hash, then a full hash, then byte-for-byte),
  large files (over 100 MB), old downloads (90+ days), old screenshots (30+ days). Each is a
  list with checkboxes, a running total and "Move to Trash".
- Keyboard: Ctrl+C/X/V/Z/A/F/L/H, Delete, F2, Enter, Alt+Enter, F5, Alt+←/→/↑, Backspace.
- Tests for the core logic (Trash, file operations, sorting, the index, duplicates, Clean totals).

### v0.2: bring your own AI (built-in MCP server) and comfort

**Instant search, Anything-class.** v0.1 already searches every indexed name in one scan per
keystroke. Next, so it matches tools like Everything (Windows) and deepin-anything (Linux):

- Every drive, not only the home folder, with folders in the results too, and the index saved
  to disk, so search is ready the moment the window opens.
- Live updates without rescans: inotify or fanotify on Linux, FSEvents on macOS, and the NTFS
  change journal (USN) on Windows. Plain OS calls, no new dependencies.
- Filters typed in the box: `ext:pdf`, `size:>100mb`, `modified:2025`, `kind:video`, a folder
  part (`work/ invoice`), and `*`/`?` wildcards.
- Budget: under 20 ms a search for 1 million files, and under 60 MB of memory for the index.


Off by default. When switched on, Tidyfold runs a small local **MCP server**, so any AI app that
speaks MCP (Claude, ChatGPT, a local model) can organise and clean files with the user's own
model and token. Tidyfold never ships a model and never sends files anywhere by itself. It's
plain Rust: JSON-RPC over stdio (`tidyfold --mcp`) and, optionally, localhost. No new
dependencies, and the same code as the app.

- **Tools the AI can call:**
  - Browse and search: list a folder, search everywhere, list a category, file info and sizes.
  - Clean: list the suggestions (duplicates, large, old downloads, old screenshots, later junk
    and caches) with sizes, and "what's taking up space" for a folder.
  - Organise: make folders, move, copy and rename, with a dry-run plan first ("sort my
    Downloads into Images, Documents and Installers").
  - Move to the Trash, with Undo. Deleting for good is never a tool.
- **The user stays in charge:**
  - Read-only by default. Changes need a per-session "allow changes" switch, and the Trash has
    its own switch.
  - Every change appears in an activity list in the app, and each one can be undone.
  - Only the home folder by default; other places must be added by hand.
  - File contents reach the model only when the user allows it (names and sizes otherwise),
    and the setting says so in plain words.
- **Local only:** stdio, or localhost with a token the user can reset in one click.
- **Plain settings:** one switch, a "copy setup for my AI app" button, the allowed tools and the
  activity list. Rate and size limits so an AI can't slow the app down.
- Weight: does nothing and uses no CPU until switched on.

### v0.3: AI built in (optional, your own model)

AI is a headline feature, but never a requirement and never a cloud lock-in. One "Ask" box
at the top of the window, off until the user picks a model:

- **Any model:** a local model (Ollama, LM Studio, llama.cpp server on localhost: plain HTTP,
  no new dependency) or the user's own API key for Claude, OpenAI or Gemini (HTTPS lives in the
  optional AI add-on, so the base app stays small).
- **Ask in plain words:** "find my tax PDFs from last year", "videos bigger than 1 GB I haven't
  opened since 2024", "the CV I sent in March". The model turns the question into a filter over
  the local index; results open in the normal file view.
- **Organise for me:** "tidy my Downloads" proposes a plan (folders by type, project or date,
  renames) shown as a preview list. Nothing moves until the user presses Apply, and the whole
  plan undoes in one step.
- **Smarter Clean:** explains what an unknown big file or cache folder is and whether it's safe
  to remove, and spots "probably not needed" files (old installers, exported copies, screen
  recordings) with a reason next to each.
- **Describe and rename:** suggest clear names for `IMG_2041.jpg`-style files and scanned PDFs
  (with image or text access the user grants per folder).
- **Privacy in plain words:** by default only names, sizes and dates are sent, never contents.
  A local model keeps everything on the computer. Every request is listed in an activity log.
- Weight: the add-on downloads only when switched on; with it off, zero cost.

The MCP server (v0.2) and the Ask box share the same tools and the same safety rules, so an
outside AI app and the built-in one can do exactly the same things, and no more.

### Comfort (from v0.2 on)

- Drag and drop inside the window, and to and from other apps.
- The system clipboard for files (GNOME/KDE `x-special` lists, Finder, Explorer), so copy and
  paste works with other file managers.
- Watch the open folder for changes (inotify, FSEvents, ReadDirectoryChangesW) without polling.
- Progress and cancel for big copies, and "replace or keep both" when a name is taken.
- Tabs, and remember window size, view and sort per folder.
- Open with… (choose an app), and Open in terminal.

### v0.4: a smarter Clean

- Junk and caches: thumbnail caches, package caches (apt, dnf, pacman, Homebrew), old logs,
  browser caches, `~/.cache`. Each shown with its size and what it is.
- Empty folders, broken shortcuts, and leftover installers (`.deb`, `.dmg`, `.exe`, `.msi`
  already installed).
- Similar (not just identical) photos, and blurry shots, as an optional add-on.
- "What's taking up space": a size map of a drive, folder by folder.
- A "Free up X" summary on the home screen, and a gentle low-space notice (opt-in).

### v0.5: viewers and power tools

- Richer previews: PDF first page, audio and video length, codecs and cover art, and the file
  list inside zip and tar archives (Quick Look itself arrived in v0.1).
- Batch rename with a preview, and compress / extract zip and tar.
- Dual pane, and a command palette.
- Favourites (pinned folders), and recent files.

### Later, all optional

- Safe folder: an encrypted, password-locked folder (age-style, pure Rust).
- Share to nearby devices on the same network (no cloud).
- Network places (SFTP, SMB) as an add-on.
- Translations.

Each heavy feature is an optional add-on, off by default, so the base app stays inside the
weight budget.

## How it's built

| File | What it holds |
| --- | --- |
| `src/main.rs` | Window setup, console signature |
| `src/app.rs` | The window: sidebar, toolbar, folder and category views, dialogs, keyboard |
| `src/clean.rs` | The Clean screen and its suggestion lists |
| `src/info.rs` | The preview and details panel, and Quick Look |
| `src/preview.rs` | Loading previews in the background: pictures, text, folders |
| `src/search.rs` | Instant Everywhere search: every name lowercased once into one buffer, one fast scan per keystroke |
| `src/thumbs.rs` | Picture thumbnails for the grid and list: 2 background workers, reuses the system's thumbnail cache on Linux |
| `src/index.rs` | The background home walk, large/old files, the duplicate finder |
| `src/fsops.rs` | Listing, sorting, copy, move, rename, new folder, sizes |
| `src/trash.rs` | Trash and Undo for Linux, macOS and Windows (adapted from Photoloft) |
| `src/places.rs` | Home, standard folders, drives |
| `src/kinds.rs` | File kinds by extension, screenshot detection |
| `src/icons.rs`, `src/theme.rs` | Drawn icons and the palette |
| `src/time.rs` | Dates and sizes without a date crate |

Dependencies: `eframe` (egui, glow backend), `image` (pure Rust, only the JPEG, PNG, WebP,
GIF, BMP and ICO decoders, for previews) and, on Linux, `winit` for the Wayland title bar.
Nothing else.

## Builds

Builds are kept gentle on the laptop: 2 jobs (see `.cargo/config.toml`), run at `nice -n 19`,
one at a time, with the target folder outside the repo:

```bash
CARGO_TARGET_DIR=~/.cache/tidyfold-target nice -n 19 cargo build --release -j 2
```
