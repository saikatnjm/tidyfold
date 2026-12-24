//! IMDb ratings, Rotten Tomatoes scores and genres for the film library, without a key. Nothing
//! about the person or their films is sent: the whole public tables are fetched (IMDb's own
//! ratings file and Wikidata's lists), kept as one small file, and matched here.
use crate::films;
use crate::library::{norm, Library};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

const HEAD: &str = "tidyfold-ratings 1";
/// Fetched again after two weeks.
const FRESH: i64 = 14 * 24 * 3600;
const FIRST_YEAR: u16 = 1930;
/// Films hardly anybody rated only make wrong matches.
const FEWEST_VOTES: u32 = 100;
/// Wikidata asks for no more than a few questions at once.
const WORKERS: usize = 3;

/// Genres and the Wikidata item of each; a film's are bits in this order.
pub const GENRES: [(&str, &str); 14] = [
    ("Action", "Q188473"),
    ("Adventure", "Q319221"),
    ("Animation", ""),
    ("Comedy", "Q157443"),
    ("Crime", "Q959790"),
    ("Documentary", "Q93204"),
    ("Drama", "Q130232"),
    ("Family", "Q1361932"),
    ("Fantasy", "Q157394"),
    ("Horror", "Q200092"),
    ("Mystery", "Q1200678"),
    ("Romance", "Q1054574"),
    ("Science fiction", "Q471839"),
    ("Thriller", "Q2484376"),
];
const ANIMATION: u16 = 1 << 2;

/// What's known about one film of the library.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fact {
    /// The number in its IMDb address; 0: nothing is known.
    pub imdb: u32,
    pub votes: u32,
    /// Ten times the rating: 83 is 8.3. 0: none.
    pub rating: u8,
    /// Rotten Tomatoes, in percent.
    pub tomatoes: Option<u8>,
    pub genres: u16,
}

impl Fact {
    const NONE: Fact = Fact { imdb: 0, votes: 0, rating: 0, tomatoes: None, genres: 0 };

    /// For sorting: few votes count for less, so an unknown 9.8 isn't above a loved 9.0.
    pub fn weight(&self) -> f32 {
        let (r, v) = (f32::from(self.rating), self.votes as f32);
        (r * v + 65.0 * 5000.0) / (v + 5000.0)
    }

    /// "Crime · Drama"
    pub fn genre_names(&self) -> String {
        let on = GENRES.iter().enumerate().filter(|(i, _)| self.genres & (1 << i) != 0).map(|(_, g)| g.0);
        on.collect::<Vec<_>>().join(" · ")
    }
}

/// How far the download is; `stop` ends it early.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
    pub stop: AtomicBool,
}

/// Is the file there, and is it time for a new one?
pub fn stale(file: &Path) -> Option<bool> {
    let mut first = String::new();
    BufReader::new(std::fs::File::open(file).ok()?).read_line(&mut first).ok()?;
    let (head, built) = first.trim_end().split_once('\t')?;
    (head == HEAD).then(|| !(0..FRESH).contains(&(crate::time::now() - built.parse().unwrap_or(0))))
}

/// The facts for each film of `lib`, in its order (blocking, a moment). Empty without the file.
pub fn load(file: &Path, lib: &Library) -> Vec<Fact> {
    let Ok(f) = std::fs::File::open(file) else { return Vec::new() };
    matched(BufReader::new(f), lib)
}

fn matched(from: impl BufRead, lib: &Library) -> Vec<Fact> {
    let mut by_name: HashMap<String, Vec<u32>> = HashMap::new();
    for (n, m) in (0u32..).zip(&lib.movies).filter(|(_, m)| m.year > 0) {
        let title = lib.title(m);
        by_name.entry(norm(title)).or_default().push(n);
        // "Das Boot (The Boat)": either name may be the known one.
        if let Some((a, b)) = title.trim_end_matches(')').split_once(" (") {
            by_name.entry(norm(a)).or_default().push(n);
            by_name.entry(norm(b)).or_default().push(n);
        }
    }
    let mut out = vec![Fact::NONE; lib.movies.len()];
    let mut away = vec![u16::MAX; out.len()];
    for line in from.lines().map_while(Result::ok).skip(1) {
        let mut f = line.split('\t');
        let Some(all) = f.next().and_then(|n| by_name.get(n)) else { continue };
        let mut num = || f.next().and_then(|v| v.parse::<u32>().ok());
        let (Some(year), Some(series), Some(imdb), Some(rating), Some(votes)) = (num(), num(), num(), num(), num()) else { continue };
        let (tomatoes, genres) = (num().map(|t| t as u8), num().unwrap_or(0) as u16);
        for &n in all {
            let m = &lib.movies[n as usize];
            let d = u32::from(m.year).abs_diff(year) as u16;
            let i = n as usize;
            // The nearest year, then the film more people know.
            if d <= 1 && m.series == (series == 1) && (d, std::cmp::Reverse(votes)) < (away[i], std::cmp::Reverse(out[i].votes)) {
                away[i] = d;
                out[i] = Fact { imdb, votes, rating: rating.min(100) as u8, tomatoes, genres };
            }
        }
    }
    out
}

// ---------- fetching ----------

fn ask(query: &str) -> Option<String> {
    let url = format!("https://query.wikidata.org/sparql?query={}", films::encode(query));
    let once = || {
        let r = films::Request { headers: &["Accept: text/csv".into()], max: 40 << 20, secs: 100, ..films::Request::new(&url) };
        films::request(&r).filter(|(s, _)| *s == 200).and_then(|(_, b)| String::from_utf8(b).ok())
    };
    // It's busy now and then.
    once().or_else(|| {
        std::thread::sleep(std::time::Duration::from_secs(5));
        once()
    })
}

/// One line of CSV; quotes only around fields that need them.
pub fn fields(line: &str) -> Vec<String> {
    let (mut out, mut quoted) = (vec![String::new()], false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                out.last_mut().unwrap_or(&mut String::new()).push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(String::new()),
            c => {
                if let Some(l) = out.last_mut() {
                    l.push(c);
                }
            }
        }
    }
    out
}

fn imdb_number(s: &str) -> Option<u32> {
    s.trim().strip_prefix("tt")?.parse().ok()
}

/// Rows of "label, year, tt…, score" → (name, year, imdb) and the best percentage.
fn read_rows(csv: &str) -> HashMap<(String, u16, u32), Option<u8>> {
    let mut out: HashMap<(String, u16, u32), Option<u8>> = HashMap::new();
    for line in csv.lines().skip(1) {
        let f = fields(line);
        let [label, year, tt, score] = &f[..] else { continue };
        let (Some(tt), Ok(year)) = (imdb_number(tt), year.trim().parse()) else { continue };
        let name = norm(label);
        if name.is_empty() {
            continue;
        }
        // "73%" is the Tomatometer; "7.1/10" is another number.
        let score = score.trim().strip_suffix('%').and_then(|s| s.parse::<f32>().ok()).map(|s| s as u8);
        let e = out.entry((name, year, tt)).or_default();
        *e = (*e).max(score);
    }
    out
}

/// IMDb's table, only what enough people rated, in the order of its numbers.
fn read_ratings(gz: impl std::io::Read) -> Vec<(u32, u8, u32)> {
    let lines = BufReader::new(flate2::read::GzDecoder::new(gz)).lines().map_while(Result::ok);
    let one = |l: String| {
        let mut f = l.split('\t');
        let (tt, r, v) = (imdb_number(f.next()?)?, f.next()?.parse::<f32>().ok()?, f.next()?.parse().ok()?);
        (v >= FEWEST_VOTES).then_some((tt, (r * 10.0).round() as u8, v))
    };
    let mut v: Vec<_> = lines.filter_map(one).collect();
    v.sort_unstable();
    v
}

const LABELS: &str = "rdfs:label ?l. FILTER(LANG(?l) IN (\"en\",\"mul\")) BIND(YEAR(?d) AS ?y) \
                      OPTIONAL { ?f p:P444 ?st. ?st ps:P444 ?rt; pq:P447 wd:Q105584. } }";

fn films_of(year: u16) -> String {
    format!(
        "SELECT DISTINCT ?l ?y ?i ?rt WHERE {{ ?f wdt:P31 wd:Q11424; wdt:P345 ?i; wdt:P577 ?d. \
         FILTER(?d >= \"{year}-01-01T00:00:00Z\"^^xsd:dateTime && ?d < \"{}-01-01T00:00:00Z\"^^xsd:dateTime) ?f {LABELS}",
        year + 1
    )
}

fn animated() -> String {
    format!(
        "SELECT DISTINCT ?l ?y ?i ?rt WHERE {{ VALUES ?t {{ wd:Q202866 wd:Q29168811 }} ?f wdt:P31 ?t; wdt:P345 ?i; wdt:P577 ?d; {LABELS}"
    )
}

fn series() -> String {
    format!(
        "SELECT DISTINCT ?l ?y ?i ?rt WHERE {{ VALUES ?t {{ wd:Q5398426 wd:Q1259759 wd:Q63952888 wd:Q117467246 wd:Q581714 }} \
         ?f wdt:P31 ?t; wdt:P345 ?i; wdt:P580 ?d; {LABELS}"
    )
}

/// Runs the jobs, a few at a time.
fn each<T: Send>(jobs: &[String], p: &Progress, take: impl Fn(usize, Option<String>) -> T + Sync) -> Vec<T> {
    let (at, out) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..WORKERS {
            s.spawn(|| loop {
                let i = at.fetch_add(1, Relaxed);
                let Some(q) = jobs.get(i).filter(|_| !p.stop.load(Relaxed)) else { return };
                let got = take(i, ask(q));
                p.done.fetch_add(1, Relaxed);
                out.lock().unwrap_or_else(|e| e.into_inner()).push(got);
            });
        }
    });
    out.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// Fetches everything and writes the file (blocking, some minutes). A part that fails keeps what
/// the last file had.
pub fn build(file: &Path, p: &Progress) -> Result<(), String> {
    let this_year = crate::time::civil(crate::time::now() / 86400).0 as u16;
    let years: Vec<u16> = (FIRST_YEAR..=this_year + 1).collect();
    let mut lists: Vec<String> = years.iter().map(|y| films_of(*y)).collect();
    lists.extend([animated(), series()]);
    p.total.store(lists.len() + GENRES.len(), Relaxed);

    let r = films::Request { max: 60 << 20, secs: 300, ..films::Request::new("https://datasets.imdbws.com/title.ratings.tsv.gz") };
    let Some((200, gz)) = films::request(&r) else { return Err("IMDb's ratings couldn't be fetched. Try again later.".into()) };
    let rated = read_ratings(&gz[..]);
    drop(gz);
    if rated.is_empty() {
        return Err("IMDb's ratings couldn't be read.".into());
    }
    p.done.fetch_add(1, Relaxed);

    let kinds: Vec<(usize, String)> = GENRES
        .iter()
        .enumerate()
        .filter(|(_, g)| !g.1.is_empty())
        .map(|(i, g)| (i, format!("SELECT DISTINCT ?i WHERE {{ ?f wdt:P136/wdt:P279? wd:{}; wdt:P31 wd:Q11424; wdt:P345 ?i. }}", g.1)))
        .collect();
    let genres = Mutex::new(vec![0u16; rated.len()]);
    let queries: Vec<String> = kinds.iter().map(|k| k.1.clone()).collect();
    let missed = each(&queries, p, |i, got| {
        let bit = 1u16 << kinds[i].0;
        let Some(csv) = got else { return bit };
        let mut all = genres.lock().unwrap_or_else(|e| e.into_inner());
        for n in csv.lines().skip(1).filter_map(imdb_number).filter_map(|t| rated.binary_search_by_key(&t, |r| r.0).ok()) {
            all[n] |= bit;
        }
        0
    });
    let missed_genres = missed.into_iter().fold(0, |a, b| a | b);
    let mut genres = genres.into_inner().unwrap_or_else(|e| e.into_inner());
    // A genre that couldn't be read keeps its films from last time.
    let old = std::fs::read_to_string(file).unwrap_or_default();
    if missed_genres != 0 {
        for f in old.lines().skip(1).map(|l| l.split('\t').collect::<Vec<_>>()).filter(|f| f.len() == 8) {
            let known = f[3].parse::<u32>().ok().and_then(|t| rated.binary_search_by_key(&t, |r| r.0).ok());
            if let (Some(n), Ok(g)) = (known, f[7].parse::<u16>()) {
                genres[n] |= g & missed_genres;
            }
        }
    }

    let tmp = file.with_extension("tmp");
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let fail = |e: std::io::Error| format!("Couldn't save the ratings: {e}");
    let mut w = std::io::BufWriter::new(std::fs::File::create(&tmp).map_err(fail)?);
    writeln!(w, "{HEAD}\t{}", crate::time::now()).map_err(fail)?;
    let w = Mutex::new(w);
    let animated_at = years.len();
    let failed: Vec<usize> = each(&lists, p, |i, got| {
        let Some(csv) = got else { return Some(i) };
        let mut text = String::new();
        for ((name, year, tt), score) in read_rows(&csv) {
            let known = rated.binary_search_by_key(&tt, |r| r.0).ok();
            let (rating, votes) = known.map_or((0, 0), |n| (rated[n].1, rated[n].2));
            if known.is_none() && score.is_none() {
                continue;
            }
            let g = known.map_or(0, |n| genres[n]) | if i == animated_at { ANIMATION } else { 0 };
            let score = score.map_or(String::new(), |s| s.to_string());
            text += &format!("{name}\t{year}\t{}\t{tt}\t{rating}\t{votes}\t{score}\t{g}\n", u8::from(i > animated_at));
        }
        w.lock().unwrap_or_else(|e| e.into_inner()).write_all(text.as_bytes()).err().map(|_| i)
    })
    .into_iter()
    .flatten()
    .collect();
    let stop = |why: &str| {
        let _ = std::fs::remove_file(&tmp);
        Err(why.to_string())
    };
    if p.stop.load(Relaxed) {
        return stop("");
    }
    if failed.len() * 2 > lists.len() {
        return stop("Wikidata is too busy right now. Try again later.");
    }
    let mut w = w.into_inner().unwrap_or_else(|e| e.into_inner());
    for line in old.lines().skip(1) {
        let mut f = line.split('\t').skip(1);
        let (year, series) = (f.next().and_then(|y| y.parse::<u16>().ok()).unwrap_or(0), f.next() == Some("1"));
        let from = if series { animated_at + 1 } else { usize::from(year.saturating_sub(FIRST_YEAR)) };
        if failed.contains(&from) {
            writeln!(w, "{line}").map_err(fail)?;
        }
    }
    w.flush().map_err(fail)?;
    drop(w);
    std::fs::rename(&tmp, file).map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_tables() {
        assert_eq!(fields("\"Good, the \"\"Bad\"\"\",1966,tt1,"), ["Good, the \"Bad\"", "1966", "tt1", ""]);
        let rows = read_rows("l,y,i,rt\r\nHeat,1995,tt0113277,88%\r\nHeat,1995,tt0113277,7.9/10\r\nHeat,1995,tt0113277,\r\nQ1,x,tt5,\r\n");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[&("heat".to_string(), 1995, 113_277)], Some(88));
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(b"tconst\taverageRating\tnumVotes\ntt0113277\t8.3\t760000\ntt0000009\t5.0\t12\n").unwrap();
        assert_eq!(read_ratings(&gz.finish().unwrap()[..]), [(113_277, 83, 760_000)]);
    }

    #[test]
    fn finds_the_films() {
        let lib = "tidyfold-films 2\t1\nR\tMovies\thttp://a/\thttp://a/\nR\tTV Series\thttp://b/\thttp://b/\n\
                   F\tDas Boot (The Boat)\t1981\t2\t0\t0\t0\t0\t0\td/\nF\tHeat\t1995\t2\t0\t0\t0\t0\t0\th/\nF\tHeat\t1995\t2\t0\t0\t0\t0\t1\th/\n";
        let lib = Library::read(lib.into()).unwrap();
        let table =
            "head\t1\nheat\t1996\t0\t5\t50\t900\t\t1\nheat\t1995\t0\t113277\t83\t760000\t88\t8256\nheat\t1995\t0\t7\t60\t300\t\t0\n\
                     das boot\t1981\t0\t82096\t84\t270000\t98\t64\nheat\t2015\t1\t9\t70\t500\t\t0\n";
        let f = matched(table.as_bytes(), &lib);
        assert_eq!(f.iter().map(|f| f.imdb).collect::<Vec<_>>(), [82096, 113_277, 0]);
        assert_eq!((f[1].tomatoes, f[1].genre_names().as_str()), (Some(88), "Drama · Thriller"));
        let small = Fact { rating: 98, votes: 200, ..Fact::NONE };
        assert!(f[1].weight() > small.weight());
    }

    /// By hand, as it uses the internet: `TIDYFOLD_RATINGS=<file> cargo test real_tables -- --ignored`
    #[test]
    #[ignore]
    fn real_tables() {
        let file = std::path::PathBuf::from(std::env::var("TIDYFOLD_RATINGS").unwrap());
        build(&file, &Progress::default()).unwrap();
        assert_eq!(stale(&file), Some(false));
    }
}
