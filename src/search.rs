//! Instant "Everywhere" search, in the spirit of Everything and deepin-anything: every file name
//! in the index, lowercased once into one long buffer, so a search is a single fast substring scan
//! instead of a walk over hundreds of thousands of strings.
//!
//! A query is one or more words; a file matches when its name holds all of them, in any order.
//! Names that start with the first word come first, then shorter names.
//!
//! Filters narrow it down, alone or with words: `ext:pdf` (or `ext:jpg,png`), `kind:video`,
//! `size:>100mb`, `size:<1k`, `modified:<7d` (changed in the last week), `modified:>1y` (not
//! touched for a year). Units: k, m, g, t for sizes; h, d, w, m (months), y for times. A year, month
//! or day works too: `modified:2025`, `modified:2025-03`.
//!
//! `*` and `?` stand for any letters or any one letter in a whole name (`img_*.jpg`), and a word
//! with a slash looks at the folder: `work/ invoice` finds invoices somewhere under a "work" folder.
use crate::index::FileRec;
use crate::kinds::Kind;
use std::path::Path;

/// A parsed search: name words plus filters.
#[derive(Default, Debug, PartialEq)]
pub struct Query {
    pub words: Vec<String>,
    exts: Vec<String>,
    kinds: Vec<Kind>,
    min_size: Option<u64>,
    max_size: Option<u64>,
    /// Changed at most this many seconds ago.
    within: Option<i64>,
    /// Changed at least this many seconds ago.
    older: Option<i64>,
    /// Changed between these times: a whole year, month or day.
    between: Option<(i64, i64)>,
    /// Whole-name patterns with `*` or `?`.
    globs: Vec<String>,
    /// Parts of the folder's path, each ending in a slash.
    folders: Vec<String>,
}

impl Query {
    pub fn parse(text: &str) -> Query {
        let mut q = Query::default();
        for word in text.to_lowercase().split_whitespace() {
            let Some((key, val)) = word.split_once(':') else {
                q.word(word);
                continue;
            };
            let ok = match key {
                "ext" | "type" => {
                    q.exts.extend(val.split(',').map(|e| e.trim_start_matches('.').to_string()).filter(|e| !e.is_empty()));
                    !val.is_empty()
                }
                "kind" => match val.split(',').map(kind_named).collect::<Option<Vec<Kind>>>() {
                    Some(ks) if !ks.is_empty() => {
                        q.kinds.extend(ks);
                        true
                    }
                    _ => false,
                },
                "size" => match compare(val).and_then(|(less, v)| Some((less, bytes(v)?))) {
                    Some((true, n)) => {
                        q.max_size = Some(n);
                        true
                    }
                    Some((false, n)) => {
                        q.min_size = Some(n);
                        true
                    }
                    None => false,
                },
                "modified" | "date" if calendar(val).is_some() => {
                    q.between = calendar(val);
                    true
                }
                "modified" | "date" => match compare(val).and_then(|(less, v)| Some((less, seconds(v)?))) {
                    Some((true, n)) => {
                        q.within = Some(n);
                        true
                    }
                    Some((false, n)) => {
                        q.older = Some(n);
                        true
                    }
                    None => false,
                },
                _ => false,
            };
            // Something that only looks like a filter (`10:30`, `ext:`) is searched as text.
            if !ok {
                q.words.push(word.to_string());
            }
        }
        q
    }

    /// A plain word, a `*` pattern, or a folder part with maybe a word after its last slash.
    fn word(&mut self, word: &str) {
        let word = word.replace('\\', "/");
        let name = match word.rfind('/') {
            Some(at) => {
                // "/" alone, or a leading slash, says nothing about which folder.
                if at > 0 {
                    self.folders.push(word[..=at].to_string());
                }
                &word[at + 1..]
            }
            None => &word,
        };
        if name.contains(['*', '?']) {
            self.globs.push(name.to_string());
        } else if !name.is_empty() {
            self.words.push(name.to_string());
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Query::default()
    }

    /// Whether the folder a file is in fits the query's folder parts.
    pub fn in_folder(&self, path: &Path) -> bool {
        if self.folders.is_empty() {
            return true;
        }
        let Some(dir) = path.parent() else { return false };
        let dir = format!("{}/", dir.to_string_lossy().to_lowercase().replace('\\', "/"));
        self.folders.iter().all(|f| dir.contains(f.as_str()))
    }

    fn has_filters(&self) -> bool {
        !(self.exts.is_empty() && self.kinds.is_empty())
            || self.min_size.is_some()
            || self.max_size.is_some()
            || self.within.is_some()
            || self.older.is_some()
            || self.between.is_some()
            || !(self.globs.is_empty() && self.folders.is_empty())
    }

    /// Whether a file passes the filters (the words are checked separately). Folders have no
    /// size of their own, so a size filter leaves them out.
    pub fn allows(&self, name: &str, size: u64, modified: i64, kind: Kind, now: i64) -> bool {
        let ext = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
        (self.exts.is_empty() || self.exts.contains(&ext))
            && (self.kinds.is_empty() || self.kinds.contains(&kind))
            && ((self.min_size.is_none() && self.max_size.is_none()) || kind != Kind::Folder)
            && self.min_size.is_none_or(|m| size >= m)
            && self.max_size.is_none_or(|m| size <= m)
            && self.within.is_none_or(|w| modified > 0 && now - modified <= w)
            && self.older.is_none_or(|o| modified > 0 && now - modified >= o)
            && self.between.is_none_or(|(from, to)| (from..to).contains(&modified))
            && (self.globs.is_empty() || {
                let lower = name.to_lowercase();
                self.globs.iter().all(|g| glob(g, &lower))
            })
    }

    /// Words and filters together, for a list already in memory (the folder you're in).
    pub fn matches(&self, name: &str, size: u64, modified: i64, kind: Kind, now: i64) -> bool {
        let lower = name.to_lowercase();
        self.words.iter().all(|w| lower.contains(w.as_str())) && self.allows(name, size, modified, kind, now)
    }
}

fn kind_named(s: &str) -> Option<Kind> {
    Some(match s {
        "image" | "images" | "picture" | "photo" | "photos" => Kind::Image,
        "video" | "videos" | "movie" => Kind::Video,
        "audio" | "music" | "song" => Kind::Audio,
        "doc" | "docs" | "document" | "documents" => Kind::Document,
        "archive" | "archives" | "zip" => Kind::Archive,
        "app" | "apps" => Kind::App,
        "code" => Kind::Code,
        "folder" | "folders" | "dir" => Kind::Folder,
        _ => return None,
    })
}

/// `>100mb` → (false, "100mb"); `<=7d` → (true, "7d"); a bare value means "at least".
fn compare(v: &str) -> Option<(bool, &str)> {
    let (op, rest) = v.split_at(v.find(|c| !matches!(c, '<' | '>' | '=')).unwrap_or(v.len()));
    let less = match op {
        "" | "=" | ">" | ">=" | "=>" => false,
        "<" | "<=" | "=<" => true,
        _ => return None,
    };
    (!rest.is_empty()).then_some((less, rest))
}

fn number_unit(v: &str) -> Option<(f64, &str)> {
    let at = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len());
    Some((v[..at].parse().ok()?, &v[at..]))
}

fn bytes(v: &str) -> Option<u64> {
    let (n, unit) = number_unit(v)?;
    let mul = match unit.trim_end_matches('b') {
        "" => 1.0,
        "k" => 1e3,
        "m" => 1e6,
        "g" => 1e9,
        "t" => 1e12,
        _ => return None,
    };
    Some((n * mul) as u64)
}

fn seconds(v: &str) -> Option<i64> {
    let (n, unit) = number_unit(v)?;
    let mul = match unit {
        "h" => 3600.0,
        "" | "d" => 86_400.0,
        "w" => 7.0 * 86_400.0,
        "m" | "mo" => 30.0 * 86_400.0,
        "y" => 365.0 * 86_400.0,
        _ => return None,
    };
    Some((n * mul) as i64)
}

/// `2025`, `2025-03` or `2025-03-14` as the local time it covers.
fn calendar(v: &str) -> Option<(i64, i64)> {
    let mut parts = v.split('-');
    let year = parts.next().filter(|y| y.len() == 4)?.parse::<i64>().ok().filter(|y| (1970..2200).contains(y))?;
    let mut two = |most: i64| match parts.next() {
        None => Some(None),
        Some(p) if p.len() <= 2 => p.parse::<i64>().ok().filter(|n| (1..=most).contains(n)).map(Some),
        Some(_) => None,
    };
    let (month, day) = (two(12)?, two(31)?);
    if parts.next().is_some() {
        return None;
    }
    let (from, to) = match (month, day) {
        (None, _) => (days(year, 1, 1), days(year + 1, 1, 1)),
        (Some(12), None) => (days(year, 12, 1), days(year + 1, 1, 1)),
        (Some(m), None) => (days(year, m, 1), days(year, m + 1, 1)),
        (Some(m), Some(d)) => (days(year, m, d), days(year, m, d) + 1),
    };
    let off = crate::time::local_offset();
    Some((from * 86_400 - off, to * 86_400 - off))
}

/// Days from 1 January 1970 to a date (Howard Hinnant's method).
pub fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// Whether the whole of `name` fits `pattern`: `*` is any letters, `?` any one.
fn glob(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let (mut i, mut j) = (0, 0);
    // Where the last `*` was, and how much of the name it has taken so far.
    let mut star: Option<(usize, usize)> = None;
    while j < n.len() {
        if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if let Some((at, taken)) = star {
            star = Some((at, taken + 1));
            i = at + 1;
            j = taken + 1;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == '*')
}

#[derive(Default)]
pub struct Names {
    /// Lowercased names, each followed by '\n' (which no word can contain).
    text: String,
    /// Where each name starts in `text`, in the same order as the index's files.
    starts: Vec<u32>,
}

impl Names {
    pub fn build(files: &[FileRec]) -> Names {
        let mut text = String::with_capacity(files.len() * 24);
        let mut starts = Vec::with_capacity(files.len());
        for f in files {
            starts.push(text.len() as u32);
            let name = f.path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
            for c in name.chars() {
                // Keep every name on one line, whatever odd characters a file system allows.
                if c == '\n' {
                    text.push(' ');
                } else {
                    text.extend(c.to_lowercase());
                }
            }
            text.push('\n');
        }
        text.shrink_to_fit();
        Names { text, starts }
    }

    fn name(&self, i: usize) -> &str {
        let end = self.starts.get(i + 1).map_or(self.text.len(), |&e| e as usize) - 1;
        &self.text[self.starts[i] as usize..end]
    }

    /// The indexes of matching files, best first, at most `limit`.
    #[cfg(test)]
    pub fn find(&self, query: &str, limit: usize) -> Vec<usize> {
        self.find_in(&Query::parse(query), &[], 0, limit)
    }

    /// Like `find`, with filters checked against `files` (the index these names came from).
    pub fn find_in(&self, q: &Query, files: &[FileRec], now: i64, limit: usize) -> Vec<usize> {
        let ok = |i: usize| {
            !q.has_filters()
                || files.get(i).is_some_and(|f| q.allows(self.name(i), f.size, f.modified, f.kind, now) && q.in_folder(&f.path))
        };
        let mut words: Vec<&str> = q.words.iter().map(String::as_str).collect();
        if words.is_empty() {
            if !q.has_filters() {
                return Vec::new();
            }
            // Filters alone: newest first is the useful order for "size:>1g" or "ext:pdf".
            let mut hits: Vec<usize> = (0..self.starts.len()).filter(|&i| ok(i)).collect();
            hits.sort_by_key(|&i| std::cmp::Reverse(files.get(i).map_or(0, |f| f.modified)));
            hits.truncate(limit);
            return hits;
        }
        let first = words[0];
        // Scan for the longest word: it matches least often, so it's the fastest to check.
        words.sort_by_key(|w| std::cmp::Reverse(w.len()));
        let (scan, rest) = (words[0], &words[1..]);
        let mut hits: Vec<usize> = Vec::new();
        let mut last = usize::MAX;
        for (at, _) in self.text.match_indices(scan) {
            let i = self.starts.partition_point(|&s| s as usize <= at) - 1;
            if i == last {
                continue;
            }
            last = i;
            let name = self.name(i);
            if rest.iter().all(|w| name.contains(w)) && ok(i) {
                hits.push(i);
            }
        }
        // Best first: names starting with the first word typed, then shorter (closer) names.
        hits.sort_by_key(|&i| {
            let name = self.name(i);
            (!name.starts_with(first), name.len())
        });
        hits.truncate(limit);
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::Kind;
    use std::path::PathBuf;

    fn names(list: &[&str]) -> Names {
        let files: Vec<FileRec> =
            list.iter().map(|n| FileRec { path: PathBuf::from(format!("/h/{n}")), size: 1, modified: 0, kind: Kind::Other }).collect();
        Names::build(&files)
    }

    #[test]
    fn finds_words_in_any_order_ignoring_case() {
        let n = names(&["Tax return 2025.pdf", "holiday.JPG", "2025 tax notes.txt", "taxi.png"]);
        assert_eq!(n.find("TAX 2025", 10), vec![0, 2]);
        assert_eq!(n.find("jpg", 10), vec![1]);
        assert!(n.find("   ", 10).is_empty());
        assert!(n.find("nothing", 10).is_empty());
    }

    #[test]
    fn best_matches_come_first_and_each_file_once() {
        let n = names(&["my notes notes.md", "notes.md", "old-notes-backup.md"]);
        assert_eq!(n.find("notes", 10), vec![1, 0, 2]);
        assert_eq!(n.find("notes", 1), vec![1]);
    }

    #[test]
    fn filters_parse_and_narrow() {
        let q = Query::parse("Tax ext:PDF,.txt size:>1k modified:<2w kind:doc 10:30 ext:");
        assert_eq!(q.words, vec!["tax", "10:30", "ext:"]);
        assert_eq!(q.min_size, Some(1000));
        assert_eq!(q.within, Some(14 * 86_400));
        let now = 100 * 86_400;
        assert!(q.allows("A.pdf", 5000, now - 86_400, Kind::Document, now));
        assert!(!q.allows("a.pdf", 10, now - 86_400, Kind::Document, now), "too small");
        assert!(!q.allows("a.doc", 5000, now - 86_400, Kind::Document, now), "wrong ext");
        assert!(!q.allows("a.pdf", 5000, now - 30 * 86_400, Kind::Document, now), "too old");
        let big = Query::parse("size:>1g");
        assert!(!big.allows("Films", u64::MAX, 0, Kind::Folder, now), "folders have no size");
        let files: Vec<FileRec> = ["a.mkv", "b.txt", "c.mkv"]
            .iter()
            .enumerate()
            .map(|(i, n)| FileRec { path: PathBuf::from(format!("/h/{n}")), size: 1, modified: i as i64, kind: Kind::Other })
            .collect();
        let n = Names::build(&files);
        assert_eq!(n.find_in(&Query::parse("ext:mkv"), &files, 10, 10), vec![2, 0], "newest first");
        assert_eq!(n.find_in(&Query::parse("a ext:mkv"), &files, 10, 10), vec![0]);
    }

    #[test]
    fn comparisons_may_include_equals() {
        for op in ["", "=", ">", ">=", "=>"] {
            assert_eq!(Query::parse(&format!("size:{op}100mb")).min_size, Some(100_000_000), "{op}");
        }
        for op in ["<", "<=", "=<"] {
            assert_eq!(Query::parse(&format!("modified:{op}7d")).within, Some(7 * 86_400), "{op}");
        }
        assert_eq!(Query::parse("size:><1k size:>=").words, vec!["size:><1k", "size:>="]);
    }

    #[test]
    fn patterns_match_whole_names() {
        assert!(glob("*.pdf", "a.pdf") && glob("img_??.jpg", "img_01.jpg") && glob("*a*b*", "xxaxxbxx") && glob("*", ""));
        assert!(!glob("*.pdf", "a.pdf.txt") && !glob("img_?.jpg", "img_01.jpg") && !glob("a", "ab"));
        let n = names(&["IMG_1.jpg", "IMG_1.jpg.txt", "other.jpg"]);
        let files: Vec<FileRec> = ["IMG_1.jpg", "IMG_1.jpg.txt", "other.jpg"]
            .iter()
            .map(|n| FileRec { path: PathBuf::from(format!("/h/{n}")), size: 1, modified: 0, kind: Kind::Other })
            .collect();
        assert_eq!(n.find_in(&Query::parse("img_*.jpg"), &files, 0, 10), vec![0]);
    }

    #[test]
    fn folder_parts_and_dates() {
        let q = Query::parse("work/ invoice");
        assert_eq!(q.words, vec!["invoice"]);
        assert!(q.in_folder(Path::new("/h/Work/2025/invoice.pdf")));
        assert!(!q.in_folder(Path::new("/h/Home/invoice work.pdf")));
        assert_eq!(Query::parse("work/inv").words, vec!["inv"]);
        assert_eq!((days(1970, 1, 1), days(2000, 3, 1), days(2026, 12, 24)), (0, 11_017, 20_811));
        let (from, to) = Query::parse("modified:2025").between.unwrap();
        assert_eq!(to - from, 365 * 86_400);
        let (from, to) = Query::parse("modified:2024-02").between.unwrap();
        assert_eq!(to - from, 29 * 86_400);
        assert_eq!(Query::parse("modified:7d").older, Some(7 * 86_400), "a bare age still works");
    }

    #[test]
    fn a_match_never_spans_two_names() {
        let n = names(&["abc", "def"]);
        assert!(n.find("cd", 10).is_empty());
        assert!(n.find("c\nd", 10).is_empty());
    }
}
