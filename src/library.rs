//! One list of the films and TV series on every media server that was added. Folders are read gently (a few at a
//! time, at most once a day) and names are turned into titles, years, qualities and languages.
//! The same film in two qualities, or on two servers, is one entry with several copies.
//!
//! Tens of thousands of films must stay light: the saved file's own text is what's kept in
//! memory, and films only point into it.
use crate::films;
use crate::kinds::{self, Kind};
use crate::ratings::Fact;
use crate::server::{Item, Server};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

const HEAD: &str = "tidyfold-films 3";
const OLD_HEAD: &str = "tidyfold-films 2";
const WORKERS: usize = 4;
/// How far below a films folder groups (years, languages, collections) are followed.
const DEEP: u8 = 3;
/// A server that never ends must not be read for ever.
const MOST_FOLDERS: usize = 6000;
const MOST_COPIES: usize = 300_000;
/// Read again after a day.
const FRESH: i64 = 24 * 3600;

pub const QUALITIES: [&str; 5] = ["", "SD", "720p", "1080p", "4K"];
const TAGS: [&str; 4] = ["Dual audio", "Multi audio", "Hindi dubbed", "3D"];

/// What the short names mean, for people who don't live among them.
pub fn grade(quality: u8) -> &'static str {
    ["Quality unknown", "SD · low quality", "720p · HD", "1080p · Full HD", "4K · Ultra HD"][quality as usize % 5]
}

/// The quality of a picture this many dots wide and high; films are cut narrower at the top or the sides.
pub fn measured(w: f64, h: f64) -> u8 {
    match (w.max(h), w.min(h)) {
        (w, _) if w < 1.0 => 0,
        (w, h) if w >= 3000.0 || h >= 1700.0 => 4,
        (w, h) if w >= 1700.0 || h >= 960.0 => 3,
        (w, h) if w >= 1100.0 || h >= 660.0 => 2,
        _ => 1,
    }
}

/// Which copy looks best and which asks least of the network, from their qualities and sizes (0: not known).
pub fn compare(all: &[(u8, u64)]) -> Vec<&'static str> {
    let mut out = vec![""; all.len()];
    let best = (0..all.len()).max_by_key(|i| (all[*i], std::cmp::Reverse(*i)));
    let light = (0..all.len()).filter(|i| all[*i].1 > 0).min_by_key(|i| (all[*i].1, std::cmp::Reverse(all[*i].0)));
    let (Some(b), Some(first)) = (best, all.first()) else { return out };
    if all.iter().all(|a| a == first) {
        return out;
    }
    out[b] = "Best picture";
    // With a size missing, nobody can say which is the smallest.
    if let Some(l) = light.filter(|_| all.iter().all(|a| a.1 > 0)) {
        out[l] = if l == b { "Best picture, and lightest" } else { "Lightest" };
    }
    out
}

/// Words in folder names, and the language they mean.
const LANGUAGES: &[(&str, &str)] = &[
    ("english", "English"),
    ("hindi", "Hindi"),
    ("bangla", "Bangla"),
    ("bengali", "Bangla"),
    ("kolkata", "Bangla"),
    ("satyajit", "Bangla"),
    ("malayalam", "Malayalam"),
    ("telugu", "Telugu"),
    ("tamil", "Tamil"),
    ("kannada", "Kannada"),
    ("marathi", "Marathi"),
    ("punjabi", "Punjabi"),
    ("gujarati", "Gujarati"),
    ("urdu", "Urdu"),
    ("pakistan", "Urdu"),
    ("nepali", "Nepali"),
    ("sinhala", "Sinhala"),
    ("odia", "Odia"),
    ("bhojpuri", "Bhojpuri"),
    ("japan", "Japanese"),
    ("japanese", "Japanese"),
    ("korea", "Korean"),
    ("korean", "Korean"),
    ("china", "Chinese"),
    ("chinese", "Chinese"),
    ("taiwan", "Chinese"),
    ("hong", "Chinese"),
    ("french", "French"),
    ("france", "French"),
    ("spanish", "Spanish"),
    ("spain", "Spanish"),
    ("mexico", "Spanish"),
    ("argentina", "Spanish"),
    ("german", "German"),
    ("germany", "German"),
    ("italian", "Italian"),
    ("italy", "Italian"),
    ("turkish", "Turkish"),
    ("thai", "Thai"),
    ("indonesian", "Indonesian"),
    ("persian", "Persian"),
    ("iranian", "Persian"),
    ("russian", "Russian"),
    ("danish", "Danish"),
    ("swedish", "Swedish"),
    ("norwegian", "Norwegian"),
    ("dutch", "Dutch"),
    ("portuguese", "Portuguese"),
    ("brazilian", "Portuguese"),
    ("polish", "Polish"),
    ("arabic", "Arabic"),
    ("greece", "Greek"),
    ("greek", "Greek"),
    ("hungary", "Hungarian"),
    ("hungarian", "Hungarian"),
    ("israel", "Hebrew"),
    ("czech", "Czech"),
    ("finnish", "Finnish"),
    ("finland", "Finnish"),
    ("filipino", "Filipino"),
    ("philippines", "Filipino"),
    ("vietnamese", "Vietnamese"),
];

// ---------- names ----------

fn words(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase)
}

/// A language's place in the list, 0 for none.
fn language(text: &str) -> u8 {
    let of = |w: String| LANGUAGES.iter().find(|(k, _)| *k == w).and_then(|(_, name)| LANGUAGES.iter().position(|(_, n)| n == name));
    words(text).find_map(of).map_or(0, |i| i as u8 + 1)
}

pub fn language_name(i: u8) -> &'static str {
    LANGUAGES.get((i as usize).wrapping_sub(1)).map_or("", |l| l.1)
}

pub fn quality(name: &str) -> u8 {
    let of = |w: String| match w.as_str() {
        "2160p" | "4k" | "uhd" => 4,
        "1080p" => 3,
        "720p" => 2,
        "576p" | "480p" | "360p" | "dvdrip" | "dvdscr" | "dvd" | "vcdrip" | "vcd" => 1,
        _ => 0,
    };
    words(name).map(of).find(|q| *q > 0).unwrap_or(0)
}

fn tags(name: &str) -> u8 {
    let w: Vec<String> = words(name).collect();
    let pair = |a: &str, b: &str| w.windows(2).any(|p| p[0] == a && p[1].starts_with(b));
    u8::from(pair("dual", "audio"))
        | u8::from(pair("multi", "audio")) << 1
        | u8::from(pair("hindi", "dub")) << 2
        | u8::from(w.iter().any(|x| x == "3d")) << 3
}

/// For comparing and searching: lower case, no accents, single spaces for everything else.
pub fn norm(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut gap = false;
    for c in s.chars().flat_map(char::to_lowercase) {
        let plain = match c {
            'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'è'..='ë' | 'ē' | 'ę' | 'ě' => 'e',
            'ì'..='ï' | 'ī' | 'ı' => 'i',
            'ñ' | 'ń' | 'ň' => 'n',
            'ò'..='ö' | 'ø' | 'ō' | 'ő' => 'o',
            'ś' | 'š' | 'ş' => 's',
            'ù'..='ü' | 'ū' | 'ű' | 'ů' => 'u',
            'ý' | 'ÿ' => 'y',
            'ź' | 'ż' | 'ž' => 'z',
            // Marks on the letter before (also what lower-casing "İ" leaves), and apostrophes.
            '\u{300}'..='\u{36f}' | '\'' | '’' | '`' => continue,
            c => c,
        };
        let and = plain == '&';
        if and || !(plain.is_alphanumeric() || ('\u{900}'..='\u{dff}').contains(&plain)) {
            gap = true;
            if !and {
                continue;
            }
        }
        if std::mem::take(&mut gap) && !out.is_empty() {
            out.push(' ');
        }
        if and {
            out.push_str("and");
            gap = true;
        } else {
            out.push(plain);
        }
    }
    out
}

fn is_year(s: &str) -> Option<u16> {
    (s.len() == 4 && (s.starts_with("19") || s.starts_with("20"))).then(|| s.parse().ok()).flatten()
}

fn has_year(s: &str) -> bool {
    s.split(|c: char| !c.is_ascii_digit()).any(|w| is_year(w).is_some())
}

/// "(1996)", "2001", "(2026) 1080p", "(1995) & Before", "(1960-1994)": first and last year.
fn year_group(name: &str) -> Option<(u16, u16)> {
    let s = name.to_lowercase().replace(['(', ')', '[', ']', '&'], " ").replace('-', " - ");
    let mut left: Vec<&str> = s.split_whitespace().filter(|w| !["1080p", "720p", "2160p", "4k"].contains(w)).collect();
    let before = left.contains(&"before");
    left.retain(|w| !["before", "and"].contains(w));
    match left[..] {
        [y] => is_year(y).map(|y| (if before { 0 } else { y }, y)),
        [a, "-", b] => Some((if before { 0 } else { is_year(a)? }, is_year(b)?)),
        _ => None,
    }
}

/// A folder that holds several films: "Alfred Hitchcock Filmography (1922-1976)".
fn is_collection(name: &str) -> bool {
    let mut brackets = name.split('(').skip(1).filter_map(|p| p.split_once(')')).map(|(inside, _)| inside);
    if brackets.clone().any(|b| b.contains('-') && year_group(b).is_some()) {
        return true;
    }
    let lower = name.to_lowercase();
    !brackets.any(|b| is_year(b).is_some())
        && ["collection", "filmography", "complete", "trilogy", "universe", "movies"].iter().any(|w| lower.contains(w))
}

const RIGHT: &[&str] = &[
    "man", "men", "woman", "women", "fi", "ray", "up", "in", "off", "on", "out", "over", "day", "night", "time", "boy", "girl", "kun",
    "chan", "san", "ho", "ha", "la", "o",
];
const LEFT: &[&str] = &["x", "t", "sci", "hi", "ex", "self", "half", "ultra", "super", "anti", "non", "pre", "re"];

/// Servers can't have ':' in names, so "Ace Ventura-When Nature Calls" is really "Ace Ventura:
/// When Nature Calls". "Spider-Man" and "X-Ray" stay as they are.
fn colons(title: &str) -> String {
    let parts: Vec<&str> = title.split('-').collect();
    let mut out = parts[0].to_string();
    for next in &parts[1..] {
        let last = out.rsplit('-').next().unwrap_or("").to_string();
        let word = last.rsplit(' ').next().unwrap_or("").to_lowercase();
        let first = next.split([' ', ':']).next().unwrap_or("").to_lowercase();
        let one = !word.is_empty() && word.len() <= 7 && (RIGHT.contains(&first.as_str()) || LEFT.contains(&word.as_str()));
        let tight = !next.is_empty() && !next.starts_with(' ') && !out.is_empty() && !out.ends_with(' ');
        out += if tight && !one && (last.contains(' ') || next.contains(' ')) { ": " } else { "-" };
        out += next;
    }
    out
}

/// "12. The Godfather (1972)" and "12 - The Godfather (1972)" → (12, "The Godfather (1972)")
fn rank(name: &str) -> (u8, &str) {
    let digits = name.bytes().take_while(u8::is_ascii_digit).count();
    let rest = &name[digits..];
    match (name[..digits].parse::<u16>(), rest.strip_prefix(". ").or(rest.strip_prefix(" - ").filter(|_| digits <= 2))) {
        (Ok(n), Some(rest)) if digits <= 3 => (u8::try_from(n).unwrap_or(0), rest.trim_start()),
        _ => (0, name),
    }
}

fn film_name(name: &str) -> (String, Option<u16>) {
    // In a name with spaces, a dot is a dot: "0.0 Mhz".
    let dots = name.matches(' ').count() >= 2;
    let kept = if dots { name.replace('.', "\u{2024}") } else { name.to_string() };
    let kept = if kept.starts_with("www") { kept } else { kept.replace(" - ", ": ") };
    let mut n = films::read_name(&kept);
    n.title = n.title.replace('\u{2024}', ".");
    let trim = |t: &str| t.trim_matches(|c: char| " -_.,:[](".contains(c)).to_string();
    let (mut title, mut year) = (trim(&n.title), n.year);
    // "10x10 (2018)" is no episode, and "Bunny -2008" has a year too.
    if year.is_none() {
        let mut at = name.match_indices(['(', '-', '[']).filter_map(|(i, _)| Some((i, is_year(name.get(i + 1..i + 5)?)?)));
        if let Some((i, y)) = at.next().filter(|(i, _)| !trim(&name[..*i]).is_empty()) {
            (title, year) = (trim(&name[..i]), Some(y));
        }
    }
    let mut title = colons(&title);
    // "Das Boot (The Boat) (1981)": the other name is kept, so either finds it.
    let other = name.split_once('(').and_then(|(_, r)| r.split_once(')')).filter(|(inside, rest)| {
        let next = rest.trim_start().strip_prefix('(').and_then(|r| r.get(..4)).and_then(is_year);
        next.is_some() && !has_year(inside) && quality(inside) == 0 && language(inside) == 0
    });
    if let Some((o, _)) = other.filter(|(o, _)| !title.contains(o)) {
        title += &format!(" ({o})");
    }
    (if title.is_empty() { name.to_string() } else { title }, year)
}

/// "Dark (TV Series 2017–2020) 1080p [Dual Audio]" → ("Dark", 2017)
fn series_name(name: &str) -> (String, Option<u16>) {
    let mut brackets = name.match_indices('(').filter_map(|(i, _)| {
        let inside = name[i + 1..].split(')').next()?;
        Some((i, inside.split(|c: char| !c.is_ascii_digit()).find_map(is_year)?))
    });
    match brackets.next() {
        Some((i, y)) if i > 0 => (colons(name[..i].trim_matches(|c: char| " -_.".contains(c))), Some(y)),
        _ => film_name(name),
    }
}

// ---------- the list ----------

#[derive(Clone, Copy)]
struct Span {
    at: u32,
    len: u16,
}

/// One film: a run of copies.
#[derive(Clone, Copy)]
pub struct Movie {
    title: Span,
    norm: Span,
    /// 0 when it isn't known.
    pub year: u16,
    /// Its place in a "Top 250" folder, or 0.
    pub rank: u8,
    /// A TV series: its copies are folders with seasons or episodes.
    pub series: bool,
    first: u32,
    many: u16,
}

#[derive(Clone, Copy)]
pub struct Copy {
    path: Span,
    root: u16,
    pub quality: u8,
    pub language: u8,
    tags: u8,
    /// One video, not a folder with the video in it.
    pub file: bool,
    /// When it was put there, in minutes since 1970; 0 when the server didn't say.
    pub added: u32,
}

/// A films folder on a server.
#[derive(Clone, Debug, PartialEq)]
pub struct Root {
    pub name: String,
    pub url: String,
    /// The address of the server it was found through.
    pub server: String,
    /// Holds TV series, not films.
    pub series: bool,
}

#[derive(Default)]
pub struct Library {
    text: String,
    norms: String,
    pub roots: Vec<Root>,
    pub movies: Vec<Movie>,
    copies: Vec<Copy>,
    /// When the servers were read.
    pub built: i64,
}

/// What reading the servers finds, before it is sorted into a list.
#[derive(Clone, Debug, PartialEq)]
struct Found {
    norm: String,
    title: String,
    year: u16,
    quality: u8,
    language: u8,
    tags: u8,
    rank: u8,
    file: bool,
    root: u16,
    url: String,
    added: u32,
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Filter {
    pub text: String,
    /// 0: any.
    pub quality: u8,
    pub language: u8,
    /// The first year of ten; 0: any.
    pub decade: u16,
    pub root: Option<u16>,
    /// A place in `GENRES` plus one; 0: any.
    pub genre: u8,
    /// Only copies with more than one sound language.
    pub dual: bool,
    /// TV series instead of films.
    pub series: bool,
    pub sort: Sort,
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Sort {
    #[default]
    Newest,
    Oldest,
    /// Last put on a server.
    Added,
    Name,
    /// By IMDb rating.
    Rated,
    /// Only films in a "Top 250" folder.
    Top,
}

impl Library {
    fn slice(text: &str, s: Span) -> &str {
        text.get(s.at as usize..s.at as usize + s.len as usize).unwrap_or("")
    }

    pub fn title(&self, m: &Movie) -> &str {
        Self::slice(&self.text, m.title)
    }

    pub fn copies(&self, m: &Movie) -> &[Copy] {
        self.copies.get(m.first as usize..m.first as usize + m.many as usize).unwrap_or(&[])
    }

    pub fn root(&self, c: &Copy) -> &Root {
        &self.roots[c.root as usize]
    }

    /// The copy's folder, or the video itself.
    pub fn url(&self, c: &Copy) -> String {
        format!("{}{}", self.root(c).url, Self::slice(&self.text, c.path))
    }

    /// "1080p · Hindi · Dual audio"
    pub fn about(c: &Copy) -> String {
        let mut v = vec![QUALITIES[c.quality as usize % QUALITIES.len()], language_name(c.language)];
        v.extend(TAGS.iter().enumerate().filter(|(i, _)| c.tags & (1 << i) != 0).map(|(_, t)| *t));
        v.retain(|s| !s.is_empty());
        v.join(" · ")
    }

    /// A name for a film that stays the same when the servers are read again.
    pub fn key(&self, m: &Movie) -> String {
        format!("{}:{}|{}", if m.series { 's' } else { 'f' }, Self::slice(&self.norms, m.norm), m.year)
    }

    /// Each of `keys`' place in `movies`.
    pub fn places(&self, keys: &[&str]) -> Vec<Option<u32>> {
        let mut out = vec![None; keys.len()];
        for (n, m) in (0u32..).zip(&self.movies) {
            let title = Self::slice(&self.norms, m.norm);
            for (k, o) in keys.iter().zip(&mut out) {
                if k.get(2..).and_then(|k| k.strip_prefix(title)).is_some_and(|r| r.starts_with('|')) && **k == self.key(m) {
                    *o = Some(n);
                }
            }
        }
        out
    }

    /// The film each address belongs to.
    pub fn holding(&self, urls: &[&str]) -> Vec<Option<u32>> {
        // Which of them lie in each films folder, and the rest of their address.
        let near: Vec<Vec<(usize, &str)>> =
            self.roots.iter().map(|r| urls.iter().enumerate().filter_map(|(i, u)| Some((i, u.strip_prefix(&r.url)?))).collect()).collect();
        let mut out = vec![None; urls.len()];
        for (n, m) in (0u32..).zip(&self.movies) {
            for c in self.copies(m) {
                let path = Self::slice(&self.text, c.path);
                for (i, _) in near[c.root as usize].iter().filter(|(_, u)| u.starts_with(path)) {
                    out[*i] = Some(n);
                }
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.movies.is_empty()
    }

    pub fn stale(&self) -> bool {
        // A clock that was wrong once mustn't keep the list for ever.
        !(0..FRESH).contains(&(crate::time::now() - self.built))
    }

    /// The saved text, whose films come sorted: each is one line, after the folders'.
    pub fn read(text: String) -> Option<Library> {
        let mut lib = Library::default();
        let mut at = 0;
        let mut last: Option<(Span, u16)> = None;
        for (n, raw) in text.split_inclusive('\n').enumerate() {
            let start = at;
            at += raw.len();
            let line = raw.trim_end_matches('\n');
            let mut f: Vec<&str> = line.split('\t').collect();
            if f.len() == 10 && f[0] == "F" {
                f.insert(9, "0");
            }
            match f[..] {
                [head, built] if n == 0 && head == HEAD => lib.built = built.parse().ok()?,
                // Without the dates: shown until the servers have been read again.
                [OLD_HEAD, _] if n == 0 => {}
                _ if n == 0 => return None,
                ["R", name, url, server] => {
                    lib.roots.push(Root { series: series_folder(name), name: name.into(), url: url.into(), server: server.into() })
                }
                ["F", title, year, q, l, t, rank, file, root, added, path] => {
                    let span = |s: &str| {
                        Some(Span {
                            at: u32::try_from(start + (s.as_ptr() as usize - raw.as_ptr() as usize)).ok()?,
                            len: s.len().try_into().ok()?,
                        })
                    };
                    let (Some(title_at), Some(path), Ok(year), Ok(root)) = (span(title), span(path), year.parse(), root.parse::<u16>())
                    else {
                        continue;
                    };
                    let small = |s: &str| s.parse::<u8>().unwrap_or(0);
                    if root as usize >= lib.roots.len() {
                        continue;
                    }
                    let first = lib.copies.len() as u32;
                    lib.copies.push(Copy {
                        path,
                        root,
                        quality: small(q).min(4),
                        language: small(l),
                        tags: small(t),
                        file: file == "1",
                        added: added.parse().unwrap_or(0),
                    });
                    let norm = norm(title);
                    let rank = small(rank);
                    let series = lib.roots[root as usize].series;
                    if let (Some((s, y)), Some(m)) = (last, lib.movies.last_mut()) {
                        if y == year && m.series == series && Self::slice(&lib.norms, s) == norm && m.many < u16::MAX {
                            m.many += 1;
                            m.rank = if m.rank == 0 { rank } else { m.rank };
                            continue;
                        }
                    }
                    let s = Span { at: lib.norms.len() as u32, len: norm.len() as u16 };
                    lib.norms += &norm;
                    lib.movies.push(Movie { title: title_at, norm: s, year, rank, series, first, many: 1 });
                    last = Some((s, year));
                }
                _ => {}
            }
        }
        lib.text = text;
        lib.norms.shrink_to_fit();
        lib.movies.shrink_to_fit();
        lib.copies.shrink_to_fit();
        Some(lib)
    }

    fn write(built: i64, roots: &[Root], mut found: Vec<Found>) -> String {
        let series = |f: &Found| roots[f.root as usize].series;
        found.sort_by(|a, b| (&a.norm, a.year, series(a), b.quality, &a.url).cmp(&(&b.norm, b.year, series(b), a.quality, &b.url)));
        let clean = |s: &str| s.replace(|c: char| c.is_control(), " ");
        let mut t = format!("{HEAD}\t{built}\n");
        for r in roots {
            t += &format!("R\t{}\t{}\t{}\n", clean(&r.name), clean(&r.url), clean(&r.server));
        }
        for f in &found {
            let path = f.url.strip_prefix(&roots[f.root as usize].url).unwrap_or(&f.url);
            t += &format!(
                "F\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                clean(&f.title),
                f.year,
                f.quality,
                f.language,
                f.tags,
                f.rank,
                u8::from(f.file),
                f.root,
                f.added,
                clean(path)
            );
        }
        t.shrink_to_fit();
        t
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The same list without what isn't on `servers` any more.
    pub fn only(&self, servers: &[Server]) -> Library {
        let mut keep = Vec::new();
        for m in &self.movies {
            let on = |c: &&Copy| servers.iter().any(|s| s.url == self.root(c).server);
            keep.extend(self.copies(m).iter().filter(on).map(|c| self.found(m, c)));
        }
        Library::read(Library::write(self.built, &self.roots, keep)).unwrap_or_default()
    }

    fn found(&self, m: &Movie, c: &Copy) -> Found {
        Found {
            norm: Self::slice(&self.norms, m.norm).into(),
            title: self.title(m).into(),
            year: m.year,
            quality: c.quality,
            language: c.language,
            tags: c.tags,
            rank: m.rank,
            file: c.file,
            root: c.root,
            url: self.url(c),
            added: c.added,
        }
    }

    /// The films that fit, as places in `movies`. Small slips in the words are forgiven, but only
    /// when nothing fits as typed.
    pub fn search(&self, f: &Filter, facts: &[Fact]) -> Vec<u32> {
        let want = norm(&f.text);
        let want: Vec<&str> = want.split_whitespace().collect();
        let copy = |c: &Copy| {
            (f.quality == 0 || c.quality == f.quality)
                && (f.language == 0 || c.language == f.language)
                && f.root.is_none_or(|r| c.root == r)
                && (!f.dual || c.tags & 0b11 != 0)
        };
        let genre = |i: u32| f.genre == 0 || facts.get(i as usize).is_some_and(|x| x.genres & (1 << (f.genre - 1)) != 0);
        let narrow = |m: &Movie| {
            m.series == f.series
                && (f.decade == 0 || m.year / 10 == f.decade / 10)
                && (f.sort != Sort::Top || m.rank > 0)
                && self.copies(m).iter().any(copy)
        };
        let find = |loose: bool| -> Vec<u32> {
            let fits = |m: &Movie| {
                let title = Self::slice(&self.norms, m.norm);
                want.iter().all(|w| {
                    title.contains(w)
                        || w.parse() == Ok(m.year) && m.year > 0
                        || self.copies(m).iter().any(|c| QUALITIES[c.quality as usize].eq_ignore_ascii_case(w))
                        || loose && w.len() > 3 && title.split(' ').any(|t| one_slip(w, t))
                })
            };
            (0u32..).zip(&self.movies).filter(|(i, m)| narrow(m) && genre(*i) && fits(m)).map(|(i, _)| i).collect()
        };
        let mut out = find(false);
        if out.is_empty() && !want.is_empty() {
            out = find(true);
        }
        // The list itself is in the order of names.
        match f.sort {
            Sort::Newest => out.sort_by_key(|&i| std::cmp::Reverse(self.movies[i as usize].year)),
            // What a server gave no date for comes last, the newest year first.
            Sort::Added => out.sort_by_cached_key(|&i| {
                let m = &self.movies[i as usize];
                std::cmp::Reverse((self.copies(m).iter().map(|c| c.added).max(), m.year))
            }),
            Sort::Oldest => {
                out.retain(|&i| self.movies[i as usize].year > 0);
                out.sort_by_key(|&i| self.movies[i as usize].year);
            }
            Sort::Top => out.sort_by_key(|&i| self.movies[i as usize].rank),
            Sort::Name => {}
            Sort::Rated => {
                let w = |i: u32| facts.get(i as usize).filter(|x| x.rating > 0).map_or(0.0, Fact::weight);
                out.retain(|&i| w(i) > 0.0);
                out.sort_by(|a, b| w(*b).total_cmp(&w(*a)));
            }
        }
        if !want.is_empty() {
            let all = want.join(" ");
            // Best first: the very title, then titles that start with it, then a word that does.
            out.sort_by_cached_key(|&i| {
                let t = Self::slice(&self.norms, self.movies[i as usize].norm);
                // "dark knight" means "The Dark Knight" too.
                if t == all {
                    return 0; // "heat" is "Heat" before "The Heat"
                }
                let t = t.strip_prefix("the ").filter(|_| !all.starts_with("the ")).unwrap_or(t);
                match t.strip_prefix(&all) {
                    Some("") => 1,
                    Some(rest) if rest.starts_with(' ') => 2,
                    _ if format!("{t} ").contains(&format!(" {all} ")) => 3,
                    Some(_) => 4,
                    None if t.contains(&format!(" {all}")) => 4,
                    None => 5,
                }
            });
        }
        out
    }

    /// Do any of the servers say when a film was added?
    pub fn dated(&self) -> bool {
        self.copies.iter().any(|c| c.added > 0)
    }

    /// The languages there are, by name.
    pub fn languages(&self) -> Vec<u8> {
        let mut seen = [false; 256];
        self.copies.iter().for_each(|c| seen[c.language as usize] = true);
        let mut v: Vec<u8> = (1..=255).filter(|&i| seen[i as usize]).collect();
        v.sort_by_key(|&i| language_name(i));
        v
    }
}

/// Is `a` one letter added, dropped, changed or swapped away from `b`?
fn one_slip(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let (x, y) = (&a[same..], &b[same..]);
    match (x, y) {
        ([], _) | (_, []) => true,
        _ if x.len() == y.len() => x[1..] == y[1..] || x.len() > 1 && x[0] == y[1] && x[1] == y[0] && x[2..] == y[2..],
        _ if x.len() > y.len() => x[1..] == *y,
        _ => *x == y[1..],
    }
}

// ---------- reading the servers ----------

/// How far it is, for the window; `stop` ends it early.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicUsize,
    pub known: AtomicUsize,
    pub stop: AtomicBool,
}

pub type List<'a> = &'a (dyn Fn(&Server, &str) -> Result<Vec<Item>, String> + Sync);

struct Job {
    root: u16,
    url: String,
    depth: u8,
    year: u16,
    language: u8,
}

/// Is this a folder of films? Its name says so.
fn films_folder(name: &str) -> bool {
    let has = |list: &[&str]| words(name).any(|w| list.contains(&w.as_str()));
    has(&["movie", "movies", "film", "films", "cinema"]) && !has(&["series", "games", "music", "songs"])
}

/// Or of TV series?
fn series_folder(name: &str) -> bool {
    let has = |list: &[&str]| words(name).any(|w| list.contains(&w.as_str()));
    has(&["series", "serials", "dramas"]) && !has(&["games", "music", "songs", "tutorial", "tutorials"])
}

fn is_video(i: &Item) -> bool {
    !i.dir && kinds::of(Path::new(&i.name), false) == Kind::Video
}

/// One request at a time isn't always answered: a second try, a moment later.
fn read(list: List, server: &Server, url: &str, p: &Progress) -> Option<Vec<Item>> {
    if p.stop.load(Relaxed) {
        return None;
    }
    let got = list(server, url).or_else(|_| {
        std::thread::sleep(std::time::Duration::from_millis(if cfg!(test) { 0 } else { 1500 }));
        list(server, url)
    });
    p.done.fetch_add(1, Relaxed);
    got.ok()
}

/// The folders of films and series on a server: found by name, near the top. A server without any is taken
/// as one folder of films.
fn roots(list: List, server: &Server, p: &Progress) -> Option<Vec<Root>> {
    let last = |url: &str| crate::watch::decode(url.trim_end_matches('/').rsplit('/').next().unwrap_or(""));
    let new = |name: String, url: String| Root { series: series_folder(&name), name, url, server: server.url.clone() };
    let own = || new(last(&server.url), server.url.clone());
    let ours = |name: &str| films_folder(name) || series_folder(name);
    if ours(&last(&server.url)) {
        return Some(vec![own()]);
    }
    let mut out: Vec<Root> = Vec::new();
    let mut level = vec![server.url.clone()];
    for depth in 0..3 {
        let mut next = Vec::new();
        for url in &level {
            p.known.fetch_add(1, Relaxed);
            let items = match read(list, server, url, p) {
                Some(i) => i,
                None if depth == 0 => return None,
                None => continue,
            };
            let (films, rest): (Vec<Item>, Vec<Item>) =
                items.into_iter().filter(|i| i.dir).partition(|i| ours(&i.name) || ours(&last(&i.url)));
            out.extend(films.into_iter().map(|i| new(i.name, i.url)));
            next.extend(rest.into_iter().take(12).map(|i| i.url));
        }
        if !out.is_empty() {
            break;
        }
        level = next;
        level.truncate(12);
    }
    if out.is_empty() {
        out.push(own());
    }
    Some(out)
}

/// Sorts a folder's items into films and folders to look into.
fn classify(root: &Root, job: &Job, items: Vec<Item>) -> (Vec<Found>, Vec<Job>) {
    let (mut films, mut next) = (Vec::new(), Vec::new());
    for i in items {
        // Nothing outside the films folder, and no way back up.
        if !i.url.starts_with(&root.url) || i.url.len() <= root.url.len() || !i.dir && !is_video(&i) {
            continue;
        }
        let go = |year: u16, language: u8| Job { root: job.root, url: i.url.clone(), depth: job.depth + 1, year, language };
        if i.dir && job.depth < DEEP {
            if let Some((from, to)) = year_group(&i.name) {
                next.push(go(if from == to { to } else { 0 }, job.language));
                continue;
            }
            let plain = !has_year(&i.name) && quality(&i.name) == 0;
            // "Japanese Language", "Satyajit Ray Films"
            if job.depth == 0 && plain {
                let l = language(&i.name);
                next.push(go(job.year, if l > 0 { l } else { job.language }));
                continue;
            }
            if !root.series && is_collection(&i.name) {
                next.push(go(job.year, job.language));
                continue;
            }
        }
        let top = root.name.to_lowercase().contains("top");
        let (rank, name) = rank(&i.name);
        let (title, year) = if root.series { series_name(name) } else { film_name(name) };
        // Only what comes after the title: "The French Dispatch" isn't in French.
        let said = language(i.name.get(i.name.len().min(title.len())..).unwrap_or(""));
        films.push(Found {
            norm: norm(&title),
            title,
            year: year.unwrap_or(job.year),
            quality: quality(&i.name),
            language: if said > 0 { said } else { job.language },
            tags: tags(&i.name),
            rank: if top { rank } else { 0 },
            file: !i.dir,
            root: job.root,
            url: i.url,
            added: (i.added / 60).try_into().unwrap_or(0),
        });
    }
    (films, next)
}

/// Reads all servers (blocking). A folder that can't be read keeps what `old` had in it. None
/// when it was stopped or nothing could be reached.
pub fn build(servers: &[Server], old: &Library, list: List, p: &Progress) -> Option<Library> {
    let mut all: Vec<Root> = Vec::new();
    let mut missed: Vec<String> = Vec::new();
    for s in servers {
        match roots(list, s, p) {
            Some(r) => all.extend(r),
            // The whole server is away today.
            None => {
                let kept: Vec<Root> = old.roots.iter().filter(|r| r.server == s.url).cloned().collect();
                missed.extend(kept.iter().map(|r| r.url.clone()));
                all.extend(kept);
            }
        }
    }
    // The same folder twice, or one inside another, is read once.
    let urls: Vec<String> = all.iter().map(|r| r.url.clone()).collect();
    let mut i = 0;
    all.retain(|r| {
        i += 1;
        !urls.iter().enumerate().any(|(k, u)| r.url.starts_with(u) && (u.len() < r.url.len() || k < i - 1))
    });
    all.truncate(500);
    let by_server = |r: &Root| servers.iter().find(|s| s.url == r.server);
    let mut level: Vec<Job> = (0u16..)
        .zip(&all)
        .filter(|(_, r)| !missed.contains(&r.url))
        .map(|(n, r)| Job { root: n, url: r.url.clone(), depth: 0, year: 0, language: language(&r.name) })
        .collect();
    let mut found: Vec<Found> = Vec::new();
    let mut asked = 0;
    while !level.is_empty() && asked < MOST_FOLDERS && found.len() < MOST_COPIES {
        asked += level.len();
        p.known.fetch_add(level.len(), Relaxed);
        let (at, got) = (AtomicUsize::new(0), Mutex::new((Vec::new(), Vec::new(), Vec::new())));
        std::thread::scope(|s| {
            for _ in 0..WORKERS.min(level.len()) {
                s.spawn(|| {
                    while let Some(job) = level.get(at.fetch_add(1, Relaxed)) {
                        let root = &all[job.root as usize];
                        let items = by_server(root).and_then(|s| read(list, s, &job.url, p));
                        let part = items.map(|i| classify(root, job, i));
                        let mut g = got.lock().unwrap_or_else(|e| e.into_inner());
                        match part {
                            Some((f, n)) => {
                                g.0.extend(f);
                                g.1.extend(n);
                            }
                            None => g.2.push(job.url.clone()),
                        }
                    }
                });
            }
        });
        if p.stop.load(Relaxed) {
            return None;
        }
        let (f, n, m) = got.into_inner().unwrap_or_else(|e| e.into_inner());
        found.extend(f);
        missed.extend(m);
        level = n;
    }
    if !missed.is_empty() {
        for m in &old.movies {
            for c in old.copies(m) {
                let mut f = old.found(m, c);
                if !missed.iter().any(|u| f.url.starts_with(u)) {
                    continue;
                }
                if let Some(n) = all.iter().position(|r| f.url.starts_with(&r.url)) {
                    f.root = n as u16;
                    found.push(f);
                }
            }
        }
    }
    let mut seen = HashSet::new();
    found.retain(|f| seen.insert(f.url.clone()));
    drop(seen);
    (!found.is_empty()).then(|| Library::read(Library::write(crate::time::now(), &all, found))).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(at: &str, name: &str) -> Item {
        Item { name: name.into(), url: format!("{at}{}/", name.replace(' ', "%20")), dir: true, size: None, added: 0 }
    }

    fn file(at: &str, name: &str) -> Item {
        Item { name: name.into(), url: format!("{at}{}", name.replace(' ', "%20")), dir: false, size: Some(9), added: 0 }
    }

    fn server(url: &str) -> Server {
        Server { name: "s".into(), url: url.into(), user: String::new(), password: String::new() }
    }

    fn fake(_: &Server, url: &str) -> Result<Vec<Item>, String> {
        let names: &[&str] = match url {
            "http://a/" => &["English Movies", "Hindi Movies", "PC Games"],
            "http://a/English%20Movies/" => &["(1995)", "(1960-1994)", "DC Universe Collection (2005-2017)", "Japanese Language", "x.txt"],
            "http://a/English%20Movies/(1995)/" => {
                &["Heat (1995) 720p", "Heat (1995) 1080p [Dual Audio]", "Ace Ventura-When Nature Calls (1995) 720p"]
            }
            "http://a/English%20Movies/(1960-1994)/" => &["Alien (1979) 1080p"],
            "http://a/English%20Movies/DC%20Universe%20Collection%20(2005-2017)/" => {
                &["Batman Begins (2005)", "Man.of.Steel.2013.1080p.mkv"]
            }
            "http://a/English%20Movies/Japanese%20Language/" => &["Ikiru (1952)"],
            "http://a/Hindi%20Movies/" => &["2001"],
            "http://a/Hindi%20Movies/2001/" => &["Lagaan 720p"],
            _ => return Err("gone".into()),
        };
        Ok(names.iter().map(|n| if n.ends_with(".mkv") || n.ends_with(".txt") { file(url, n) } else { dir(url, n) }).collect())
    }

    fn titles(l: &Library, f: &Filter) -> Vec<String> {
        l.search(f, &[]).iter().map(|&i| l.title(&l.movies[i as usize]).to_string()).collect()
    }

    #[test]
    fn reads_servers_into_one_list() {
        let p = Progress::default();
        let l = build(&[server("http://a/")], &Library::default(), &fake, &p).unwrap();
        assert_eq!(l.roots.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["English Movies", "Hindi Movies"]);
        assert_eq!(l.movies.len(), 7);
        let heat = l.movies.iter().find(|m| l.title(m) == "Heat").unwrap();
        let c = l.copies(heat);
        assert_eq!((heat.year, c.len(), Library::about(&c[0])), (1995, 2, "1080p · English · Dual audio".into()));
        assert_eq!(l.url(&c[1]), "http://a/English%20Movies/(1995)/Heat%20(1995)%20720p/");
        let find = |t: &str| l.movies.iter().find(|m| l.title(m) == t).unwrap();
        assert_eq!(find("Lagaan").year, 2001, "the year of its folder");
        assert_eq!(language_name(l.copies(find("Ikiru"))[0].language), "Japanese");
        assert!(l.copies(find("Man of Steel"))[0].file);
        find("Ace Ventura: When Nature Calls");
        // Saved and read again, it's the same.
        let again = Library::read(l.text().to_string()).unwrap();
        assert_eq!(titles(&again, &Filter::default()), titles(&l, &Filter::default()));
        assert_eq!(titles(&l, &Filter::default())[0], "Man of Steel", "the newest first");
    }

    #[test]
    fn searches_and_filters() {
        let l = build(&[server("http://a/")], &Library::default(), &fake, &Progress::default()).unwrap();
        let text = |t: &str| titles(&l, &Filter { text: t.into(), ..Default::default() });
        assert_eq!(text("ace.ventura"), ["Ace Ventura: When Nature Calls"]);
        assert_eq!(text("batmen begins"), ["Batman Begins"], "a small slip");
        assert_eq!(text("1995 1080p"), ["Heat"]);
        assert!(text("nothing here").is_empty());
        let hindi = l.languages().into_iter().find(|&i| language_name(i) == "Hindi").unwrap();
        assert_eq!(titles(&l, &Filter { language: hindi, ..Default::default() }), ["Lagaan"]);
        assert_eq!(titles(&l, &Filter { decade: 1970, ..Default::default() }), ["Alien"]);
        assert_eq!(titles(&l, &Filter { dual: true, ..Default::default() }), ["Heat"]);
        let oldest = titles(&l, &Filter { sort: Sort::Oldest, ..Default::default() });
        assert_eq!((oldest[0].as_str(), oldest.last().unwrap().as_str()), ("Ikiru", "Man of Steel"));
    }

    #[test]
    fn says_which_copy_is_which() {
        assert_eq!(compare(&[(2, 900), (3, 2000), (1, 700)]), ["", "Best picture", "Lightest"]);
        assert_eq!(compare(&[(2, 900), (3, 800)]), ["", "Best picture, and lightest"]);
        assert_eq!(compare(&[(2, 0), (3, 800)]), ["", "Best picture"]);
        assert_eq!((compare(&[(2, 5), (2, 5)]), compare(&[(3, 9)]), compare(&[])), (vec!["", ""], vec![""], vec![]));
        assert_eq!(
            [(1920., 800.), (1280., 534.), (720., 480.), (3840., 1600.), (1440., 1080.), (0., 0.)].map(|(w, h)| measured(w, h)),
            [3, 2, 1, 4, 3, 0]
        );
    }

    #[test]
    fn the_last_added_comes_first() {
        let fake = |_: &Server, url: &str| -> Result<Vec<Item>, String> {
            let on = |n: &str, day: i64| Item { added: day * 86_400, ..dir(url, n) };
            Ok(match url {
                "http://b/" => vec![dir(url, "Movies")],
                "http://b/Movies/" => {
                    vec![
                        on("Old (1980) 720p", 20_000),
                        on("Old (1980) 1080p", 20_500),
                        on("New (2026) 720p", 20_100),
                        on("None (2025) 720p", 0),
                    ]
                }
                _ => return Err("gone".into()),
            })
        };
        let l = build(&[server("http://b/")], &Library::default(), &fake, &Progress::default()).unwrap();
        let f = Filter { sort: Sort::Added, ..Default::default() };
        assert_eq!(titles(&l, &f), ["Old", "New", "None"], "by a film's newest copy");
        let again = Library::read(l.text().to_string()).unwrap();
        assert!(again.dated() && titles(&again, &f) == titles(&l, &f), "kept in the file");
    }

    #[test]
    fn the_closest_title_comes_first() {
        let fake = |_: &Server, url: &str| -> Result<Vec<Item>, String> {
            let names = [
                "Batman The Dark Knight Returns (2013) 720p",
                "The Dark Knight Rises (2012) 720p",
                "The Dark Knight (2008) 720p",
                "Dark Knightmare (2020) 720p",
                "Heat (1995) 720p",
                "The Heat (2013) 720p",
            ];
            Ok(match url {
                "http://b/" => vec![dir(url, "Movies")],
                "http://b/Movies/" => names.iter().map(|n| dir(url, n)).collect(),
                _ => return Err("gone".into()),
            })
        };
        let l = build(&[server("http://b/")], &Library::default(), &fake, &Progress::default()).unwrap();
        let got = titles(&l, &Filter { text: "dark knight".into(), ..Default::default() });
        assert_eq!(got, ["The Dark Knight", "The Dark Knight Rises", "Batman The Dark Knight Returns", "Dark Knightmare"]);
        assert_eq!(titles(&l, &Filter { text: "heat".into(), ..Default::default() }), ["Heat", "The Heat"]);
    }

    #[test]
    fn series_are_their_own_list() {
        let fake = |_: &Server, url: &str| -> Result<Vec<Item>, String> {
            Ok(match url {
                "http://b/" => vec![dir(url, "TV Series"), dir(url, "Movies")],
                "http://b/TV%20Series/" => vec![dir(url, "TV Series A - L")],
                "http://b/TV%20Series/TV%20Series%20A%20-%20L/" => {
                    vec![
                        dir(url, "Dark (TV Series 2017–2020) 1080p [Dual Audio]"),
                        dir(url, "The Complete Fix (TV Series 2020– ) 720p"),
                        dir(url, "Heat (TV Series 1995) 720p"),
                    ]
                }
                "http://b/Movies/" => vec![dir(url, "Heat (1995) 720p")],
                _ => return Err("gone".into()),
            })
        };
        let l = build(&[server("http://b/")], &Library::default(), &fake, &Progress::default()).unwrap();
        assert_eq!(titles(&l, &Filter { series: true, sort: Sort::Name, ..Default::default() }), ["Dark", "Heat", "The Complete Fix"]);
        assert_eq!(titles(&l, &Filter::default()), ["Heat"]);
        let dark = l.movies.iter().find(|m| l.title(m) == "Dark").unwrap();
        assert_eq!((dark.year, l.key(dark).as_str()), (2017, "s:dark|2017"));
        assert_eq!(l.places(&["s:heat|1995", "f:heat|1995", "x", ""]).iter().flatten().count(), 2);
        let inside = format!("{}S1/e1.mkv", l.url(&l.copies(dark)[0]));
        let held = l.holding(&[&inside, "http://c/x.mkv"]);
        assert_eq!((held[0].map(|n| l.title(&l.movies[n as usize])), held[1]), (Some("Dark"), None));
    }

    #[test]
    fn a_folder_that_fails_keeps_its_films() {
        let old = build(&[server("http://a/")], &Library::default(), &fake, &Progress::default()).unwrap();
        let half = |s: &Server, u: &str| if u.contains("(1995)") { Err("busy".into()) } else { fake(s, u) };
        assert_eq!(build(&[server("http://a/")], &old, &half, &Progress::default()).unwrap().movies.len(), 7);
        let away = |_: &Server, _: &str| Err("away".to_string());
        assert_eq!(build(&[server("http://a/")], &old, &away, &Progress::default()).unwrap().movies.len(), 7);
        assert!(build(&[server("http://a/")], &Library::default(), &away, &Progress::default()).is_none());
        assert!(old.only(&[]).is_empty());
    }

    #[test]
    fn names() {
        assert_eq!(year_group("(1995) & Before"), Some((0, 1995)));
        assert_eq!(year_group("(2026) 1080p"), Some((2026, 2026)));
        assert_eq!(year_group("(1960-1994)"), Some((1960, 1994)));
        assert_eq!(year_group("Heat (1995)"), None);
        assert!(is_collection("Alfred Hitchcock-Complete Filmography (1922-1976)") && !is_collection("The Complete Life (2001)"));
        assert_eq!(colons("Spider-Man"), "Spider-Man");
        assert_eq!(colons("The Amazing Spider-Man"), "The Amazing Spider-Man");
        assert_eq!(film_name(rank("16 - Spider-Man - Homecoming (2017) 1080p").1).0, "Spider-Man: Homecoming");
        assert_eq!(film_name("0.0 Mhz (2019) 720p").0, "0.0 Mhz");
        assert_eq!(film_name("10x10 (2018) 720p [Dual Audio]"), ("10x10".into(), Some(2018)));
        assert_eq!(film_name("Das Boot (The Boat) (1981) 1080p"), ("Das Boot (The Boat)".into(), Some(1981)));
        assert_eq!(film_name("Chennai 600028 (2007) 720p (Tamil)"), ("Chennai 600028".into(), Some(2007)));
        assert_eq!(rank("12. The Godfather (1972)"), (12, "The Godfather (1972)"));
        assert_eq!(rank("300 (2006)"), (0, "300 (2006)"));
        assert_eq!(norm("Amélie & the  L'Été!"), "amelie and the lete");
        assert!(one_slip("interstelar", "interstellar") && one_slip("haet", "heat") && !one_slip("heat", "hero"));
    }

    #[test]
    fn junk_does_not_panic() {
        for t in ["", "x", "tidyfold-films 1\tz", "tidyfold-films 1\t5\nF\ta\t1\t9\t999\t9\t9\t1\t7\tq\nF\n\t\t\n"] {
            if let Some(l) = Library::read(t.into()) {
                l.search(&Filter { text: "a".into(), ..Default::default() }, &[]);
            }
        }
        for n in ["-", "--a", "(", "()", "১২. ছবি", "é-", "(19", "4K"] {
            let _ = (film_name(n), year_group(n), is_collection(n), rank(n), quality(n), tags(n));
        }
    }

    /// `TIDYFOLD_REAL=<file of "url-name TAB year TAB title">`: compares with another reader.
    #[test]
    fn against_real_names() {
        let Ok(text) = std::env::var("TIDYFOLD_REAL").map(|f| std::fs::read_to_string(f).unwrap()) else { return };
        let (mut same, mut all) = (0, 0);
        for l in text.lines() {
            let f: Vec<&str> = l.split('\t').collect();
            let (t, y) = film_name(rank(f[0]).1);
            all += 1;
            if norm(&t) == norm(f[2]) && y.unwrap_or(0) == f[1].parse().unwrap_or(0) {
                same += 1;
            } else if all % 7 == 0 {
                println!("{} => {t} {y:?} | {} {}", f[0], f[2], f[1]);
            }
        }
        println!("same {same} of {all}");
    }
}
