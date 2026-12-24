//! What a film is about: its story, director and actors, from Wikidata and Wikipedia. Asked for
//! only when a film's page or "About this film" is opened, and kept on this computer after that.
use crate::films::{self, Json};
use eframe::egui;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct About {
    pub story: String,
    pub minutes: u32,
    pub directors: String,
    pub cast: String,
    /// The Wikipedia page the story is from.
    pub page: String,
}

pub enum State<'a> {
    Looking,
    /// Nothing known, or no answer.
    Nothing,
    Here(&'a About),
}

enum Slot {
    Asked(Receiver<Option<About>>),
    /// No answer, and when: asked again a minute later.
    Failed(i64),
    Here(About),
}

pub struct Abouts {
    dir: PathBuf,
    have: HashMap<u32, Slot>,
}

const LONGEST: usize = 700;

impl Abouts {
    pub fn new(dir: PathBuf) -> Abouts {
        Abouts { dir, have: HashMap::new() }
    }

    /// Nothing is on its way (for screenshots).
    pub fn settled(&self) -> bool {
        !self.have.values().any(|s| matches!(s, Slot::Asked(_)))
    }

    /// What's known about the film with this IMDb number; asks for it the first time.
    pub fn get(&mut self, ctx: &egui::Context, imdb: u32) -> State<'_> {
        if imdb == 0 {
            return State::Nothing;
        }
        let now = crate::time::now();
        if let Some(Slot::Asked(rx)) = self.have.get(&imdb) {
            match rx.try_recv() {
                Ok(got) => _ = self.have.insert(imdb, got.map_or(Slot::Failed(now), Slot::Here)),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => _ = self.have.insert(imdb, Slot::Failed(now)),
                Err(_) => {}
            }
        }
        if matches!(self.have.get(&imdb), Some(Slot::Failed(when)) if !(0..60).contains(&(now - when))) {
            self.have.remove(&imdb);
        }
        let dir = &self.dir;
        let slot = self.have.entry(imdb).or_insert_with(|| {
            let (tx, rx) = channel();
            let (file, ctx) = (dir.join(imdb.to_string()), ctx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(look(&file, imdb));
                ctx.request_repaint();
            });
            Slot::Asked(rx)
        });
        match slot {
            Slot::Asked(_) => State::Looking,
            Slot::Here(a) if *a != About::default() => State::Here(a),
            _ => State::Nothing,
        }
    }
}

fn look(file: &Path, imdb: u32) -> Option<About> {
    if let Some(a) = std::fs::read_to_string(file).ok().and_then(|t| read(&t)) {
        return Some(a);
    }
    let a = fetch(imdb)?;
    let _ = crate::watch::private(file, &write(&a));
    Some(a)
}

fn write(a: &About) -> String {
    let one = |s: &str| s.replace(|c: char| c.is_control(), " ");
    [&a.minutes.to_string(), &a.directors, &a.cast, &a.page, &a.story].map(|s| one(s)).join("\n") + "\n"
}

fn read(text: &str) -> Option<About> {
    let mut l = text.lines().map(str::to_string);
    let mut next = || l.next();
    Some(About { minutes: next()?.parse().ok()?, directors: next()?, cast: next()?, page: next()?, story: next()? })
}

fn get(url: &str, headers: &[String]) -> Option<String> {
    let r = films::Request { headers, max: 2 << 20, secs: 20, ..films::Request::new(url) };
    films::request(&r).filter(|(s, _)| *s == 200).and_then(|(_, b)| String::from_utf8(b).ok())
}

fn fetch(imdb: u32) -> Option<About> {
    // Names that are the same in every language are filed under "mul".
    let query = format!(
        "SELECT (SAMPLE(?a) AS ?page) (MAX(?m) AS ?min) (GROUP_CONCAT(DISTINCT STR(?dl);separator=\"|\") AS ?dir) \
         (GROUP_CONCAT(DISTINCT STR(?cl);separator=\"|\") AS ?cast) WHERE {{ ?f wdt:P345 \"tt{imdb:07}\". \
         OPTIONAL {{ ?a schema:about ?f; schema:isPartOf <https://en.wikipedia.org/>. }} OPTIONAL {{ ?f wdt:P2047 ?m. }} \
         OPTIONAL {{ ?f wdt:P57 ?d. ?d rdfs:label ?dl. FILTER(LANG(?dl) IN (\"en\",\"mul\")) }} \
         OPTIONAL {{ ?f wdt:P161 ?c. ?c rdfs:label ?cl. FILTER(LANG(?cl) IN (\"en\",\"mul\")) }} }}"
    );
    let csv = get(&format!("https://query.wikidata.org/sparql?query={}", films::encode(&query)), &["Accept: text/csv".into()])?;
    let mut a = known(&csv);
    if let Some(title) = a.page.rsplit_once("/wiki/").map(|p| p.1) {
        let url = format!(
            "https://en.wikipedia.org/w/api.php?action=query&prop=extracts&exintro=1&explaintext=1&redirects=1&format=json&titles={title}"
        );
        a.story = story(&get(&url, &[])?);
    }
    Some(a)
}

fn known(csv: &str) -> About {
    let f = crate::ratings::fields(csv.lines().nth(1).unwrap_or(""));
    let names = |i: usize, most: usize| {
        f.get(i).map_or("", |s| s.trim()).split('|').filter(|n| !n.is_empty()).take(most).collect::<Vec<_>>().join(", ")
    };
    let page = f.first().map(|p| p.trim()).filter(|p| p.starts_with("https://en.wikipedia.org/wiki/")).unwrap_or("");
    About {
        page: page.into(),
        minutes: f.get(1).and_then(|m| m.trim().parse::<f64>().ok()).map_or(0, |m| m as u32),
        directors: names(2, 3),
        cast: names(3, 8),
        story: String::new(),
    }
}

/// The start of the page, up to the end of a sentence.
fn story(json: &str) -> String {
    let all = films::parse(json);
    let pages = all.as_ref().and_then(|j| j.get("query")?.get("pages"));
    let text = match pages {
        Some(Json::Obj(p)) => p.first().and_then(|(_, p)| p.get("extract")?.str()).unwrap_or(""),
        _ => "",
    };
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let Some((cut, _)) = text.char_indices().nth(LONGEST) else { return text };
    let short = &text[..cut];
    short.rfind(". ").filter(|i| *i > 150).map_or_else(|| format!("{short}…"), |i| short[..=i].to_string())
}

/// Draws it: the length, the story, who made it.
pub fn show(ui: &mut egui::Ui, p: &crate::theme::Pal, a: &About, with_story: bool) {
    use egui::RichText;
    if with_story && !a.story.is_empty() {
        ui.add(egui::Label::new(RichText::new(&a.story).size(13.0).color(p.text)).wrap());
        ui.add_space(4.0);
    }
    let length = if a.minutes > 0 { format!("{} h {:02} min", a.minutes / 60, a.minutes % 60) } else { String::new() };
    for (what, who) in [("Length", &length), ("Director", &a.directors), ("Actors", &a.cast)] {
        if !who.is_empty() {
            ui.add(egui::Label::new(RichText::new(format!("{what}: {who}")).size(12.5).color(p.muted)).wrap());
        }
    }
    if with_story && !a.story.is_empty() {
        let l = egui::Label::new(RichText::new("From Wikipedia, CC BY-SA").size(11.5).color(p.accent)).sense(egui::Sense::click());
        if ui.add(l).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(&a.page).clicked() {
            crate::widgets::open_path(Path::new(&a.page));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_answers() {
        let a = known("page,min,dir,cast\r\nhttps://en.wikipedia.org/wiki/Heat_(1995_film),170,Michael Mann,Al Pacino|Robert De Niro\r\n");
        assert_eq!((a.minutes, a.directors.as_str(), a.cast.as_str()), (170, "Michael Mann", "Al Pacino, Robert De Niro"));
        assert_eq!(known("page,min\r\nhttp://evil/wiki/x,,,\r\n"), About::default());
        assert_eq!(known(""), About::default());
        let long = "One two. ".repeat(200);
        let s = story(&format!("{{\"query\":{{\"pages\":{{\"5\":{{\"extract\":\"A film.\\nMore. {long}\"}}}}}}}}"));
        assert!(s.starts_with("A film. More. One two.") && s.ends_with('.') && s.len() <= LONGEST);
        assert_eq!((story("{}"), story("junk")), (String::new(), String::new()));
        let a = About { story: "It\nis".into(), ..a };
        assert_eq!(read(&write(&a)).unwrap().story, "It is");
    }

    #[test]
    #[ignore = "asks Wikidata and Wikipedia"]
    fn a_real_film() {
        let a = fetch(468_569).unwrap();
        println!("{a:?}");
        assert!(a.directors.contains("Nolan") && a.story.contains("Batman") && a.minutes > 100);
    }
}
