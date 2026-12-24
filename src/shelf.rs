//! What the person keeps about films: Watch later, what they've watched, the genres they like, and
//! their streaming sites. One small text file, only on this computer.
use std::path::{Path, PathBuf};

/// A film, a series, an episode or a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// The library's name for it, else its address or path.
    pub key: String,
    pub title: String,
    /// Where it was, for one the library doesn't know.
    pub url: String,
    pub when: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Site {
    pub name: String,
    pub url: String,
}

#[derive(Default)]
pub struct Shelf {
    file: PathBuf,
    /// The newest first.
    pub list: Vec<Entry>,
    pub watched: Vec<Entry>,
    pub sites: Vec<Site>,
    /// Playlists, in the order they were made; what is on one, in the order it plays.
    pub lists: Vec<(String, Vec<Entry>)>,
    /// How much a genre counts: 0 off, 1 sometimes, 3 mostly.
    pub likes: Vec<(String, u8)>,
    /// Goes up with every change.
    pub edition: u32,
}

const MOST: usize = 5000;

impl Shelf {
    pub fn load(file: &Path) -> Shelf {
        let text = std::fs::read_to_string(file).ok();
        let mut s = Shelf { file: file.into(), ..Default::default() };
        if text.is_none() {
            s.likes = [("Thriller", 3), ("Action", 3), ("Comedy", 1), ("Romance", 1)].map(|(g, n)| (g.to_string(), n)).into();
            let sites =
                [("Bioscope+", "https://www.bioscopeplus.com/"), ("Bongo", "https://bongobd.com/"), ("iflix", "https://play.iflix.com/")];
            s.sites = sites.map(|(n, u)| Site { name: n.into(), url: u.into() }).into();
        }
        for line in text.unwrap_or_default().lines() {
            match line.split('\t').collect::<Vec<_>>()[..] {
                [kind @ ("L" | "W"), when, key, title, url] => {
                    let e = Entry { key: key.into(), title: title.into(), url: url.into(), when: when.parse().unwrap_or(0) };
                    if kind == "L" { &mut s.list } else { &mut s.watched }.push(e);
                }
                ["P", name] => s.lists.push((name.into(), Vec::new())),
                ["I", when, key, title, url] => {
                    if let Some(l) = s.lists.last_mut() {
                        l.1.push(Entry { key: key.into(), title: title.into(), url: url.into(), when: when.parse().unwrap_or(0) });
                    }
                }
                ["S", name, url] if is_link(url) => s.sites.push(Site { name: name.into(), url: url.into() }),
                ["G", name, n] => s.likes.push((name.into(), n.parse().unwrap_or(0).min(3))),
                _ => {}
            }
        }
        s
    }

    fn save(&mut self) {
        self.edition += 1;
        let clean = |s: &str| s.replace(|c: char| c.is_control(), " ");
        let mut t = String::new();
        for (kind, all) in [("L", &self.list), ("W", &self.watched)] {
            for e in all.iter().take(MOST) {
                t += &format!("{kind}\t{}\t{}\t{}\t{}\n", e.when, clean(&e.key), clean(&e.title), clean(&e.url));
            }
        }
        for (name, all) in &self.lists {
            t += &format!("P\t{}\n", clean(name));
            for e in all.iter().take(MOST) {
                t += &format!("I\t{}\t{}\t{}\t{}\n", e.when, clean(&e.key), clean(&e.title), clean(&e.url));
            }
        }
        for s in &self.sites {
            t += &format!("S\t{}\t{}\n", clean(&s.name), clean(&s.url));
        }
        for (g, n) in &self.likes {
            t += &format!("G\t{g}\t{n}\n");
        }
        let _ = crate::watch::private(&self.file, &t);
    }

    pub fn listed(&self, key: &str) -> bool {
        self.list.iter().any(|e| e.key == key)
    }

    pub fn seen(&self, key: &str) -> bool {
        self.watched.iter().any(|e| e.key == key)
    }

    /// Puts it on Watch later, or takes it off.
    pub fn list_or_not(&mut self, key: &str, title: &str, url: &str) {
        flip(&mut self.list, key, title, url);
        self.save();
    }

    pub fn seen_or_not(&mut self, key: &str, title: &str, url: &str) {
        flip(&mut self.watched, key, title, url);
        self.save();
    }

    /// It was watched to the end: again on top, if it was before.
    pub fn saw(&mut self, key: &str, title: &str, url: &str) {
        self.watched.retain(|e| e.key != key);
        flip(&mut self.watched, key, title, url);
        self.save();
    }

    /// An empty playlist with a name no other has; its place.
    pub fn new_list(&mut self) -> usize {
        let name = (1..).map(|n| format!("Playlist {n}")).find(|n| !self.lists.iter().any(|l| l.0 == *n));
        self.lists.push((name.unwrap_or_default(), Vec::new()));
        self.save();
        self.lists.len() - 1
    }

    pub fn on_list(&self, i: usize, key: &str) -> bool {
        self.lists.get(i).is_some_and(|l| l.1.iter().any(|e| e.key == key))
    }

    /// Puts it at the end of a playlist, or takes it off.
    pub fn put(&mut self, i: usize, key: &str, title: &str, url: &str) {
        let Some((_, all)) = self.lists.get_mut(i) else { return };
        let many = all.len();
        all.retain(|e| e.key != key);
        if all.len() == many {
            all.push(Entry { key: key.into(), title: title.into(), url: url.into(), when: crate::time::now() });
        }
        self.save();
    }

    /// One place earlier or later.
    pub fn shift(&mut self, i: usize, key: &str, by: isize) {
        let Some((_, all)) = self.lists.get_mut(i) else { return };
        let Some(at) = all.iter().position(|e| e.key == key) else { return };
        if let Some(to) = at.checked_add_signed(by).filter(|t| *t < all.len()) {
            all.swap(at, to);
            self.save();
        }
    }

    pub fn rename(&mut self, i: usize, name: &str) {
        let name: String = name.trim().chars().take(60).collect();
        if let (Some(l), false) = (self.lists.get_mut(i), name.is_empty()) {
            l.0 = name;
            self.save();
        }
    }

    pub fn drop_list(&mut self, i: usize) {
        if i < self.lists.len() {
            self.lists.remove(i);
            self.save();
        }
    }

    /// Off, sometimes, mostly, off…
    pub fn like(&mut self, genre: &str) {
        match self.likes.iter_mut().find(|l| l.0 == genre) {
            Some(l) => l.1 = [1, 3, 3, 0][l.1 as usize % 4],
            None => self.likes.push((genre.into(), 1)),
        }
        self.save();
    }

    pub fn liked(&self, genre: &str) -> u8 {
        self.likes.iter().find(|l| l.0 == genre).map_or(0, |l| l.1)
    }

    /// Adds every link in `text`; a name only when there is one link. How many were new.
    pub fn add_sites(&mut self, text: &str, name: &str) -> usize {
        let links = links(text);
        let before = self.sites.len();
        for url in &links {
            if !self.sites.iter().any(|s| s.url == *url) {
                let host = url.split_once("://").map_or("", |u| u.1).split('/').next().unwrap_or("");
                let own = links.len() == 1 && !name.trim().is_empty();
                let name = if own { name.trim() } else { host.strip_prefix("www.").unwrap_or(host) };
                self.sites.push(Site { name: name.chars().take(60).collect(), url: url.clone() });
            }
        }
        if self.sites.len() > before {
            self.save();
        }
        self.sites.len() - before
    }

    pub fn drop_site(&mut self, i: usize) {
        if i < self.sites.len() {
            self.sites.remove(i);
            self.save();
        }
    }
}

fn flip(all: &mut Vec<Entry>, key: &str, title: &str, url: &str) {
    let many = all.len();
    all.retain(|e| e.key != key);
    if all.len() == many {
        all.insert(0, Entry { key: key.into(), title: title.into(), url: url.into(), when: crate::time::now() });
    }
}

fn is_link(url: &str) -> bool {
    let rest = url.strip_prefix("https://").or(url.strip_prefix("http://"));
    rest.is_some_and(|r| {
        r.starts_with(|c: char| c.is_alphanumeric())
            && !url.contains(|c: char| c.is_whitespace() || c.is_control() || "\"'<>\\".contains(c))
    })
}

/// Every web address in a pasted text, once; "example.com" alone counts too.
fn links(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |u: &str| {
        let mut u = u.trim_end_matches(['.', ';', ':']).to_string();
        if u.split_once("://").is_some_and(|(_, r)| !r.contains('/')) {
            u.push('/');
        }
        if is_link(&u) && !out.contains(&u) {
            out.push(u);
        }
    };
    let ends = |c: char| c.is_whitespace() || "()[]'\"<>,".contains(c);
    text.split(ends).filter_map(|w| w.find("http://").or(w.find("https://")).map(|i| &w[i..])).for_each(&mut add);
    let bare = text.trim();
    if !text.contains("://") && bare.contains('.') && !bare.contains(char::is_whitespace) {
        add(&format!("https://{bare}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_was_put_there() {
        let dir = std::env::temp_dir().join(format!("tidyfold-shelf-{}", std::process::id()));
        let file = dir.join("shelf");
        let mut s = Shelf::load(&file);
        assert_eq!((s.liked("Thriller"), s.sites.len()), (3, 3));
        s.list_or_not("f:heat|1995", "Heat", "http://a/heat/");
        s.saw("f:heat|1995", "Heat\tx", "http://a/heat/");
        s.saw("f:up|2009", "Up", "");
        s.saw("f:heat|1995", "Heat", "http://a/heat/");
        s.like("Thriller");
        s.like("War");
        assert_eq!(s.add_sites("* https://one.example (ok)\n[two](http://www.two.example/x), https://one.example/", ""), 2);
        let mut again = Shelf::load(&file);
        assert_eq!((&again.list, &again.watched, &again.sites), (&s.list, &s.watched, &s.sites));
        assert_eq!(again.watched.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["Heat", "Up"]);
        assert_eq!((again.liked("Thriller"), again.liked("War")), (0, 1));
        again.list_or_not("f:heat|1995", "", "");
        assert!(!again.listed("f:heat|1995") && again.seen("f:heat|1995"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn playlists_keep_their_order() {
        let dir = std::env::temp_dir().join(format!("tidyfold-lists-{}", std::process::id()));
        let mut s = Shelf::load(&dir.join("shelf"));
        assert_eq!((s.new_list(), s.new_list()), (0, 1));
        for k in ["a", "b", "c"] {
            s.put(1, k, k, "http://x/");
        }
        s.shift(1, "c", -1);
        s.shift(1, "a", -1);
        s.rename(1, " Eid\tnight ");
        s.rename(0, " ");
        s.put(1, "b", "", "");
        let mut again = Shelf::load(&dir.join("shelf"));
        assert_eq!(again.lists[1].1.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(), ["a", "c"]);
        assert_eq!((again.lists[0].0.as_str(), again.lists[1].0.as_str()), ("Playlist 1", "Eid night"));
        assert!(again.on_list(1, "c") && !again.on_list(0, "c") && !again.on_list(9, "c"));
        again.drop_list(0);
        assert_eq!(again.new_list(), 1);
        assert_eq!(again.lists[1].0, "Playlist 1");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_web_links() {
        assert_eq!(links("bongobd.com"), ["https://bongobd.com/"]);
        assert!(links("file:///etc/passwd javascript://x hello").is_empty());
        assert!(!is_link("https://-x"));
    }
}
