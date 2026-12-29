# Security

## Reporting a vulnerability

Please don't open a public issue for a security problem. Use GitHub's private vulnerability
reporting instead. You'll get a reply as soon as possible, and credit in the release notes if
you'd like it.

## What Tidyfold can access

So you can judge the risk:

- **Your files, as your user.** Tidyfold reads the folders you open and, for categories, search and
  Clean, walks your home folder (skipping hidden folders, caches and app data). The list lives
  in memory, and an index of names is saved in the app's own folder so the next start is faster.
- **It never deletes for good.** Delete and Clean move files to your system's Trash, with Undo.
  On drives without a Recycle Bin (network and removable drives on Windows) Tidyfold refuses to
  delete rather than deleting permanently.
- **Little network.** No accounts, no analytics. Once a day at most it asks GitHub for the latest
  version number (a switch in Settings turns that off). It connects to a media server, or looks up
  ratings, posters and subtitles, only when you set those up.
- **Updates.** *Update now* runs only when you click it. The installer is built into the app; it
  downloads the release from GitHub and checks it against that release's SHA256SUMS first.
- **No admin rights.** Everything runs as your user.
