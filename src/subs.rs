//! Subtitles from the internet without a key, in Bangla and English: SubSource and BanglaSubtitle,
//! asked at the same time. (OpenSubtitles gives files only to people or programs with a key: that
//! is in `films`.) Only when the person asks for them, or turned on
//! "add by itself": the film's name is sent, and nothing else about them.
//! Also reads subtitle files, to fix their timing.
use crate::films::{self, encode, Json, Request};
use std::io::Read;
use std::path::{Path, PathBuf};

const SUBSOURCE: &str = "https://api.subsource.net/v1/";
const BANGLA: &str = "https://banglasubtitle.com/";
const MAX: usize = 8 << 20;

pub const LANGUAGES: [(&str, &str); 2] = [("bn", "Bangla"), ("en", "English")];

#[derive(Clone, Debug, PartialEq)]
pub struct Sub {
    /// "bn" or "en".
    pub lang: &'static str,
    pub name: String,
    pub source: &'static str,
    link: String,
    /// Its name is the video's own, so it should be in time.
    pub exact: bool,
}

/// What to look for.
#[derive(Clone, Default)]
pub struct Want {
    pub title: String,
    pub year: Option<u16>,
    pub episode: Option<(u16, u16)>,
    /// The video's own name.
    pub file: String,
}

fn norm(s: &str) -> String {
    crate::library::norm(s)
}

fn stem(name: &str) -> String {
    norm(&crate::player::stem(name))
}

/// Is a subtitle's name the video's own name, or nearly?
fn same_file(sub: &str, video: &str) -> bool {
    let (s, v) = (norm(sub.trim_end_matches(".srt").trim_end_matches(".SRT")), stem(video));
    !s.is_empty() && !v.is_empty() && (s == v || s.starts_with(&format!("{v} ")) || v.starts_with(&s) && s.len() * 100 >= v.len() * 85)
}

/// Song words, trailers and the like come with some films.
fn not_the_film(name: &str) -> bool {
    let n = format!(" {} ", norm(name));
    ["lyric", " video song", " full song", " song ", " trailer", " teaser", " featurette", " making of "].iter().any(|w| n.contains(w))
}

/// "My.Mister.S01E05", "Episode 5", "এপিসোড ০৫"
fn is_episode(name: &str, (season, episode): (u16, u16)) -> bool {
    let name: String =
        name.chars().map(|c| if ('০'..='৯').contains(&c) { char::from(b'0' + (c as u32 - '০' as u32) as u8) } else { c }).collect();
    let n = films::read_name(&name.replace(" E", "E"));
    if let Some(e) = n.episode {
        return e == episode && n.season.is_none_or(|s| s == season);
    }
    let words = norm(&name);
    let mut w = words.split(' ').peekable();
    while let Some(x) = w.next() {
        // "E05", "Ep05"
        if x.strip_prefix("ep").or(x.strip_prefix('e')).and_then(|n| n.parse().ok()) == Some(episode) {
            return true;
        }
        if ["e", "ep", "episode", "এপিসোড", "পর্ব"].contains(&x) && w.peek().and_then(|n| n.parse().ok()) == Some(episode)
        {
            return true;
        }
    }
    false
}

/// All of a season in one file; the right episode is taken out of it.
fn is_pack(name: &str) -> bool {
    let words = norm(name);
    let mut w = words.split(' ');
    films::read_name(name).episode.is_none()
        && !words.contains("episode")
        && w.any(|x| {
            ["complete", "season", "all"].contains(&x) || x.strip_prefix('s').is_some_and(|n| n.len() <= 2 && n.parse::<u8>().is_ok())
        })
}

fn json(r: &Request) -> Option<Json> {
    let (status, body) = films::request(r)?;
    (status == 200).then(|| films::parse(&String::from_utf8_lossy(&body))).flatten()
}

fn text(v: &Json, key: &str) -> String {
    v.get(key).and_then(Json::str).unwrap_or_default().to_string()
}

fn number(v: &Json, key: &str) -> u32 {
    let n = v.get(key);
    n.and_then(Json::num).map(|n| n as u32).or_else(|| n.and_then(Json::str)?.parse().ok()).unwrap_or(0)
}

// ---------- SubSource ----------

/// A path from its answers, before it goes into an address.
fn plain_path(s: &str) -> bool {
    !s.is_empty() && !s.contains("..") && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_/".contains(&b))
}

fn sub_source(w: &Want) -> Option<Vec<Sub>> {
    let headers = ["Content-Type: application/json".to_string()];
    let body = format!("{{\"query\":{},\"includeSeasons\":true,\"limit\":40}}", films::json_string(&w.title));
    let url = format!("{SUBSOURCE}movie/search");
    let found = json(&Request { headers: &headers, body: Some(&body), secs: 20, ..Request::new(&url) })?;
    let title = norm(&w.title);
    let kind = if w.episode.is_some() { "tvseries" } else { "movie" };
    let hit = found.get("results").map_or(&[][..], Json::items).iter().find(|r| {
        let near = w.year.is_none_or(|y| number(r, "releaseYear").abs_diff(y.into()) <= 1);
        text(r, "type") == kind && norm(&text(r, "title")) == title && (w.episode.is_some() || near)
    });
    let link = hit.and_then(|h| match w.episode {
        None => Some(text(h, "link")),
        Some((s, _)) => h.get("seasons")?.items().iter().find(|x| number(x, "season") == u32::from(s)).map(|x| text(x, "link")),
    });
    let Some(link) = link else { return Some(Vec::new()) };
    let slug = link.replace("/subtitles/", "").replace("/season=", "/season-");
    if !plain_path(&slug) {
        return None;
    }
    let mut out = Vec::new();
    for (lang, name) in [("bn", "bengali"), ("en", "english")] {
        let url = format!("{SUBSOURCE}subtitles/{slug}?language={name}&sort_by_date=false");
        let Some(all) = json(&Request { max: MAX, secs: 20, ..Request::new(&url) }) else { continue };
        for x in all.get("subtitles").map_or(&[][..], Json::items) {
            let release = text(x, "release_info");
            let name = if release.trim().is_empty() { w.title.clone() } else { release.split_whitespace().collect::<Vec<_>>().join(" ") };
            let link = text(x, "link");
            if not_the_film(&name) || w.episode.is_some_and(|e| !is_episode(&name, e) && !is_pack(&name)) || !plain_path(&link) {
                continue;
            }
            out.push(Sub { lang, exact: same_file(&name, &w.file), name, source: "SubSource", link: format!("ss:{link}") });
            if out.iter().filter(|s| s.lang == lang).count() >= 25 {
                break;
            }
        }
    }
    Some(out)
}

// ---------- BanglaSubtitle ----------

fn bangla_subtitle(w: &Want) -> Option<Vec<Sub>> {
    let url = format!("{BANGLA}wp-json/wp/v2/wpdmpro?search={}&per_page=30&_fields=id,title", encode(&w.title));
    let all = json(&Request { secs: 20, ..Request::new(&url) })?;
    let title = norm(&w.title);
    let one = |x: &Json| {
        let name = text(x.get("title")?, "rendered").replace("&#8211;", "-").replace("&#8217;", "'").replace("&amp;", "&");
        let right = match (w.episode, w.year) {
            (Some(e), _) => is_episode(&name, e),
            (None, Some(y)) => name.contains(&y.to_string()),
            _ => true,
        };
        (right && norm(&name).starts_with(&title)).then(|| Sub {
            lang: "bn",
            name,
            source: "BanglaSubtitle",
            link: format!("bs:{}", number(x, "id")),
            exact: false,
        })
    };
    Some(all.items().iter().filter_map(one).take(10).collect())
}

// ---------- all of them ----------

/// Everything found, those named like this file first (blocking).
pub fn search(w: &Want) -> Result<Vec<Sub>, String> {
    if w.title.trim().is_empty() {
        return Err("This video's name doesn't say which film it is.".into());
    }
    let (a, b) = std::thread::scope(|s| {
        let other = s.spawn(|| bangla_subtitle(w));
        (sub_source(w), other.join().ok().flatten())
    });
    if a.is_none() && b.is_none() {
        return Err("The subtitle sites didn't answer. Try again in a moment.".into());
    }
    let mut out: Vec<Sub> = Vec::new();
    for s in a.into_iter().chain(b).flatten() {
        if !out.iter().any(|o| o.lang == s.lang && norm(&o.name) == norm(&s.name)) {
            out.push(s);
        }
    }
    out.sort_by_key(|s| (s.lang != "bn", !s.exact));
    Ok(out)
}

/// Fetches one into `dir`, without its advertisements (blocking).
pub fn download(s: &Sub, episode: Option<(u16, u16)>, dir: &Path) -> Result<PathBuf, String> {
    let failed = || "The subtitle couldn't be fetched. Try another one.".to_string();
    let to = dir.join(format!("{:016x}.{}.srt", films::fnv(&format!("{}{episode:?}", s.link)), s.lang));
    if to.exists() {
        return Ok(to);
    }
    let url = if let Some(path) = s.link.strip_prefix("ss:") {
        // Each download needs a fresh pass.
        let url = format!("{SUBSOURCE}subtitle/{path}");
        let answer = json(&Request { secs: 20, ..Request::new(&url) }).ok_or_else(failed)?;
        let pass = answer.get("subtitle").map(|s| text(s, "download_token")).filter(|t| !t.is_empty()).ok_or_else(failed)?;
        format!("{SUBSOURCE}subtitle/download/{}", encode(&pass))
    } else if let Some(id) = s.link.strip_prefix("bs:") {
        format!("{BANGLA}?wpdmdl={id}")
    } else {
        return Err(failed());
    };
    let (status, body) = films::request(&Request { max: MAX, ..Request::new(&url) }).ok_or_else(failed)?;
    if status != 200 {
        return Err(failed());
    }
    let body = match body.get(..2) {
        Some(b"PK") => from_zip(&body, episode).ok_or_else(failed)?,
        Some([0x1f, 0x8b]) => inflate(flate2::read::GzDecoder::new(&body[..])).ok_or_else(failed)?,
        _ => body,
    };
    let text = clean(&words(&body));
    // Their error pages come as if all were well.
    if cues(&text).is_empty() {
        return Err(failed());
    }
    std::fs::create_dir_all(dir).and_then(|()| std::fs::write(&to, text)).map_err(|e| format!("Couldn't save the subtitle: {e}"))?;
    Ok(to)
}

fn inflate(from: impl Read) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    from.take(MAX as u64).read_to_end(&mut out).ok()?;
    Some(out)
}

/// The subtitle in a zip: the right episode, else the biggest.
fn from_zip(z: &[u8], episode: Option<(u16, u16)>) -> Option<Vec<u8>> {
    let u16_at = |i: usize| Some(u16::from_le_bytes(z.get(i..i + 2)?.try_into().ok()?) as usize);
    let u32_at = |i: usize| Some(u32::from_le_bytes(z.get(i..i + 4)?.try_into().ok()?) as usize);
    let end = z.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let (many, mut at) = (u16_at(end + 10)?, u32_at(end + 16)?);
    let mut all: Vec<(bool, usize, usize, usize, usize)> = Vec::new();
    for _ in 0..many {
        if z.get(at..at + 4)? != b"PK\x01\x02" {
            break;
        }
        let (method, packed, size, name_len) = (u16_at(at + 10)?, u32_at(at + 20)?, u32_at(at + 24)?, u16_at(at + 28)?);
        let (extra, comment, local) = (u16_at(at + 30)?, u16_at(at + 32)?, u32_at(at + 42)?);
        let name = String::from_utf8_lossy(z.get(at + 46..at + 46 + name_len)?).into_owned();
        let lower = name.to_lowercase();
        if lower.ends_with(".srt") || lower.ends_with(".vtt") {
            let last = name.rsplit('/').next().unwrap_or(&name);
            all.push((episode.is_some_and(|e| is_episode(last, e)), size, method, packed, local));
        }
        at += 46 + name_len + extra + comment;
    }
    if episode.is_some() && all.len() > 1 {
        all.retain(|f| f.0);
    }
    let (_, _, method, packed, local) = all.into_iter().max()?;
    let from = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
    let data = z.get(from..from.checked_add(packed)?)?;
    match method {
        0 => Some(data.to_vec()),
        8 => inflate(flate2::read::DeflateDecoder::new(data)),
        _ => None,
    }
}

/// Bytes as words: UTF-8 or UTF-16, else the old Western letters.
fn words(b: &[u8]) -> String {
    let wide = |b: &[u8], from: fn([u8; 2]) -> u16| String::from_utf16_lossy(&b.as_chunks().0.iter().map(|c| from(*c)).collect::<Vec<_>>());
    match b {
        [0xff, 0xfe, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => wide(rest, u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8(b.to_vec()).unwrap_or_else(|_| b.iter().map(|&c| c as char).collect()),
    }
}

/// Without advertisements and font tags.
fn clean(text: &str) -> String {
    let ad = |b: &str| {
        let b = b.to_lowercase();
        let site = b.split(|c: char| !(c.is_alphanumeric() || c == '.' || c == '-')).any(|w| w.starts_with("www.") && w.len() > 8);
        site || ["osdb.link", "opensubtitles", "watch online movies", "advertise your product", "subtitles by"]
            .iter()
            .any(|a| b.contains(a))
    };
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::new();
    for block in text.split("\n\n").filter(|b| !b.trim().is_empty() && !ad(b)) {
        let mut rest = block.trim_matches('\n');
        loop {
            let lower = rest.to_ascii_lowercase();
            let Some(i) = lower.find("<font").into_iter().chain(lower.find("</font")).min() else { break };
            let Some(j) = rest[i..].find('>') else { break };
            out += &rest[..i];
            rest = &rest[i + j + 1..];
        }
        out += rest;
        out += "\n\n";
    }
    out
}

/// One line of a subtitle file: when, and the words.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub at: f64,
    pub text: String,
}

/// The lines of an .srt or .vtt file, in order.
pub fn cues(text: &str) -> Vec<Cue> {
    let time = |s: &str| -> Option<f64> {
        let s = s.trim().replace(',', ".");
        s.split(':').try_fold(0.0, |t, p| p.trim().parse::<f64>().ok().map(|n| t * 60.0 + n))
    };
    let mut out: Vec<Cue> = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(l) = lines.next() {
        let Some(at) = l.split_once("-->").and_then(|(a, _)| time(a)) else { continue };
        let mut said = String::new();
        while let Some(t) = lines.next_if(|t| !t.trim().is_empty() && !t.contains("-->")) {
            let (mut tag, mut plain) = (false, String::new());
            for c in t.chars() {
                match c {
                    '<' | '{' => tag = true,
                    '>' | '}' => tag = false,
                    c if !tag => plain.push(c),
                    _ => {}
                }
            }
            said += if said.is_empty() { "" } else { " " };
            said += plain.trim();
        }
        if !said.trim().is_empty() {
            out.push(Cue { at, text: said });
        }
    }
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    out
}

/// The lines of the subtitle at a path or address (blocking).
pub fn read(what: &str) -> Vec<Cue> {
    let bytes = if what.contains("://") {
        let Some(mut c) = crate::server::stream(what, "", "", 0) else { return Vec::new() };
        let got = c.stdout.take().and_then(inflate);
        let _ = c.kill();
        let _ = c.wait();
        got
    } else {
        std::fs::File::open(what).ok().and_then(inflate)
    };
    cues(&words(&bytes.unwrap_or_default()))
}

/// How a subtitle's own times become the film's: `time × speed + delay`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    pub delay: f64,
    pub speed: f64,
}

/// From lines and when they were heard. One moves everything; two far apart also fix the speed.
pub fn fit(heard: &[(f64, f64)], now: Fit) -> Fit {
    let Some(&(line, at)) = heard.last() else { return now };
    let far = heard.iter().max_by(|a, b| (a.0 - line).abs().total_cmp(&(b.0 - line).abs())).filter(|f| (f.0 - line).abs() >= 60.0);
    let speed = far.map(|f| (at - f.1) / (line - f.0)).filter(|s| (0.9..1.12).contains(s)).unwrap_or(now.speed);
    Fit { speed, delay: at - line * speed }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRT: &str = "\u{feff}1\r\n00:00:01,500 --> 00:00:03,000\r\n<font color=\"red\">Hi</font> <i>there</i>\r\nyou\r\n\r\n2\r\n00:00:04,000 --> 00:00:05,000\r\nSubtitles by someone\r\n\r\n3\r\n01:00:00,000 --> 01:00:01,000\r\nবাংলা\r\n";

    #[test]
    fn reads_and_cleans() {
        let c = cues(&clean(&words(SRT.as_bytes())));
        assert_eq!(c, [Cue { at: 1.5, text: "Hi there you".into() }, Cue { at: 3600.0, text: "বাংলা".into() }]);
        let wide: Vec<u8> = [0xff, 0xfe].into_iter().chain("বাংলা".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(words(&wide), "বাংলা");
        assert!(cues("<!doctype html><p>Quota</p>").is_empty());
        for junk in ["-->", "a:b --> c", "\n\n-->\n", "<font", "00:00:01,0 --> x\n{<"] {
            let _ = cues(&clean(junk));
        }
    }

    #[test]
    fn unpacks_the_right_episode() {
        // Two stored files, made by hand.
        let mut z = Vec::new();
        let mut dir = Vec::new();
        for (name, data) in [("Show S01E01.srt", "one, the longer"), ("Show S01E02.srt", "two")] {
            let at = z.len() as u32;
            let (n, d) = ((name.len() as u16).to_le_bytes(), (data.len() as u32).to_le_bytes());
            z.extend(b"PK\x03\x04");
            z.extend([0; 14]);
            z.extend(d.iter().chain(&d).chain(&n));
            z.extend([0; 2]);
            z.extend(name.bytes().chain(data.bytes()));
            dir.extend(b"PK\x01\x02");
            dir.extend([0; 16]);
            dir.extend(d.iter().chain(&d).chain(&n));
            dir.extend([0; 12]);
            dir.extend(at.to_le_bytes());
            dir.extend(name.bytes());
        }
        let at = (z.len() as u32).to_le_bytes();
        z.extend(&dir);
        z.extend(b"PK\x05\x06\0\0\0\0\x02\0\x02\0");
        z.extend((dir.len() as u32).to_le_bytes().iter().chain(&at).chain(&[0, 0]));
        assert_eq!(from_zip(&z, Some((1, 2))).as_deref(), Some(&b"two"[..]));
        assert_eq!(from_zip(&z, Some((1, 9))), None);
        assert_eq!(from_zip(&z, None).as_deref(), Some(&b"one, the longer"[..]));
        for n in 0..z.len() {
            let _ = from_zip(&z[..n], None);
        }
    }

    #[test]
    fn names() {
        assert!(is_episode("My.Mister.S01E05.720p", (1, 5)) && !is_episode("My.Mister.S01E05", (1, 6)));
        assert!(
            is_episode("এপিসোড ০৫", (1, 5)) && is_episode("나의아저씨.MyㅡMister.Ep05.srt", (1, 5)) && !is_episode("x.Ep01-16.srt", (1, 5))
        );
        assert!(same_file("Heat.1995.720p.YIFY.en.srt", "Heat (1995) 720p YIFY.mkv") && !same_file("Heat.srt", "Heat.1995.720p.YIFY.mkv"));
        assert!(not_the_film("Heat - Trailer.srt") && !not_the_film("Heat.1995.srt"));
        assert!(plain_path("heat-1995/bengali/12") && !plain_path("a/../b") && !plain_path("a?x"));
        assert!(
            is_pack("My.Mister.S01.WEB-DL") && is_pack("Dark Season 1 Complete") && !is_pack("My.Mister.S01E05") && !is_pack("episode 5")
        );
    }

    #[test]
    fn fits_what_was_heard() {
        let now = Fit { delay: 0.0, speed: 1.0 };
        assert_eq!(fit(&[(100.0, 102.0)], now), Fit { delay: 2.0, speed: 1.0 });
        // A film sped up from 24 to 25 pictures a second.
        let two = fit(&[(100.0, 98.0), (3100.0, 2978.0)], now);
        assert!((two.speed - 0.96).abs() < 1e-9 && (100.0 * two.speed + two.delay - 98.0).abs() < 1e-6);
        // Two that can't both be right: the last one counts.
        assert_eq!(fit(&[(100.0, 98.0), (200.0, 400.0)], now), Fit { delay: 200.0, speed: 1.0 });
    }

    /// By hand, as it uses the internet: `cargo test real_sites -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_sites() {
        let dir = std::env::temp_dir().join(format!("tidyfold-subs-{}", std::process::id()));
        for (title, year, episode) in [("Heat", Some(1995), None), ("My Mister", None, Some((1, 5)))] {
            let w = Want { title: title.into(), year, episode, file: "Heat.1995.BrRip.720p.x264.YIFY.mp4".into() };
            let all = search(&w).unwrap();
            for (lang, source) in [("bn", "SubSource"), ("bn", "BanglaSubtitle"), ("en", "SubSource")] {
                let mine: Vec<&Sub> = all.iter().filter(|s| s.lang == lang && s.source == source).collect();
                let got = mine.first().map(|s| download(s, episode, &dir).map(|f| read(&f.to_string_lossy())));
                let lines = got.map(|g| g.map(|c| (c.len(), c.get(20).cloned())));
                println!("{title} {lang} {source}: {} found, {:?} -> {lines:?}", mine.len(), mine.first().map(|s| (&s.name, s.exact)));
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
