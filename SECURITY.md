# Security

## Reporting a vulnerability

Please don't open a public issue for a security problem. Use GitHub's private vulnerability
reporting instead. You'll get a reply as soon as possible, and credit in the release notes if
you'd like it.

## What Tidyfold can access

So you can judge the risk:

- **Your files, as your user.** Tidyfold reads the folders you open and, for categories, search and
  Clean, walks your home folder (skipping hidden folders, caches and app data). The list lives
  in memory only; nothing is written to disk.
- **It never deletes for good.** Delete and Clean move files to your system's Trash, with Undo.
  On drives without a Recycle Bin (network and removable drives on Windows) Tidyfold refuses to
  delete rather than deleting permanently.
- **No network.** v0.1 never connects to the internet. No accounts, no analytics. The planned
  MCP server and AI features are off by default, local first, and will say plainly what they
  send.
- **No admin rights.** Everything runs as your user.
