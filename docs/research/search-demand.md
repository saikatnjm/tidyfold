# Search demand for a desktop "Files by Google"-style manager (2026-12-24)

**All figures are proxies, not search volume.** Autocomplete shows that a phrase is typed, not how often. Google Trends returned HTTP 400 (skipped). No Reddit threads could be retrieved.

## Themes, ranked (my judgement)
1. **Reclaim space on Windows/Mac**: "what is taking up space on my pc / c drive / mac", "free up space windows 11 c drive", "find large files". Ask Ubuntu "free up disk space": [764k views](https://askubuntu.com/questions/5980/how-do-i-free-up-disk-space).
2. **Duplicates**: "duplicate file finder windows 11 / mac / free", "delete duplicate photos". Ask Ubuntu: [181k views](https://askubuntu.com/questions/3865/how-to-find-and-delete-duplicate-files); [fdupes, 76k](https://askubuntu.com/questions/177346/how-to-delete-duplicate-files-with-fdupes).
3. **A better file manager**: "file explorer alternative windows 11 open source", "mac file manager like windows explorer", "linux file manager with image preview".
4. **Safe, free cleaner**: "ccleaner alternative free open source / for linux / mac", "disk cleaner linux mint".
5. **Files by Google on desktop**: "files by google for pc / windows / laptop". Real but niche intent. "files by google linux" and "file manager with categories" gave no useful suggestions, so categories are a feature, not a search hook.

## Phrases for SEO
duplicate file finder · disk space analyzer · what is taking up space · find large files · free up space · file explorer alternative · ccleaner alternative (open source) · cross platform file manager · files by google for pc

## Related tools (GitHub stars, via shields.io, e.g. https://img.shields.io/github/stars/qarmin/czkawka.json)
| Tool | Stars | Tool | Stars |
|---|---|---|---|
| files-community/Files | 48k | oguzhaninan/Stacer (last commit Aug 2023) | 9.4k |
| sxyazi/yazi | 44k | arsenetar/dupeguru | 8k |
| spacedriveapp/spacedrive | 40k | bleachbit/bleachbit | 7.9k |
| qarmin/czkawka | 37k | Byron/dua-cli | 6.6k |
| bootandy/dust, Canop/broot | 13k | pkolaczk/fclones | 3k |

Files by Google: [5B+ downloads, about 9M reviews](https://play.google.com/store/apps/details?id=com.google.android.apps.nbu.files).

## Pain points
- Cleaners deleting wanted things: BleachBit [user report](https://www.bleachbit.org/node/1402) and [reviews](https://www.g2.com/products/bleachbit/reviews); CCleaner [wiping Firefox extension settings](https://www.ghacks.net/2020/08/03/firefox-users-beware-ccleaner-wipes-firefox-extension-settings-by-default/). These are anecdotes, not rates.
- [BleachBit listings](https://alternativeto.net/software/bleachbit/vs/ccleaner/) mention a dated UI.
- Linux answers for duplicates often lean on [command-line tools](https://unix.stackexchange.com/questions/71176/find-duplicate-files); people also ask how to [free space without the terminal](https://askubuntu.com/questions/1008482/how-to-free-up-disk-space-without-using-a-command-line) (low views).
- Inference: no result showed one cross-platform app combining categories, cleaning and Undo. This was not an exhaustive check.

## Naming direction
- People type **"cleaner", "space", "storage", "files", "finder"**. "Tidy" and "sort" did not surface in these seeds (none targeted them).
- "Cleaner" is crowded and associated with junkware ([suggestions](https://suggestqueries.google.com/complete/search?client=firefox&q=junk+cleaner) are mostly phone apps, one "reviews and complaints").
- Suggestion: a short distinctive brand, with a descriptive tagline carrying the keywords, e.g. "Name: file manager and storage cleaner". Lead the landing page with space and duplicates, and stress preview plus Undo.

## Method
Google and YouTube autocomplete (`suggestqueries.google.com`, en/US), Stack Exchange API title searches (view counts are lifetime totals), web search, GitHub badge data, Play Store page.
