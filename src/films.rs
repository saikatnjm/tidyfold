//! The optional film library: a video file's name becomes a title, year, poster and IMDb rating
//! (from OMDb), and subtitles can be fetched for it (from OpenSubtitles.com). Nothing here goes
//! online unless the person turns it on and pastes in their own free keys.
//!
//! Like the update check, it asks through the system's own `curl`, so the app carries no network
//! code. Keys, addresses and headers go to curl on its input, never on its command line, where
//! other programs could read them.
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------------------------

/// Just enough JSON to read what OMDb, OpenSubtitles and mpv send.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

/// Deeper than any real answer, shallow enough that junk can't overflow the stack.
const MAX_DEPTH: usize = 64;

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(o) => o.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn at(&self, i: usize) -> Option<&Json> {
        self.items().get(i)
    }

    pub fn str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn num(&self) -> Option<f64> {
        match self {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub fn items(&self) -> &[Json] {
        match self {
            Json::Arr(a) => a,
            _ => &[],
        }
    }

    pub fn bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

/// The whole text as one JSON value, or None if anything about it is wrong.
pub fn parse(text: &str) -> Option<Json> {
    let mut p = Parser { s: text, i: 0 };
    let v = p.value(0)?;
    p.space();
    (p.i == text.len()).then_some(v)
}

struct Parser<'a> {
    s: &'a str,
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.as_bytes().get(self.i).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        let yes = self.peek() == Some(c);
        self.i += usize::from(yes);
        yes
    }

    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.space();
        match self.peek()? {
            b'{' => {
                self.i += 1;
                let mut out = Vec::new();
                self.space();
                if self.eat(b'}') {
                    return Some(Json::Obj(out));
                }
                loop {
                    self.space();
                    let k = self.string()?;
                    self.space();
                    if !self.eat(b':') {
                        return None;
                    }
                    out.push((k, self.value(depth + 1)?));
                    self.space();
                    if self.eat(b'}') {
                        return Some(Json::Obj(out));
                    }
                    if !self.eat(b',') {
                        return None;
                    }
                }
            }
            b'[' => {
                self.i += 1;
                let mut out = Vec::new();
                self.space();
                if self.eat(b']') {
                    return Some(Json::Arr(out));
                }
                loop {
                    out.push(self.value(depth + 1)?);
                    self.space();
                    if self.eat(b']') {
                        return Some(Json::Arr(out));
                    }
                    if !self.eat(b',') {
                        return None;
                    }
                }
            }
            b'"' => self.string().map(Json::Str),
            b'-' | b'0'..=b'9' => self.number(),
            _ => {
                for (word, v) in [("true", Json::Bool(true)), ("false", Json::Bool(false)), ("null", Json::Null)] {
                    if self.s.as_bytes()[self.i..].starts_with(word.as_bytes()) {
                        self.i += word.len();
                        return Some(v);
                    }
                }
                None
            }
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.i;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.i += 1;
        }
        self.i - start
    }

    fn number(&mut self) -> Option<Json> {
        let start = self.i;
        self.eat(b'-');
        let zero = self.peek() == Some(b'0');
        let n = self.digits();
        if n == 0 || (zero && n > 1) {
            return None;
        }
        if self.eat(b'.') && self.digits() == 0 {
            return None;
        }
        if self.eat(b'e') || self.eat(b'E') {
            let _ = self.eat(b'+') || self.eat(b'-');
            if self.digits() == 0 {
                return None;
            }
        }
        let v: f64 = self.s.get(start..self.i)?.parse().ok()?;
        v.is_finite().then_some(Json::Num(v))
    }

    fn hex4(&mut self) -> Option<u32> {
        let h = self.s.get(self.i..self.i + 4)?;
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.i += 4;
        u32::from_str_radix(h, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        if !self.eat(b'"') {
            return None;
        }
        let mut out = String::new();
        loop {
            let c = self.s.get(self.i..)?.chars().next()?;
            self.i += c.len_utf8();
            match c {
                '"' => return Some(out),
                '\\' => {
                    let e = self.peek()?;
                    self.i += 1;
                    out.push(match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let mut n = self.hex4()?;
                            if (0xD800..0xDC00).contains(&n) {
                                // the first half of a pair: the second must follow
                                if !(self.eat(b'\\') && self.eat(b'u')) {
                                    return None;
                                }
                                let low = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&low) {
                                    return None;
                                }
                                n = 0x10000 + ((n - 0xD800) << 10) + (low - 0xDC00);
                            }
                            char::from_u32(n)?
                        }
                        _ => return None,
                    });
                }
                c if c < ' ' => return None,
                c => out.push(c),
            }
        }
    }
}

impl std::fmt::Display for Json {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let list = |items: Vec<String>| items.join(",");
        match self {
            Json::Null => write!(f, "null"),
            Json::Bool(b) => write!(f, "{b}"),
            Json::Num(n) => write!(f, "{n}"),
            Json::Str(s) => write!(f, "{}", json_string(s)),
            Json::Arr(a) => write!(f, "[{}]", list(a.iter().map(Json::to_string).collect())),
            Json::Obj(o) => write!(f, "{{{}}}", list(o.iter().map(|(k, v)| format!("{}:{v}", json_string(k))).collect())),
        }
    }
}

/// `s` as a JSON string, quotes and all.
pub fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------------------------------------
// File names
// ---------------------------------------------------------------------------------------------

/// What a video file's name says it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Name {
    pub title: String,
    pub year: Option<u16>,
    pub season: Option<u16>,
    pub episode: Option<u16>,
}

/// Words that are never part of a title: everything from the first one on describes the copy.
const TAGS: &[&str] = &[
    "480p", "576p", "720p", "1080p", "1080i", "2160p", "4k", "uhd", "bluray", "blu-ray", "bdrip", "brrip", "bdremux", "remux", "webrip",
    "web-dl", "webdl", "hdrip", "hdtv", "dvdrip", "dvdscr", "hdcam", "camrip", "x264", "x265", "h264", "h265", "hevc", "xvid", "divx",
    "10bit",
];

const EXTENSIONS: &[&str] =
    &["mkv", "mp4", "avi", "mov", "wmv", "m4v", "mpg", "mpeg", "ts", "m2ts", "webm", "flv", "ogv", "3gp", "vob", "divx", "iso", "srt"];

struct Token {
    text: String,
    bracketed: bool,
}

fn tokens(s: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut depth = 0u32;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let open = matches!(c, '(' | '[' | '{' | '【' | '（');
        let close = matches!(c, ')' | ']' | '}' | '】' | '）');
        // "Dr. Strangelove" keeps its dot; in "Strangelove.1964" the dot is a space
        let dot = c == '.' && chars.peek().is_some_and(|&n| n != ' ');
        if open || close || c.is_whitespace() || c == '_' || dot {
            if !word.is_empty() {
                out.push(Token { text: std::mem::take(&mut word), bracketed: depth > 0 });
            }
            if open {
                depth = depth.saturating_add(1);
            } else if close {
                depth = depth.saturating_sub(1);
            }
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        out.push(Token { text: word, bracketed: depth > 0 });
    }
    out.retain(|t| !matches!(t.text.as_str(), "-" | "–" | "—" | "|"));
    out
}

/// A year a film could have. The upper end leaves "Blade Runner 2049" its number.
fn as_year(t: &str) -> Option<u16> {
    if t.len() != 4 || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    t.parse().ok().filter(|y| (1888..=2035).contains(y))
}

/// Splits "05rest" into (5, "rest"), for one to `max` digits.
fn leading_number(s: &str, max: usize) -> Option<(u16, &str)> {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    if n == 0 || n > max {
        return None;
    }
    Some((s[..n].parse().ok()?, &s[n..]))
}

/// "S02E05", "S02E05E06", "2x05".
fn season_episode(t: &str) -> Option<(u16, u16)> {
    let t = t.to_ascii_lowercase();
    if let Some(rest) = t.strip_prefix('s') {
        let (s, rest) = leading_number(rest, 2)?;
        let (e, _) = leading_number(rest.strip_prefix('e').or_else(|| rest.strip_prefix("-e"))?, 3)?;
        return Some((s, e));
    }
    let (s, rest) = leading_number(&t, 2)?;
    let rest = rest.strip_prefix('x')?;
    let (e, after) = leading_number(rest, 3)?;
    // two digits at least, so "4x4" stays a title
    (rest.len() - after.len() >= 2 && (after.is_empty() || after.starts_with('-'))).then_some((s, e))
}

/// Where the episode marker starts, with season and episode.
fn find_episode(t: &[Token]) -> Option<(usize, u16, u16)> {
    let number = |s: &str| leading_number(s, 3).filter(|(_, rest)| rest.is_empty()).map(|(n, _)| n);
    for i in 0..t.len() {
        if let Some((s, e)) = season_episode(&t[i].text) {
            return Some((i, s, e));
        }
        let word = t[i].text.to_ascii_lowercase();
        let next = |k: usize| t.get(i + k).map(|x| x.text.to_ascii_lowercase()).unwrap_or_default();
        // "S02 E05"
        if let (Some(s), Some(e)) = (word.strip_prefix('s').and_then(number), next(1).strip_prefix('e').and_then(number)) {
            return Some((i, s, e));
        }
        // "Season 2 Episode 5"
        if word == "season" && next(2) == "episode" {
            if let (Some(s), Some(e)) = (number(&next(1)), number(&next(3))) {
                return Some((i, s, e));
            }
        }
    }
    None
}

fn is_tag(t: &str) -> bool {
    let t = t.to_lowercase();
    TAGS.contains(&t.as_str()) || t.split_once('-').is_some_and(|(first, _)| TAGS.contains(&first))
}

/// Drops what download sites put in front: "[Site.com] ", "www.site.com - ".
fn without_site(stem: &str) -> &str {
    let mut s = stem.trim();
    if s.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("www.")) {
        if let Some((_, rest)) = s.split_once(" - ").or_else(|| s.split_once(' ')).or_else(|| s.split_once('_')) {
            s = rest.trim();
        }
    }
    while let Some(open) = s.chars().next().filter(|c| matches!(c, '[' | '【')) {
        let close = if open == '[' { ']' } else { '】' };
        let Some((_, rest)) = s.split_once(close) else { break };
        let rest = rest.trim_start_matches([' ', '.', '_', '-']);
        // "[REC].2007": the bracket is the title when only a year or tags follow it
        let next = tokens(rest);
        if next.first().is_none_or(|t| as_year(&t.text).is_some() || is_tag(&t.text)) {
            break;
        }
        s = rest;
    }
    s
}

/// Reads "Inception.2010.1080p.BluRay.x264-GRP.mkv" as Inception, 2010.
pub fn read_name(file_name: &str) -> Name {
    let stem = match file_name.rsplit_once('.') {
        Some((stem, ext)) if EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e)) => stem,
        _ => file_name,
    };
    let t = tokens(without_site(stem));
    let episode = find_episode(&t);
    let tag = t.iter().enumerate().skip(1).find(|(_, x)| is_tag(&x.text)).map(|(i, _)| i);
    let mut end = episode.map_or(t.len(), |e| e.0).min(tag.unwrap_or(t.len()));

    // A year in brackets is certainly the year; otherwise the last one, so "1917 2019" keeps its
    // title. A number that opens the name is a title, not a year.
    let years = || (0..end).filter_map(|i| as_year(&t[i].text).map(|y| (i, y)));
    let found = years().rfind(|&(i, _)| t[i].bracketed).or_else(|| years().rfind(|&(i, _)| i > 0));
    let mut start = 0;
    if let Some((i, _)) = found {
        if i == 0 {
            start = 1; // "(1999) The Matrix"
        } else {
            end = i;
        }
    }

    let mut words = Vec::new();
    for (i, x) in t.iter().enumerate().take(end).skip(start) {
        // later brackets are notes ("[Dual Audio]"), except which country's show it is
        let note = x.bracketed && i > start && !t[start].bracketed && !matches!(x.text.as_str(), "US" | "UK");
        if !note {
            words.push(x.text.as_str());
        }
    }
    while words.len() > 1 && words.last().is_some_and(|w| ["extended", "unrated", "remastered", "repack"].contains(&&*w.to_lowercase())) {
        words.pop();
    }
    Name { title: words.join(" "), year: found.map(|f| f.1), season: episode.map(|e| e.1), episode: episode.map(|e| e.2) }
}

// ---------------------------------------------------------------------------------------------
// curl
// ---------------------------------------------------------------------------------------------

const MAX_ANSWER: usize = 2 * 1024 * 1024;
const MAX_FILE: usize = 5 * 1024 * 1024;

fn agent() -> String {
    format!("Tidyfold v{}", option_env!("CARGO_PKG_VERSION").unwrap_or("0"))
}

/// A value for curl's config file, quoted so nothing in it can start a new option.
fn quoted(v: &str) -> String {
    let mut out = String::from("\"");
    for c in v.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{b}' => out.push_str("\\v"),
            '\0' => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A pasted key, trimmed; None if it couldn't be one (a line break in it would add headers).
fn clean_key(key: &str) -> Option<&str> {
    let k = key.trim();
    (!k.is_empty() && k.len() <= 200 && k.bytes().all(|b| b.is_ascii_graphic())).then_some(k)
}

fn config(url: &str, headers: &[String], body: Option<&str>) -> String {
    let mut c = String::from(
        "silent\ngloboff\nlocation\nmax-redirs = 5\nproto = \"=https\"\nproto-redir = \"=https\"\n\
         connect-timeout = 10\nmax-time = 30\nwrite-out = \"\\n%{http_code}\"\n",
    );
    c += &format!("user-agent = {}\nurl = {}\n", quoted(&agent()), quoted(url));
    for h in headers {
        c += &format!("header = {}\n", quoted(h));
    }
    if let Some(b) = body {
        // stay a POST if the server redirects
        c += &format!("data = {}\npost301\npost302\n", quoted(b));
    }
    c
}

/// Splits curl's output into the status it was told to print last, and the body before it.
fn split_status(mut out: Vec<u8>) -> Option<(u16, Vec<u8>)> {
    let at = out.iter().rposition(|&b| b == b'\n')?;
    let status = std::str::from_utf8(&out[at + 1..]).ok()?.parse().ok()?;
    out.truncate(at);
    Some((status, out))
}

/// One request, for the few places that need more than [`fetch`] gives.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub url: &'a str,
    pub headers: &'a [String],
    pub body: Option<&'a str>,
    pub max: usize,
    pub secs: u32,
}

impl<'a> Request<'a> {
    pub fn new(url: &'a str) -> Request<'a> {
        Request { url, headers: &[], body: None, max: MAX_ANSWER, secs: 30 }
    }
}

fn fetch(url: &str, headers: &[String], body: Option<&str>, max: usize) -> Option<(u16, Vec<u8>)> {
    request(&Request { headers, body, max, ..Request::new(url) })
}

/// Runs a request (blocking). Reads at most `max` bytes, whatever the server claims.
pub fn request(r: &Request) -> Option<(u16, Vec<u8>)> {
    let max = r.max;
    // curl takes the last of two settings.
    let more = format!("max-time = {}\ncompressed\n", r.secs);
    let text = config(r.url, r.headers, r.body) + &more;
    let mut c = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    // -q first: the person's own .curlrc stays out of it
    c.args(["-q", "-K", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // no console window
    let mut child = c.spawn().ok()?;
    // dropping the pipe after writing tells curl the config is complete
    let sent = child.stdin.take().is_some_and(|mut i| i.write_all(text.as_bytes()).is_ok());
    let mut out = Vec::new();
    let limit = max as u64 + 5; // room for the status line
    let read = child.stdout.take().is_some_and(|o| o.take(limit).read_to_end(&mut out).is_ok());
    let too_big = out.len() as u64 >= limit;
    if too_big || !sent || !read {
        let _ = child.kill();
    }
    let ok = child.wait().is_ok_and(|s| s.success());
    if !ok || too_big {
        return None;
    }
    split_status(out).filter(|(_, b)| b.len() <= max)
}

/// Percent-encoding for a query value; spaces as "+", as OpenSubtitles asks.
pub fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// OMDb
// ---------------------------------------------------------------------------------------------

/// What OMDb knows about a film or show. Empty means it doesn't say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Film {
    pub title: String,
    pub year: String,
    /// IMDb's, like "8.8".
    pub rating: Option<String>,
    pub votes: String,
    pub runtime: String,
    pub genre: String,
    pub plot: String,
    pub poster: Option<String>,
    pub imdb_id: String,
}

fn text(v: &Json, key: &str) -> String {
    let s = v.get(key).and_then(Json::str).unwrap_or("").trim();
    if s == "N/A" {
        String::new()
    } else {
        s.to_string()
    }
}

fn some(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

/// Reads OMDb's answer; the status only matters when the answer says nothing.
fn read_omdb(status: u16, body: &[u8]) -> Result<Option<Film>, String> {
    let v = std::str::from_utf8(body).ok().and_then(parse);
    let error = v.as_ref().map(|v| text(v, "Error").to_lowercase()).unwrap_or_default();
    if error.contains("limit") {
        return Err("Today's free lookups are used up".into());
    }
    if status == 401 || error.contains("api key") {
        return Err("The OMDb key isn't right".into());
    }
    if error.contains("not found") {
        return Ok(None);
    }
    match v {
        Some(v) if v.get("Response").and_then(Json::str) == Some("True") => Ok(Some(Film {
            title: text(&v, "Title"),
            year: text(&v, "Year"),
            rating: some(text(&v, "imdbRating")),
            votes: text(&v, "imdbVotes"),
            runtime: text(&v, "Runtime"),
            genre: text(&v, "Genre"),
            plot: text(&v, "Plot"),
            poster: some(text(&v, "Poster")),
            imdb_id: text(&v, "imdbID"),
        })),
        _ => Err("OMDb didn't answer properly".into()),
    }
}

/// Looks a film up (blocking). For an episode it looks up the show, so a whole season costs one
/// of the day's free lookups. Ok(None) when OMDb has no such title.
pub fn details(key: &str, name: &Name) -> Result<Option<Film>, String> {
    let key = clean_key(key).ok_or("The OMDb key isn't right")?;
    if name.title.is_empty() {
        return Ok(None);
    }
    let show = name.episode.is_some();
    let ask = |title: &str| {
        let mut url = format!("https://www.omdbapi.com/?apikey={}&t={}", encode(key), encode(title));
        if let Some(y) = name.year {
            url += &format!("&y={y}");
        }
        if show {
            url += "&type=series";
        }
        let (status, body) = fetch(&url, &[], None, MAX_ANSWER).ok_or("Can't reach OMDb")?;
        read_omdb(status, &body)
    };
    let found = ask(&name.title)?;
    // "The Office US" is filed as "The Office"
    match name.title.strip_suffix(" US") {
        Some(shorter) if found.is_none() && show => ask(shorter),
        _ => Ok(found),
    }
}

// ---------------------------------------------------------------------------------------------
// Cache
// ---------------------------------------------------------------------------------------------

const DAY: u64 = 24 * 60 * 60;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// What makes two files the same lookup: all episodes of a show share one.
fn cache_key(name: &Name) -> String {
    let kind = if name.episode.is_some() { "show" } else { "film" };
    format!("{kind} {} {}", name.year.unwrap_or(0), name.title.to_lowercase())
}

/// FNV-1a: stable across Rust versions, unlike the standard hasher.
pub fn fnv(key: &str) -> u64 {
    key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

fn cache_file(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{:016x}.json", fnv(key)))
}

/// A new file next to `to`, so that renaming it into place is atomic.
fn temp_file(to: &Path, data: &[u8]) -> std::io::Result<PathBuf> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp = to.with_file_name(format!(".tidyfold-{}-{n}.tmp", std::process::id()));
    let done = OpenOptions::new().write(true).create_new(true).open(&tmp).and_then(|mut f| f.write_all(data));
    if let Err(e) = done {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(tmp)
}

/// Writes all of `data` or nothing. Only for Tidyfold's own cache: it replaces what is there.
fn replace(to: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = temp_file(to, data)?;
    fs::rename(&tmp, to).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

fn cached_at(dir: &Path, name: &Name, now: u64) -> Option<Option<Film>> {
    let key = cache_key(name);
    let mut s = String::new();
    File::open(cache_file(dir, &key)).ok()?.take(MAX_ANSWER as u64).read_to_string(&mut s).ok()?;
    let v = parse(&s)?;
    if v.get("key")?.str()? != key {
        return None;
    }
    let age = now.saturating_sub(v.get("at")?.num()? as u64);
    let f = v.get("film")?;
    if *f == Json::Null {
        return (age < 14 * DAY).then_some(None);
    }
    (age < 60 * DAY).then(|| {
        Some(Film {
            title: text(f, "title"),
            year: text(f, "year"),
            rating: some(text(f, "rating")),
            votes: text(f, "votes"),
            runtime: text(f, "runtime"),
            genre: text(f, "genre"),
            plot: text(f, "plot"),
            poster: some(text(f, "poster")),
            imdb_id: text(f, "imdb_id"),
        })
    })
}

/// What was learnt about this film last time, if it is still fresh. Some(None): no such film.
pub fn cached(dir: &Path, name: &Name) -> Option<Option<Film>> {
    cached_at(dir, name, now())
}

fn remember_at(dir: &Path, name: &Name, film: Option<&Film>, at: u64) {
    let key = cache_key(name);
    let body = film.map_or_else(
        || "null".to_string(),
        |f| {
            let fields = [
                ("title", f.title.as_str()),
                ("year", &f.year),
                ("rating", f.rating.as_deref().unwrap_or("")),
                ("votes", &f.votes),
                ("runtime", &f.runtime),
                ("genre", &f.genre),
                ("plot", &f.plot),
                ("poster", f.poster.as_deref().unwrap_or("")),
                ("imdb_id", &f.imdb_id),
            ];
            format!("{{{}}}", fields.map(|(k, v)| format!("\"{k}\":{}", json_string(v))).join(","))
        },
    );
    let entry = format!("{{\"at\":{at},\"key\":{},\"film\":{body}}}", json_string(&key));
    // a cache that can't be written only means asking again
    let _ = fs::create_dir_all(dir).and_then(|()| replace(&cache_file(dir, &key), entry.as_bytes()));
}

/// Keeps an answer, including "no such film", so it isn't asked again for a while.
pub fn remember(dir: &Path, name: &Name, film: Option<&Film>) {
    remember_at(dir, name, film, now())
}

// ---------------------------------------------------------------------------------------------
// Posters
// ---------------------------------------------------------------------------------------------

fn is_picture(b: &[u8]) -> bool {
    b.starts_with(&[0xFF, 0xD8, 0xFF]) || b.starts_with(b"\x89PNG\r\n\x1a\n") || (b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP"))
}

/// Saves the poster at `url` as `to`, a file in Tidyfold's own cache (blocking).
pub fn poster(url: &str, to: &Path) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("The poster's address isn't secure".into());
    }
    let (status, body) = fetch(url, &[], None, MAX_FILE).ok_or("Can't get the poster")?;
    if status != 200 || !is_picture(&body) {
        return Err("Can't get the poster".into());
    }
    if let Some(dir) = to.parent() {
        let _ = fs::create_dir_all(dir);
    }
    replace(to, &body).map_err(|_| "Can't save the poster".into())
}

// ---------------------------------------------------------------------------------------------
// Subtitles
// ---------------------------------------------------------------------------------------------

const OS_API: &str = "https://api.opensubtitles.com/api/v1";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Subtitle {
    pub file_id: u64,
    pub language: String,
    pub release: String,
    pub downloads: u64,
    pub hearing_impaired: bool,
}

/// The search address. OpenSubtitles asks for parameters in alphabetical order, in lower case,
/// without defaults; anything else gets redirected.
fn search_url(name: &Name, imdb_id: Option<&str>, languages: &str, hash: Option<(u64, u64)>) -> String {
    let id: Option<u64> = imdb_id.and_then(|i| i.trim().trim_start_matches("tt").parse().ok()).filter(|&n| n > 0);
    let show = name.episode.is_some();
    let mut langs: Vec<String> = languages.split(',').map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect();
    langs.sort();
    langs.dedup();

    let mut q = Vec::new();
    if let Some(e) = name.episode {
        q.push(format!("episode_number={e}"));
    }
    if let (Some(id), false) = (id, show) {
        q.push(format!("imdb_id={id}"));
    }
    if !langs.is_empty() {
        q.push(format!("languages={}", langs.iter().map(|l| encode(l)).collect::<Vec<_>>().join(",")));
    }
    if let Some((h, _)) = hash {
        q.push(format!("moviehash={h:016x}"));
    }
    // for an episode the id is the show's (that is what `details` returns)
    if let (Some(id), true) = (id, show) {
        q.push(format!("parent_imdb_id={id}"));
    }
    if id.is_none() {
        q.push(format!("query={}", encode(&name.title.to_lowercase())));
    }
    if let Some(s) = name.season {
        q.push(format!("season_number={s}"));
    }
    if let (Some(y), None, false) = (name.year, id, show) {
        q.push(format!("year={y}"));
    }
    format!("{OS_API}/subtitles?{}", q.join("&"))
}

/// What to tell the person when OpenSubtitles says no.
fn os_error(status: u16) -> String {
    match status {
        401 | 403 => "The OpenSubtitles key isn't right",
        406 => "Today's free subtitle downloads are used up",
        429 => "OpenSubtitles is busy: try again in a moment",
        _ => "OpenSubtitles couldn't do that",
    }
    .into()
}

fn count(v: Option<&Json>) -> u64 {
    v.and_then(Json::num).map_or(0, |n| n.max(0.0) as u64)
}

/// The subtitles in a search answer: ones made for this very file first, then the most used.
fn read_subtitles(body: &[u8]) -> Option<Vec<Subtitle>> {
    let v = parse(std::str::from_utf8(body).ok()?)?;
    let Json::Arr(data) = v.get("data")? else { return None };
    let mut out: Vec<(bool, Subtitle)> = data
        .iter()
        .filter_map(|d| {
            let a = d.get("attributes")?;
            let file = a.get("files")?.at(0)?;
            let file_id = count(file.get("file_id"));
            let release = some(text(a, "release")).unwrap_or_else(|| text(file, "file_name"));
            let exact = a.get("moviehash_match").and_then(Json::bool) == Some(true);
            let sub = Subtitle {
                file_id,
                language: text(a, "language"),
                release,
                downloads: count(a.get("download_count")),
                hearing_impaired: a.get("hearing_impaired").and_then(Json::bool) == Some(true),
            };
            (file_id > 0).then_some((exact, sub))
        })
        .collect();
    out.sort_by_key(|(exact, s)| std::cmp::Reverse((*exact, s.downloads)));
    Some(out.into_iter().map(|(_, s)| s).collect())
}

fn os_headers(key: &str) -> Vec<String> {
    vec![format!("Api-Key: {key}"), "Accept: application/json".into()]
}

/// Searches OpenSubtitles (blocking). `languages` is like "bn,en"; `hash` comes from [`hash`].
pub fn find_subtitles(
    key: &str,
    name: &Name,
    imdb_id: Option<&str>,
    languages: &str,
    hash: Option<(u64, u64)>,
) -> Result<Vec<Subtitle>, String> {
    let key = clean_key(key).ok_or("The OpenSubtitles key isn't right")?;
    let url = search_url(name, imdb_id, languages, hash);
    let (status, body) = fetch(&url, &os_headers(key), None, MAX_ANSWER).ok_or("Can't reach OpenSubtitles")?;
    if status != 200 {
        return Err(os_error(status));
    }
    read_subtitles(&body).ok_or_else(|| "OpenSubtitles didn't answer properly".into())
}

/// The download link and how many downloads are left today.
fn read_download(body: &[u8]) -> Option<(String, u32)> {
    let v = parse(std::str::from_utf8(body).ok()?)?;
    let link = v.get("link")?.str()?;
    let left = count(v.get("remaining")).min(u64::from(u32::MAX)) as u32;
    link.starts_with("https://").then(|| (link.to_string(), left))
}

/// `to`, or "name (2).srt" and so on if something is already there.
pub fn free_name(to: &Path) -> PathBuf {
    let taken = |p: &Path| p.symlink_metadata().is_ok();
    if !taken(to) {
        return to.to_path_buf();
    }
    let stem = to.file_stem().unwrap_or_default().to_string_lossy();
    let ext = to.extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
    (2..10_000).map(|n| to.with_file_name(format!("{stem} ({n}){ext}"))).find(|p| !taken(p)).unwrap_or_else(|| to.to_path_buf())
}

/// Writes a new file at `to` or the next free name; never touches an existing one.
fn save_new(to: &Path, data: &[u8]) -> std::io::Result<PathBuf> {
    let tmp = temp_file(to, data)?;
    let mut result = Err(std::io::ErrorKind::AlreadyExists.into());
    for _ in 0..5 {
        let path = free_name(to);
        // a hard link appears complete and refuses to replace anything
        result = match fs::hard_link(&tmp, &path) {
            Ok(()) => Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
            // USB sticks and some shares have no hard links
            Err(_) => OpenOptions::new().write(true).create_new(true).open(&path).and_then(|mut f| {
                f.write_all(data).inspect_err(|_| {
                    let _ = fs::remove_file(&path); // ours: we just created it
                })?;
                Ok(path)
            }),
        };
        if !matches!(&result, Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists) {
            break;
        }
    }
    let _ = fs::remove_file(&tmp);
    result
}

/// Downloads one subtitle (blocking) to `to`, or to [`free_name`] of it. Ok(downloads left today).
pub fn get_subtitle(key: &str, file_id: u64, to: &Path) -> Result<u32, String> {
    let key = clean_key(key).ok_or("The OpenSubtitles key isn't right")?;
    // asking for the link already counts as a download, so check there is somewhere to put it
    if !to.parent().is_some_and(|d| d.as_os_str().is_empty() || d.is_dir()) {
        return Err("Can't save the subtitle there".into());
    }
    let mut headers = os_headers(key);
    headers.push("Content-Type: application/json".into());
    let body = format!("{{\"file_id\":{file_id}}}");
    let (status, answer) = fetch(&format!("{OS_API}/download"), &headers, Some(&body), MAX_ANSWER).ok_or("Can't reach OpenSubtitles")?;
    if status != 200 {
        return Err(os_error(status));
    }
    let (link, left) = read_download(&answer).ok_or("OpenSubtitles didn't answer properly")?;
    // the link needs no key, so none is sent with it
    let (status, data) = fetch(&link, &[], None, MAX_FILE).ok_or("Can't download the subtitle")?;
    if status != 200 || data.is_empty() {
        return Err("Can't download the subtitle".into());
    }
    save_new(to, &data).map_err(|_| "Can't save the subtitle there")?;
    Ok(left)
}

/// OpenSubtitles' fingerprint of a video: its size plus the first and last 64 KiB added up as
/// 64-bit numbers. Returns (hash, size); None for files too small to have one.
pub fn hash(path: &Path) -> Option<(u64, u64)> {
    const CHUNK: u64 = 64 * 1024;
    let mut f = File::open(path).ok()?;
    let meta = f.metadata().ok()?;
    let size = meta.len();
    if !meta.is_file() || size < CHUNK {
        return None;
    }
    let mut sum = size;
    let mut buf = vec![0u8; CHUNK as usize];
    for at in [0, size - CHUNK] {
        f.seek(SeekFrom::Start(at)).ok()?;
        f.read_exact(&mut buf).ok()?;
        for w in buf.as_chunks::<8>().0 {
            sum = sum.wrapping_add(u64::from_le_bytes(*w));
        }
    }
    Some((sum, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder for one test, emptied first and removed by the test when it passes.
    fn scratch(what: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tidyfold-films-{}-{what}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn json_values_and_escapes() {
        let v = parse(r#" {"a":[1,-2.5e2,true,false,null],"b":{"c":"x\n\"\\\/\u00e9\ud83c\udfac"},"d":""} "#).unwrap();
        assert_eq!(v.get("a").unwrap().at(1).unwrap().num(), Some(-250.0));
        assert_eq!(v.get("a").unwrap().at(2).unwrap().bool(), Some(true));
        assert_eq!(v.get("a").unwrap().items().len(), 5);
        assert_eq!(v.get("b").unwrap().get("c").unwrap().str(), Some("x\n\"\\/é🎬"));
        assert_eq!(v.at(0), None);
        assert_eq!(v.get("zz"), None);
        // mpv's track list
        let t = parse(r#"[{"id":1,"type":"sub","lang":"eng","selected":false}]"#).unwrap();
        assert_eq!(t.at(0).unwrap().get("type").unwrap().str(), Some("sub"));
        assert_eq!(parse(&json_string("a\"\\\n\u{1}é")).unwrap().str(), Some("a\"\\\n\u{1}é"));
    }

    #[test]
    fn json_junk() {
        for bad in [
            "",
            " ",
            "{",
            "[1,]",
            "{\"a\":1,}",
            "{a:1}",
            "{\"a\"}",
            "01",
            "1.",
            "-",
            "1e",
            "1e999",
            "tru",
            "\"abc",
            "\"\\x\"",
            "\"\\u12\"",
            "\"\\u+123\"",
            "\"\\ud800\"",
            "\"\\ud800\\u0041\"",
            "\"\\udc00\"",
            "\"a\nb\"",
            "\"\\",
            "[1] x",
            "<html>",
            "é",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
        assert_eq!(parse(&"[".repeat(1_000_000)), None);
        assert_eq!(parse(&format!("{}{}", "[".repeat(100), "]".repeat(100))), None);
        assert!(parse(&format!("{}{}", "[".repeat(60), "]".repeat(60))).is_some());
    }

    #[test]
    fn file_names() {
        type Case = (&'static str, &'static str, Option<u16>, Option<(u16, u16)>);
        let cases: &[Case] = &[
            ("Inception.2010.1080p.BluRay.x264-GRP.mkv", "Inception", Some(2010), None),
            ("The.Office.US.S02E05.720p.mkv", "The Office US", None, Some((2, 5))),
            ("Friends 1x05 The One.avi", "Friends", None, Some((1, 5))),
            ("1917.2019.2160p.mkv", "1917", Some(2019), None),
            ("2001 A Space Odyssey (1968).mp4", "2001 A Space Odyssey", Some(1968), None),
            ("Blade Runner 2049 2017.mkv", "Blade Runner 2049", Some(2017), None),
            ("Blade.Runner.2049.1080p.mkv", "Blade Runner 2049", None, None),
            ("[Site.com] Arrival (2016) [1080p].mkv", "Arrival", Some(2016), None),
            ("www.Site.org - Dune.2021.WEBRip.x265.mkv", "Dune", Some(2021), None),
            ("Spirited Away.mkv", "Spirited Away", None, None),
            ("Пикник на обочине (1979).mkv", "Пикник на обочине", Some(1979), None),
            ("পথের পাঁচালী.1955.mp4", "পথের পাঁচালী", Some(1955), None),
            ("千と千尋の神隠し.mkv", "千と千尋の神隠し", None, None),
            ("【字幕组】Your Name 2016.mp4", "Your Name", Some(2016), None),
            ("[REC].2007.mkv", "REC", Some(2007), None),
            ("1917.mkv", "1917", None, None),
            ("2012 (2009).mkv", "2012", Some(2009), None),
            ("(500) Days of Summer (2009).mkv", "500 Days of Summer", Some(2009), None),
            ("Doctor.Who.2005.S01E01.HDTV.mkv", "Doctor Who", Some(2005), Some((1, 1))),
            ("The Office (US) S03E10E11.mkv", "The Office US", None, Some((3, 10))),
            ("Breaking_Bad_S05_E14_720p.mkv", "Breaking Bad", None, Some((5, 14))),
            ("Show Name Season 2 Episode 7.mp4", "Show Name", None, Some((2, 7))),
            ("Dr. Strangelove (1964).mkv", "Dr. Strangelove", Some(1964), None),
            ("Spider-Man - No Way Home (2021) [Dual Audio] 1080p.mkv", "Spider-Man No Way Home", Some(2021), None),
            ("Alien.Extended.1080p.mkv", "Alien", None, None),
            ("Movie.1080p.x264.mkv", "Movie", None, None),
            ("Sunset Blvd {1950}.mkv", "Sunset Blvd", Some(1950), None),
            ("4x4.2019.mkv", "4x4", Some(2019), None),
            ("The.Wire.s04e13.mkv", "The Wire", None, Some((4, 13))),
            ("Heat 1995 1920x1080.mkv", "Heat", Some(1995), None),
        ];
        for &(file, title, year, se) in cases {
            let want = Name { title: title.into(), year, season: se.map(|x| x.0), episode: se.map(|x| x.1) };
            assert_eq!(read_name(file), want, "{file}");
        }
    }

    #[test]
    fn odd_names_do_not_panic() {
        for s in ["", ".", ".mkv", "[", "]]]]", "[].mkv", "www.", "wwé.x", "S01E01.mkv", "(((2010", "é", "s99999e1", "99999x99999"] {
            let _ = read_name(s);
        }
    }

    const OMDB: &str = r#"{"Title":"Inception","Year":"2010","Rated":"PG-13","Released":"16 Jul 2010","Runtime":"148 min",
        "Genre":"Action, Adventure, Sci-Fi","Director":"Christopher Nolan","Plot":"A thief who steals corporate secrets.",
        "Poster":"https://m.media-amazon.com/images/M/abc.jpg","Ratings":[{"Source":"Internet Movie Database","Value":"8.8/10"}],
        "Metascore":"74","imdbRating":"8.8","imdbVotes":"2,500,000","imdbID":"tt1375666","Type":"movie","BoxOffice":"N/A","Response":"True"}"#;

    #[test]
    fn omdb_answers() {
        let f = read_omdb(200, OMDB.as_bytes()).unwrap().unwrap();
        assert_eq!((f.title.as_str(), f.year.as_str(), f.rating.as_deref()), ("Inception", "2010", Some("8.8")));
        assert_eq!((f.runtime.as_str(), f.votes.as_str(), f.imdb_id.as_str()), ("148 min", "2,500,000", "tt1375666"));
        let bare = read_omdb(200, br#"{"Title":"X","Poster":"N/A","imdbRating":"N/A","Plot":"N/A","Response":"True"}"#).unwrap().unwrap();
        assert_eq!((bare.rating, bare.poster, bare.plot.as_str()), (None, None, ""));
        assert_eq!(read_omdb(200, br#"{"Response":"False","Error":"Movie not found!"}"#), Ok(None));
        let err = |s, b: &[u8]| read_omdb(s, b).unwrap_err();
        assert_eq!(err(401, br#"{"Response":"False","Error":"Invalid API key!"}"#), "The OMDb key isn't right");
        assert_eq!(err(401, br#"{"Response":"False","Error":"Request limit reached!"}"#), "Today's free lookups are used up");
        assert_eq!(err(502, b"<html>"), "OMDb didn't answer properly");
        assert_eq!(err(200, &[0xff, 0xfe]), "OMDb didn't answer properly");
        assert_eq!(details("a\nb", &read_name("x")).unwrap_err(), "The OMDb key isn't right");
    }

    #[test]
    fn opensubtitles_answers() {
        let body = br#"{"total_pages":1,"total_count":3,"page":1,"data":[
          {"id":"1","type":"subtitle","attributes":{"language":"en","download_count":3889,"hearing_impaired":false,
            "release":"Major League WS DVDRip","files":[{"file_id":544077,"cd_number":1,"file_name":"Major League.srt"}]}},
          {"id":"2","type":"subtitle","attributes":{"language":"es","download_count":12,"hearing_impaired":true,"moviehash_match":true,
            "release":"","files":[{"file_id":7,"file_name":"exact.srt"}]}},
          {"id":"3","type":"subtitle","attributes":{"language":"fr","files":[]}}]}"#;
        let s = read_subtitles(body).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].file_id, s[0].release.as_str(), s[0].hearing_impaired), (7, "exact.srt", true));
        assert_eq!((s[1].file_id, s[1].language.as_str(), s[1].downloads), (544077, "en", 3889));
        assert_eq!(read_subtitles(b"{}"), None);
        assert_eq!(read_subtitles(b"junk"), None);

        let d = br#"{"link":"https://www.opensubtitles.com/download/AB/subfile/a.srt","file_name":"a.srt","requests":3,
          "remaining":97,"message":"Your quota will be renewed in 07 hours","reset_time":"07 hours",
          "reset_time_utc":"2022-04-08T13:03:15.000Z"}"#;
        assert_eq!(read_download(d), Some(("https://www.opensubtitles.com/download/AB/subfile/a.srt".into(), 97)));
        assert_eq!(read_download(br#"{"link":"http://x/a.srt","remaining":1}"#), None);
    }

    #[test]
    fn search_addresses() {
        let film = read_name("Inception (2010).mkv");
        assert_eq!(
            search_url(&film, None, "EN, bn", Some((0xab, 1))),
            format!("{OS_API}/subtitles?languages=bn,en&moviehash=00000000000000ab&query=inception&year=2010")
        );
        assert_eq!(search_url(&film, Some("tt0075314"), "", None), format!("{OS_API}/subtitles?imdb_id=75314"));
        assert_eq!(
            search_url(&read_name("Lost S01E02.mkv"), Some("tt0411008"), "en", None),
            format!("{OS_API}/subtitles?episode_number=2&languages=en&parent_imdb_id=411008&season_number=1")
        );
        assert_eq!(encode("a b&c=d+é"), "a+b%26c%3Dd%2B%C3%A9");
    }

    #[test]
    fn curl_config_is_escaped() {
        assert_eq!(quoted("a\"b\\c\nd\re\tf\0g"), r#""a\"b\\c\nd\re\tfg""#);
        let c = config("https://x/?q=\"\nurl = \"file:///etc/passwd", &["H: 1\\".into()], Some("{\"a\":1}"));
        assert_eq!(c.lines().filter(|l| l.starts_with("url")).count(), 1);
        assert!(c.contains("proto = \"=https\"") && c.contains("proto-redir = \"=https\""));
        assert!(c.contains(r#"header = "H: 1\\""#) && c.contains(r#"data = "{\"a\":1}""#));
        assert_eq!(clean_key("  abc123 \n"), Some("abc123"));
        assert_eq!(clean_key("a\r\nX-Evil: 1"), None);
        assert_eq!(split_status(b"a\nb\n200".to_vec()), Some((200, b"a\nb".to_vec())));
        assert_eq!(split_status(b"junk".to_vec()), None);
    }

    #[test]
    fn cache_expires() {
        let d = scratch("cache");
        let name = read_name("Inception.2010.mkv");
        let film = read_omdb(200, OMDB.as_bytes()).unwrap().unwrap();
        assert_eq!(cached(&d, &name), None);
        remember(&d, &name, Some(&film));
        assert_eq!(cached(&d, &name), Some(Some(film.clone())));
        remember_at(&d, &name, Some(&film), 1000);
        assert_eq!(cached_at(&d, &name, 1000 + 59 * DAY), Some(Some(film)));
        assert_eq!(cached_at(&d, &name, 1000 + 60 * DAY), None);
        remember_at(&d, &name, None, 1000);
        assert_eq!(cached_at(&d, &name, 1000 + 13 * DAY), Some(None));
        assert_eq!(cached_at(&d, &name, 1000 + 14 * DAY), None);
        // episodes of one show share an entry
        remember(&d, &read_name("Lost S01E01.mkv"), None);
        assert_eq!(cached(&d, &read_name("Lost S02E09.mkv")), Some(None));
        fs::write(cache_file(&d, &cache_key(&name)), "junk").unwrap();
        assert_eq!(cached(&d, &name), None);
        assert_eq!(fs::read_dir(&d).unwrap().count(), 2, "no temp files left");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn saving_never_overwrites() {
        let d = scratch("save");
        let to = d.join("film.srt");
        assert_eq!(save_new(&to, b"one").unwrap(), to);
        assert_eq!(save_new(&to, b"two").unwrap(), d.join("film (2).srt"));
        assert_eq!(save_new(&to, b"three").unwrap(), d.join("film (3).srt"));
        assert_eq!(fs::read(&to).unwrap(), b"one");
        assert_eq!(fs::read_dir(&d).unwrap().count(), 3);
        assert!(is_picture(&[0xFF, 0xD8, 0xFF, 0]) && is_picture(b"RIFF0000WEBPx") && !is_picture(b"<html>") && !is_picture(b"RIFF"));
        assert!(poster("http://x/a.jpg", &to).is_err());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn hashes_a_file() {
        let d = scratch("hash");
        let p = d.join("v.mkv");
        let mut data = vec![0u8; 200_000];
        data[0] = 1; // word at the start: 1
        data[200_000 - 8] = 2; // last word: 2
        data[100_000] = 9; // the middle is not read
        fs::write(&p, &data).unwrap();
        assert_eq!(hash(&p), Some((200_003, 200_000)));
        fs::write(&p, vec![0xFF; 65_536]).unwrap();
        // 16384 words of -1, wrapping
        assert_eq!(hash(&p), Some((65_536 - 16_384, 65_536)));
        fs::write(&p, b"small").unwrap();
        assert_eq!(hash(&p), None);
        assert_eq!(hash(&d), None);
        fs::remove_dir_all(d).unwrap();
    }
}
