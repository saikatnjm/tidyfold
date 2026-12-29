**New in 0.2.1**
- **Safer updates.** "Update now" uses an installer built into the app instead of fetching one from the website, and accepts only plain version numbers. As before, every download is checked against the release's SHA256SUMS before anything is replaced.
- Windows: updating also works when Tidyfold was started from PowerShell 7, and a failed update says why in plain words.

Nothing else changed since 0.2.0. Updating is recommended for everyone.

The builds are not code-signed yet, so Windows and macOS may warn you the first time.
