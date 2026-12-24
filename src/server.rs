//! Media servers: an FTP server, or a web server that shows a folder as a page of links (what many
//! internet providers call their "FTP server"). Both are read through the system's own `curl`, so
//! the app carries no network code. Addresses and passwords go to curl on its standard input,
//! never on its command line, where other users of the computer could read them.
use std::cmp::Ordering;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

#[derive(Clone, PartialEq)]
pub struct Server {
    pub name: String,
    /// The top folder, ending in '/'.
    pub url: String,
    pub user: String,
    pub password: String,
}

/// By hand, so that a password can't end up in a log.
impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server").field("name", &self.name).field("url", &self.url).field("user", &self.user).finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// As a person reads it.
    pub name: String,
    /// Whole and percent-encoded, without name or password.
    pub url: String,
    pub dir: bool,
    pub size: Option<u64>,
    /// When it was put there, by the server's clock; 0 when it doesn't say.
    pub added: i64,
}

const MAX_BODY: usize = 20 * 1024 * 1024;
const CONNECT_SECS: u32 = 4;

/// Why a folder couldn't be read, the least telling first: when several ways of reaching a server
/// fail, the last one in this list is the one worth saying.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fail {
    Unreachable,
    Slow,
    NoCurl,
    Certificate,
    NotAList,
    TooBig,
    Missing,
    Status(u32),
    Forbidden,
    Login,
    Moved(String),
}

impl Fail {
    fn say(&self) -> String {
        match self {
            Fail::Unreachable => "Can't reach the server".into(),
            Fail::Slow => "The server took too long to answer".into(),
            Fail::NoCurl => "curl isn't installed on this computer".into(),
            Fail::Certificate => "The server's security certificate isn't trusted".into(),
            Fail::NotAList => "This page isn't a list of files".into(),
            Fail::TooBig => "This list is too big to open".into(),
            Fail::Missing => "That folder isn't there".into(),
            Fail::Status(n) => format!("The server reported an error ({n})"),
            Fail::Forbidden => "The server doesn't allow this".into(),
            Fail::Login => "Wrong name or password".into(),
            Fail::Moved(to) => format!("The server sends you elsewhere. Add this address instead: {to}"),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Addresses

#[derive(Clone, Debug)]
struct Url {
    scheme: String,
    /// host or host:port, lower case, without the scheme's usual port
    host: String,
    /// percent-encoded, starts with '/', without "." or ".." parts
    path: String,
}

impl Url {
    fn parse(s: &str) -> Option<Url> {
        let (scheme, rest) = s.split_once("://")?;
        let scheme = scheme.to_ascii_lowercase();
        let port = match scheme.as_str() {
            "http" => ":80",
            "https" => ":443",
            "ftp" => ":21",
            _ => return None,
        };
        let rest = rest.split(['?', '#']).next().unwrap_or("");
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let authority = authority.rsplit('@').next().unwrap_or("").to_lowercase();
        let host = authority.strip_suffix(port).unwrap_or(&authority).to_string();
        valid_host(&host).then(|| Url { scheme, host, path: clean_path(&encode_href(path)) })
    }

    fn text(&self) -> String {
        format!("{}://{}{}", self.scheme, self.host, self.path)
    }

    fn folder(mut self) -> Url {
        if !self.path.ends_with('/') {
            self.path.push('/');
        }
        self
    }

    /// The path's parts, decoded, so that two spellings of one name compare equal.
    fn parts(&self) -> Vec<Vec<u8>> {
        self.path.split('/').filter(|p| !p.is_empty()).map(decode).collect()
    }

    fn same_origin(&self, other: &Url) -> bool {
        self.scheme == other.scheme && self.host == other.host
    }

    /// May a password meant for `self` go to `to`? Only to the same place, or to its https twin.
    fn trusts(&self, to: &Url) -> bool {
        self.same_origin(to) || (self.scheme == "http" && to.scheme == "https" && self.host == to.host && !self.host.contains(':'))
    }
}

fn valid_host(host: &str) -> bool {
    let (name, port) = if let Some(rest) = host.strip_prefix('[') {
        let Some((ip, after)) = rest.split_once(']') else { return false };
        if ip.parse::<std::net::Ipv6Addr>().is_err() || !(after.is_empty() || after.starts_with(':')) {
            return false;
        }
        ("v6", after.strip_prefix(':'))
    } else {
        match host.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (host, None),
        }
    };
    !name.is_empty()
        && !name.starts_with('-')
        && name.chars().all(|c| c.is_alphanumeric() || ".-_".contains(c))
        && port.is_none_or(|p| p.parse::<u16>().is_ok())
}

/// Resolves "." and ".." the way a browser does, also when they are written as %2E.
fn clean_path(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut slash = true;
    for part in path.split('/').skip(1) {
        slash = false;
        match decode(part).as_slice() {
            b"" | b"." => slash = true,
            b".." => {
                out.pop();
                slash = true;
            }
            _ => out.push(part),
        }
    }
    let mut s = String::from("/");
    s.push_str(&out.join("/"));
    if slash && !out.is_empty() {
        s.push('/');
    }
    s
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

fn decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Percent-encodes everything but letters, digits and the bytes in `keep`.
fn encode(s: &[u8], keep: &str) -> String {
    let mut out = String::new();
    for &b in s {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) || keep.as_bytes().contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A link from a page is mostly encoded already: encode only what still may not be in a URL.
fn encode_href(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::new();
    for (i, &c) in b.iter().enumerate() {
        let escape = c == b'%' && i + 2 < b.len() && hex(b[i + 1]).is_some() && hex(b[i + 2]).is_some();
        if escape {
            out.push('%');
        } else {
            out.push_str(&encode(&[c], "!$&'()*+,;=:@/"));
        }
    }
    out
}

fn shown(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

// ---------------------------------------------------------------------------------------------
// curl

/// A value in curl's config file. Line breaks are dropped: they would start a new option.
fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\r' | '\n' | '\0' => {}
            '\\' | '"' => {
                out.push('\\');
                out.push(c);
            }
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn config(url: &str, login: Option<(&str, &str)>, max_secs: u32) -> String {
    let mut c = format!("url = {}\n", quoted(url));
    if let Some((user, password)) = login {
        // the ':' is always there, or curl would stop to ask for a password
        c += &format!("user = {}\n", quoted(&format!("{user}:{password}")));
        // for web pages: send it only once the server asks
        if !url.starts_with("ftp:") {
            c += "anyauth\n";
        }
    }
    c += &format!(
        "silent\ngloboff\ncompressed\nproto = \"=http,https,ftp\"\nproto-redir = \"=http,https\"\n\
         connect-timeout = {CONNECT_SECS}\nmax-time = {max_secs}\nmax-filesize = {MAX_BODY}\n\
         user-agent = \"tidyfold/{}\"\nwrite-out = \"\\n%{{http_code}}\\n%{{redirect_url}}\"\n",
        option_env!("CARGO_PKG_VERSION").unwrap_or("0")
    );
    c
}

struct Answer {
    body: Vec<u8>,
    code: u32,
    redirect: String,
}

/// One request. Redirects are not followed here, so that `fetch` decides who gets the password.
fn curl(config: &str) -> Result<Answer, Fail> {
    let mut c = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    // no console window on Windows
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    // -q first: a person's own .curlrc must not change what we asked for
    c.args(["-q", "-K", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = c.spawn().map_err(|_| Fail::NoCurl)?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(config.as_bytes());
    }
    let mut out = Vec::new();
    let room = MAX_BODY + 8192; // and the lines write-out adds
    let read = child.stdout.take().map(|s| s.take(room as u64 + 1).read_to_end(&mut out));
    if !matches!(read, Some(Ok(_))) || out.len() > room {
        let _ = child.kill();
        let _ = child.wait();
        return Err(if out.len() > room { Fail::TooBig } else { Fail::Unreachable });
    }
    match child.wait().ok().and_then(|s| s.code()) {
        Some(0) => {}
        Some(9 | 78) => return Err(Fail::Missing),
        Some(28) => return Err(Fail::Slow),
        Some(35 | 51 | 58 | 60) => return Err(Fail::Certificate),
        Some(63) => return Err(Fail::TooBig),
        Some(67) => return Err(Fail::Login),
        _ => return Err(Fail::Unreachable),
    }
    let mut tail = out.rsplitn(3, |&b| b == b'\n');
    let redirect = String::from_utf8_lossy(tail.next().unwrap_or_default()).trim().to_string();
    let code = String::from_utf8_lossy(tail.next().unwrap_or_default()).trim().parse().unwrap_or(0);
    let body = tail.next().unwrap_or_default().to_vec();
    Ok(Answer { body, code, redirect })
}

/// Reads one folder, following the web server's redirects. Returns where it ended up too.
fn fetch(start: &Url, login: Option<(&str, &str)>, max_secs: u32) -> Result<(Url, Vec<Item>), Fail> {
    let login = login.filter(|(u, p)| !u.is_empty() || !p.is_empty());
    let mut url = start.clone();
    let mut send = login.is_some();
    for _ in 0..6 {
        let answer = curl(&config(&url.text(), login.filter(|_| send), max_secs))?;
        if url.scheme == "ftp" {
            let items = ftp_items(&url, &String::from_utf8_lossy(&answer.body)).ok_or(Fail::NotAList)?;
            return Ok((url, items));
        }
        match answer.code {
            200..=299 => {
                let page = String::from_utf8_lossy(&answer.body);
                let items = html_items(&url, &page).or_else(|| portal_items(&page)).ok_or(Fail::NotAList)?;
                return Ok((url, items));
            }
            300..=399 => {
                let next = Url::parse(&answer.redirect).filter(|u| u.scheme != "ftp").ok_or(Fail::NotAList)?;
                send = send && url.trusts(&next);
                url = next;
            }
            401 | 407 if login.is_some() && !send => return Err(Fail::Moved(url.text())),
            401 | 407 => return Err(Fail::Login),
            403 => return Err(Fail::Forbidden),
            404 | 410 => return Err(Fail::Missing),
            n => return Err(Fail::Status(n)),
        }
    }
    Err(Fail::NotAList)
}

// ---------------------------------------------------------------------------------------------
// The API

/// What a person typed, as the addresses worth trying.
fn candidates(address: &str) -> Result<Vec<Url>, String> {
    let address: String = address.chars().filter(|c| !c.is_control()).collect();
    let address = address.trim();
    if address.is_empty() {
        return Err("Type the server's address".into());
    }
    let (schemes, rest) = match address.split_once("://") {
        Some((s, rest)) => {
            let s = s.to_ascii_lowercase();
            if !["http", "https", "ftp"].contains(&s.as_str()) {
                return Err("Only ftp, http and https addresses work".into());
            }
            (vec![s], rest)
        }
        None => (vec!["http".into(), "https".into(), "ftp".into()], address),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return Err("Put the name and password in their own boxes, not in the address".into());
    }
    // a bare IPv6 address needs its brackets
    let rest = match authority.parse::<std::net::Ipv6Addr>() {
        Ok(_) => format!("[{authority}]{}", rest.strip_prefix(authority).unwrap_or("")),
        Err(_) => rest.to_string(),
    };
    let urls: Vec<Url> = schemes.iter().filter_map(|s| Url::parse(&format!("{s}://{rest}"))).map(Url::folder).collect();
    if urls.is_empty() {
        return Err("That address doesn't look right".into());
    }
    Ok(urls)
}

/// Finds the server behind what was typed (blocking: call it off the window's thread). Without a
/// scheme, web and FTP are tried at once, and a web answer is preferred.
pub fn find(address: &str, user: &str, password: &str) -> Result<(String, Vec<Item>), String> {
    let urls = candidates(address)?;
    let (tx, rx) = mpsc::channel();
    for url in urls {
        let tx = tx.clone();
        let (user, password) = (user.to_string(), password.to_string());
        std::thread::spawn(move || {
            let got = fetch(&url, Some((&user, &password)), 20).and_then(|(end, items)| {
                // a saved password must not later go to a place the person never typed
                if (!user.is_empty() || !password.is_empty()) && !url.trusts(&end) {
                    return Err(Fail::Moved(end.text()));
                }
                Ok((end.folder(), items))
            });
            let _ = tx.send(got);
        });
    }
    drop(tx);
    let mut ftp = None;
    let mut worst = Fail::Unreachable;
    loop {
        // once FTP has answered, give the web a moment more
        let next = if ftp.is_some() { rx.recv_timeout(Duration::from_secs(2)).ok() } else { rx.recv().ok() };
        match next {
            Some(Ok((url, items))) if url.scheme != "ftp" => return Ok((url.text(), items)),
            Some(Ok((url, items))) => ftp = Some((url.text(), items)),
            Some(Err(e)) => worst = worst.max(e),
            None => return ftp.ok_or_else(|| worst.say()),
        }
    }
}

/// What's in a folder of `server`: folders first, then files (blocking).
pub fn list(server: &Server, url: &str) -> Result<Vec<Item>, String> {
    let url = Url::parse(url).ok_or_else(|| Fail::NotAList.say())?.folder();
    let ours = Url::parse(&server.url).is_some_and(|root| root.trusts(&url));
    let login = ours.then_some((server.user.as_str(), server.password.as_str()));
    fetch(&url, login, 30).map(|(_, items)| items).map_err(|e| e.say())
}

/// A small file from a server, such as a poster (blocking).
pub fn get(server: &Server, url: &str, max_secs: u32) -> Option<Vec<u8>> {
    let url = Url::parse(url)?;
    let ours = Url::parse(&server.url).is_some_and(|root| root.trusts(&url));
    let login = Some((server.user.as_str(), server.password.as_str())).filter(|(u, p)| ours && !(u.is_empty() && p.is_empty()));
    let answer = curl(&config(&url.text(), login, max_secs)).ok()?;
    (url.scheme == "ftp" || (200..300).contains(&answer.code)).then_some(answer.body)
}

/// curl's settings for part of a file. No time limit: a film is read for hours.
fn part(url: &str, user: &str, password: &str, range: &str) -> Option<String> {
    let url = Url::parse(url)?;
    let login = (!(user.is_empty() && password.is_empty())).then_some((user, password));
    // The later of two settings counts.
    Some(
        config(&url.text(), login, 0).replace("compressed\n", "").replace(&format!("max-filesize = {MAX_BODY}\n"), "")
            + &format!("range = \"{range}\"\nfail\nlocation\nspeed-limit = 1\nspeed-time = 20\nwrite-out = \"\"\n"),
    )
}

fn start_curl(config: &str) -> Option<std::process::Child> {
    let mut c = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    c.args(["-q", "-K", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = c.spawn().ok()?;
    child.stdin.take()?.write_all(config.as_bytes()).ok()?;
    Some(child)
}

/// A file's size, if the server can also send it from the middle (blocking).
pub fn size(url: &str, user: &str, password: &str) -> Option<u64> {
    let ftp = Url::parse(url)?.scheme == "ftp";
    let mut c = part(url, user, password, "0-0")? + "max-time = 15\n";
    // FTP has no headers of its own; curl writes the size as if it had.
    c += if ftp { "head\n" } else { "dump-header = \"-\"\n" };
    if ftp {
        c = c.replace("range = \"0-0\"\n", "");
    }
    let mut child = start_curl(&c)?;
    let mut out = Vec::new();
    let _ = child.stdout.take()?.take(64 * 1024).read_to_end(&mut out);
    let _ = child.kill();
    let _ = child.wait();
    total(&String::from_utf8_lossy(&out), ftp)
}

fn total(headers: &str, ftp: bool) -> Option<u64> {
    let name = if ftp { "content-length:" } else { "content-range:" };
    // After redirects there are several sets of headers: the last counts.
    let line = headers.lines().rev().find(|l| l.get(..name.len()).is_some_and(|n| n.eq_ignore_ascii_case(name)))?;
    line[name.len()..].rsplit('/').next()?.trim().parse().ok()
}

/// Starts reading a file from the byte `at`; the bytes come from the child's standard output.
pub fn stream(url: &str, user: &str, password: &str, at: u64) -> Option<std::process::Child> {
    start_curl(&part(url, user, password, &format!("{at}-"))?)
}

/// The address with name and password in it, for the player inside this program. Never for a
/// command line. Addresses elsewhere than the server get no password.
pub fn play_url(server: &Server, url: &str) -> String {
    let url = &plain_ftp(url);
    if server.user.is_empty() && server.password.is_empty() {
        return url.to_string();
    }
    let ours = Url::parse(&server.url).zip(Url::parse(url)).is_some_and(|(root, u)| root.trusts(&u));
    match url.split_once("://") {
        Some((scheme, rest)) if ours => {
            format!("{scheme}://{}:{}@{rest}", encode(server.user.as_bytes(), ""), encode(server.password.as_bytes(), ""))
        }
        _ => url.to_string(),
    }
}

/// The player asks an FTP server for a file by exactly what the address says, `%20` and all, so
/// there the path has to be the real name. Other addresses stay as they are.
pub fn plain_ftp(url: &str) -> String {
    let split = url.strip_prefix("ftp://").and_then(|rest| rest.split_once('/'));
    let Some((host, path)) = split else { return url.to_string() };
    match String::from_utf8(decode(path)) {
        // a line break in a name would start a new FTP command
        Ok(name) if !name.chars().any(char::is_control) => format!("ftp://{host}/{name}"),
        _ => url.to_string(),
    }
}

/// The folder above `url`, None at the server's top folder.
pub fn parent(server: &Server, url: &str) -> Option<String> {
    let root = Url::parse(&server.url)?;
    let mut url = Url::parse(url)?;
    let (top, here) = (root.parts(), url.parts());
    if !root.trusts(&url) || here.len() <= top.len() || !here.starts_with(&top) {
        return None;
    }
    let cut = url.path.trim_end_matches('/').rfind('/')?;
    url.path.truncate(cut + 1);
    Some(url.text())
}

/// Folders first, then by name with numbers counted as numbers; one entry per address.
fn tidy(mut items: Vec<Item>) -> Vec<Item> {
    let mut seen = std::collections::HashSet::new();
    items.retain(|i| seen.insert(i.url.clone()));
    items.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| natural(&a.name, &b.name)));
    items
}

/// "file2" before "file10", capitals and small letters alike.
fn natural(a: &str, b: &str) -> Ordering {
    fn digits(s: &str) -> (&str, &str) {
        s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()))
    }
    let (mut x, mut y) = (a, b);
    loop {
        let (Some(c), Some(d)) = (x.chars().next(), y.chars().next()) else {
            return x.len().cmp(&y.len()).then_with(|| a.cmp(b));
        };
        let order = if c.is_ascii_digit() && d.is_ascii_digit() {
            let ((m, after_m), (n, after_n)) = (digits(x), digits(y));
            (x, y) = (after_m, after_n);
            let (m, n) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
            m.len().cmp(&n.len()).then_with(|| m.cmp(n))
        } else {
            (x, y) = (&x[c.len_utf8()..], &y[d.len_utf8()..]);
            c.to_lowercase().cmp(d.to_lowercase())
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// FTP listings

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// The first date in a listing's line, however the server writes it: `2026-04-10 23:20`,
/// `10-Apr-2026 23:20`, `Apr 10 2026`, `Apr 10 23:20` (the last one there was), `04-10-26 11:20PM`.
fn when(text: &str, now: i64) -> i64 {
    let w: Vec<&str> = text.split_whitespace().collect();
    let month = |s: &str| MONTHS.iter().position(|m| m.eq_ignore_ascii_case(s)).map(|i| i as i64 + 1);
    let clock = |s: Option<&&str>, next: Option<&&str>| -> i64 {
        let Some((h, m)) = s.and_then(|s| s.split_once(':')) else { return 0 };
        let (Ok(mut h), Some(Ok(min))) = (h.parse::<i64>(), m.get(..2).map(str::parse::<i64>)) else { return 0 };
        let half = if m.len() > 2 { &m[m.len().min(2)..] } else { next.map_or("", |n| *n) }.to_ascii_uppercase();
        if half == "PM" && h < 12 {
            h += 12;
        } else if half == "AM" && h == 12 {
            h = 0;
        }
        h.clamp(0, 23) * 3600 + min.clamp(0, 59) * 60
    };
    let make = |y: i64, m: i64, d: i64, time: i64| {
        let y = if (0..70).contains(&y) { y + 2000 } else { y };
        let ok = (1980..2200).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d);
        ok.then(|| crate::time::days(y, m as u32, d as u32) * 86_400 + time)
    };
    for (i, one) in w.iter().enumerate() {
        let at = |n: usize| w.get(i + n);
        let parts: Vec<&str> = one.split(['-', '/']).collect();
        let found = if let [a, b, c] = parts[..] {
            let n = |s: &str| s.parse::<i64>().ok();
            let time = clock(at(1), at(2));
            match (n(a), n(b), month(b), n(c)) {
                (Some(y), Some(m), _, Some(d)) if a.len() == 4 => make(y, m, d, time),
                (Some(d), _, Some(m), Some(y)) => make(y, m, d, time),
                (Some(m), Some(d), _, Some(y)) => make(y, m, d, time),
                _ => None,
            }
        } else if let (Some(m), Some(Ok(d)), Some(last)) = (month(one), at(1).map(|d| d.parse::<i64>()), at(2)) {
            if last.contains(':') {
                let year = crate::time::civil(now.div_euclid(86_400)).0;
                let time = clock(Some(last), None);
                // Without a year it is within the last one; a day's grace for clocks that differ.
                make(year, m, d, time).filter(|t| *t <= now + 86_400).or_else(|| make(year - 1, m, d, time))
            } else {
                last.parse().ok().filter(|_| last.len() == 4).and_then(|y| make(y, m, d, 0))
            }
        } else {
            None
        };
        if let Some(t) = found {
            return t;
        }
    }
    0
}

/// The next word and what follows it.
fn word(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    (!s.is_empty()).then(|| s.split_at(s.find(char::is_whitespace).unwrap_or(s.len())))
}

/// `drwxr-xr-x 2 ftp ftp 4096 Jan 01 12:00 name` → (name, is a folder, size)
fn unix_line(line: &str) -> Option<(&str, bool, Option<u64>)> {
    let (mode, mut rest) = word(line)?;
    let kind = mode.chars().next().filter(|c| "-dlbcps".contains(*c))?;
    if mode.len() < 10 {
        return None;
    }
    let mut before = "";
    // the date marks where the name starts: some servers leave out the group
    while let Some((w, after)) = word(rest) {
        if MONTHS.contains(&w) {
            let date = word(after).and_then(|(day, r)| day.parse::<u8>().ok().and(word(r)));
            if let Some((_, tail)) = date.filter(|(t, _)| t.contains(':') || (t.len() == 4 && t.parse::<u16>().is_ok())) {
                let mut name = tail.strip_prefix(' ').unwrap_or(tail);
                let mut dir = kind == 'd';
                if kind == 'l' {
                    if let Some((link, target)) = name.split_once(" -> ") {
                        name = link;
                        dir = Path::new(target.trim_end_matches('/')).extension().is_none();
                    }
                }
                return Some((name, dir, before.parse().ok()));
            }
        }
        before = w;
        rest = after;
    }
    None
}

/// `01-18-24  10:15AM       <DIR>          Folder Name` (Windows FTP servers)
fn dos_line(line: &str) -> Option<(&str, bool, Option<u64>)> {
    let (date, rest) = word(line)?;
    let (time, rest) = word(rest)?;
    let (size, rest) = word(rest)?;
    if !date.starts_with(|c: char| c.is_ascii_digit()) || !date.contains(['-', '/']) || !time.contains(':') {
        return None;
    }
    let dir = size.eq_ignore_ascii_case("<DIR>");
    let size = if dir { None } else { Some(size.parse().ok()?) };
    Some((rest.trim_start(), dir, size))
}

/// None when the answer has lines but not one of them is a listing line.
fn ftp_items(folder: &Url, text: &str) -> Option<Vec<Item>> {
    let mut items = Vec::new();
    let (mut lines, mut understood) = (0, 0);
    let now = crate::time::now();
    for line in text.lines().map(|l| l.trim_end_matches('\r')) {
        if line.trim().is_empty() || line.starts_with("total ") {
            continue;
        }
        lines += 1;
        let Some((name, dir, size)) = unix_line(line).or_else(|| dos_line(line)) else { continue };
        understood += 1;
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            continue;
        }
        let url = format!("{}{}{}", folder.text(), encode(name.as_bytes(), "!$'()*+,=:@&"), if dir { "/" } else { "" });
        items.push(Item { name: shown(name.as_bytes()), url, dir, size: size.filter(|_| !dir), added: when(line, now) });
    }
    (lines == 0 || understood > 0).then(|| tidy(items))
}

// ---------------------------------------------------------------------------------------------
// Web listings

fn entities(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let found = rest.bytes().take(12).position(|b| b == b';').and_then(|end| {
            let c = match &rest[1..end] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                e => {
                    let n = e.strip_prefix('#')?;
                    let n = match n.strip_prefix(['x', 'X']) {
                        Some(h) => u32::from_str_radix(h, 16).ok()?,
                        None => n.parse().ok()?,
                    };
                    char::from_u32(n)?
                }
            };
            Some((c, end))
        });
        let (c, end) = found.unwrap_or(('&', 0));
        out.push(c);
        rest = &rest[end + 1..];
    }
    out + rest
}

/// Folder pages say what they are; an ordinary website doesn't, and must not pass as one.
fn is_listing(folder: &Url, lower: &str) -> bool {
    let between = |open: &str, close: &str| lower.split_once(open).and_then(|(_, r)| r.split_once(close)).map_or("", |(t, _)| t);
    let title = between("<title>", "</title>");
    let iis = format!("{} - /", folder.host.split(':').next().unwrap_or(""));
    title.contains("index of")
        || title.contains("directory listing for")
        || title.contains(&iis)
        || between("<h1>", "</h1>").starts_with("index of")
        || lower.contains(&format!("<h1>{iis}"))
        || ["[to parent directory]", ">parent directory<", "href=\"?c=n", "_h5ai"].iter().any(|m| lower.contains(m))
}

/// The `href` of the tag that starts `tag` (after "<a"), and the tag's length.
fn href(tag: &str) -> (Option<&str>, usize) {
    let b = tag.as_bytes();
    let (mut i, mut found) = (0, None);
    let skip = |mut i: usize, f: &dyn Fn(u8) -> bool| {
        while i < b.len() && f(b[i]) {
            i += 1;
        }
        i
    };
    loop {
        i = skip(i, &|c| c.is_ascii_whitespace() || c == b'/');
        if i >= b.len() || b[i] == b'>' {
            return (found, (i + 1).min(b.len()));
        }
        let start = i;
        i = skip(i + 1, &|c| !c.is_ascii_whitespace() && !b"=>/".contains(&c));
        let name = &b[start..i];
        i = skip(i, &|c| c.is_ascii_whitespace());
        if i >= b.len() || b[i] != b'=' {
            continue;
        }
        i = skip(i + 1, &|c| c.is_ascii_whitespace());
        let value = match b.get(i) {
            Some(&q @ (b'"' | b'\'')) => {
                let from = i + 1;
                let to = skip(from, &|c| c != q);
                i = (to + 1).min(b.len());
                tag.get(from..to)
            }
            _ => {
                let from = i;
                i = skip(i, &|c| !c.is_ascii_whitespace() && c != b'>');
                tag.get(from..i)
            }
        };
        if name.eq_ignore_ascii_case(b"href") {
            found = value;
        }
    }
}

/// The entry a link points to, if it is something directly inside `folder`.
fn child(folder: &Url, link: &str) -> Option<Item> {
    let link = entities(link);
    let link = link.trim().split('#').next().unwrap_or("");
    if link.is_empty() || link.contains('?') {
        return None;
    }
    let first = link.split('/').next().unwrap_or("");
    let target = if first.contains(':') {
        Url::parse(link)? // javascript:, mailto: and friends end here
    } else if link.starts_with("//") {
        Url::parse(&format!("{}:{link}", folder.scheme))?
    } else {
        let path = if link.starts_with('/') { encode_href(link) } else { format!("{}{}", folder.path, encode_href(link)) };
        Url { path: clean_path(&path), ..folder.clone() }
    };
    let (here, there) = (folder.parts(), target.parts());
    if !folder.same_origin(&target) || there.len() != here.len() + 1 || !there.starts_with(&here) {
        return None;
    }
    let name = there.last()?;
    if name.contains(&b'/') || name.as_slice() == b"_h5ai" {
        return None;
    }
    let dir = target.path.ends_with('/');
    let part = target.path.trim_end_matches('/').rsplit('/').next()?;
    let url = format!("{}{part}{}", folder.text(), if dir { "/" } else { "" });
    Some(Item { name: shown(name), url, dir, size: None, added: 0 })
}

/// "1234", "1.4G", "12 KB" (with the unit as the next word)
fn size_of(number: &str, next: Option<&str>) -> Option<u64> {
    let digits = number.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(number.len());
    let (n, mut unit) = number.split_at(digits);
    if unit.is_empty() {
        unit = next.filter(|u| ["B", "KB", "MB", "GB", "TB"].contains(u)).unwrap_or("");
    }
    let power = match unit.to_ascii_uppercase().trim_end_matches('B').trim_end_matches('I') {
        "" => 0,
        "K" => 1,
        "M" => 2,
        "G" => 3,
        "T" => 4,
        _ => return None,
    };
    let n: f64 = n.parse().ok()?;
    Some((n * 1024f64.powi(power)) as u64)
}

/// A piece of a page without its tags.
fn plain(row: &str) -> String {
    let mut text = String::new();
    let mut tag = false;
    for c in row.chars() {
        match c {
            '<' => tag = true,
            '>' => {
                tag = false;
                text.push(' ');
            }
            _ if !tag => text.push(c),
            _ => {}
        }
    }
    entities(&text)
}

/// The size in the rest of a link's row: the word after the time of day.
fn size_after(text: &str) -> Option<u64> {
    let mut words = text.split_whitespace().skip_while(|w| !w.contains(':')).skip(1);
    let number = words.next()?;
    size_of(number, words.next())
}

/// None when the page isn't a folder listing.
fn html_items(folder: &Url, page: &str) -> Option<Vec<Item>> {
    let folder = folder.clone().folder();
    let lower = page.to_ascii_lowercase(); // same length, so positions match
    if !is_listing(&folder, &lower) {
        return None;
    }
    let mut starts: Vec<usize> = lower.match_indices("<a").map(|(i, _)| i).collect();
    starts.retain(|&i| lower.as_bytes().get(i + 2).is_some_and(u8::is_ascii_whitespace));
    let mut items = Vec::new();
    let now = crate::time::now();
    for (n, &at) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(page.len());
        let (link, len) = href(&page[at + 2..]);
        let Some(mut item) = link.and_then(|l| child(&folder, l)) else { continue };
        let after = (at + 2 + len).min(end);
        let after = lower[after..end].find("</a>").map_or(after, |i| after + i + 4);
        let row_end = lower[after..end].find("</tr").map_or(end, |i| after + i);
        let row = plain(&page[after..row_end]);
        // IIS writes the date and the size before the link, on lines split by <br>
        let before = &lower[if n == 0 { 0 } else { starts[n - 1] }..at];
        let line = before.rfind("<br").map(|i| &before[i..]);
        item.added = Some(when(&row, now)).filter(|t| *t > 0).or(line.map(|l| when(&plain(l), now))).unwrap_or(0);
        if !item.dir {
            item.size = size_after(&row).or_else(|| line?.split_whitespace().last()?.parse().ok());
        }
        items.push(item);
    }
    Some(tidy(items))
}

/// A provider's welcome page: no list of files, but links to folders on its servers. Only links to
/// numbered addresses inside a private network count, so that no ordinary website passes as one.
fn portal_items(page: &str) -> Option<Vec<Item>> {
    let lower = page.to_ascii_lowercase();
    let mut items: Vec<Item> = Vec::new();
    for (at, _) in lower.match_indices("<a") {
        if !lower.as_bytes().get(at + 2).is_some_and(u8::is_ascii_whitespace) {
            continue;
        }
        let (link, len) = href(&page[at + 2..]);
        let Some(url) = link.and_then(|l| Url::parse(entities(l).trim())) else { continue };
        let inside = url.host.split(':').next().and_then(|h| h.parse::<std::net::Ipv4Addr>().ok()).is_some_and(|a| {
            // 100.64.0.0/10 is what providers use between themselves and their customers
            a.is_private() || a.octets()[0] == 100 && (64..128).contains(&a.octets()[1])
        });
        if !inside || !url.path.ends_with('/') || url.path == "/" || items.iter().any(|i| i.url == url.text()) {
            continue;
        }
        let text = page[(at + 2 + len).min(page.len())..].split('<').next().unwrap_or("");
        let mut name = entities(text).split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            name = shown(url.parts().last()?);
        }
        items.push(Item { name, url: url.text(), dir: true, size: None, added: 0 });
    }
    (items.len() >= 3).then_some(items)
}

// ---------------------------------------------------------------------------------------------
// The saved list: one server a line, four fields with tabs between

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "\\r")
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('t') => '\t',
                Some('n') => '\n',
                Some('r') => '\r',
                Some(other) => other,
                None => '\\',
            },
            _ => c,
        });
    }
    out
}

pub fn load(file: &Path) -> Vec<Server> {
    let bytes = std::fs::read(file).unwrap_or_default();
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| {
            let f: Vec<String> = line.split('\t').map(unescape).collect();
            let [name, url, user, password] = <[String; 4]>::try_from(f).ok()?;
            (!url.is_empty()).then_some(Server { name, url, user, password })
        })
        .collect()
}

/// Atomic, and readable only by its owner: it holds passwords.
pub fn save(file: &Path, servers: &[Server]) -> std::io::Result<()> {
    let text: String = servers.iter().map(|s| [&s.name, &s.url, &s.user, &s.password].map(|f| escape(f)).join("\t") + "\n").collect();
    if let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mut name = std::ffi::OsString::from(".");
    name.push(file.file_name().unwrap_or_default());
    name.push(format!(".{}.tmp", std::process::id()));
    let temp = file.with_file_name(name);
    let _ = std::fs::remove_file(&temp); // left by a crash
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&temp).and_then(|mut f| {
        f.write_all(text.as_bytes())?;
        f.sync_all()
    });
    let done = written.and_then(|()| std::fs::rename(&temp, file));
    if done.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    done
}

// ---------------------------------------------------------------------------------------------
// Finding servers

/// The addresses in a pasted list, whatever is written around them.
pub fn addresses(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split(|c: char| c.is_whitespace() || ",;|()<>\"'".contains(c)) {
        let word = word.trim_matches(|c: char| ".:-*•".contains(c));
        let (scheme, rest) = word.split_once("://").map_or(("", word), |(s, r)| (s, r));
        let host = rest.split('/').next().unwrap_or("").rsplit('@').next().unwrap_or("");
        let name = host.split(':').next().unwrap_or("");
        let dotted = name.contains('.') && name.split('.').all(|p| !p.is_empty());
        // "1.5" or "v2.0" in the text around them is no address.
        let numbers = name.chars().all(|c| c.is_ascii_digit() || c == '.');
        let real = if numbers {
            name.parse::<std::net::Ipv4Addr>().is_ok()
        } else {
            name.rsplit('.').next().is_some_and(|t| t.len() > 1 && t.chars().all(char::is_alphabetic))
        };
        let known = ["", "http", "https", "ftp"].contains(&scheme.to_ascii_lowercase().as_str());
        if known && dotted && real && valid_host(&host.to_lowercase()) && !out.iter().any(|o| o == word) {
            out.push(word.to_string());
        }
    }
    out.truncate(60);
    out
}

/// FTP servers on the home network that announce themselves (as NAS boxes and media computers do).
/// One question to everyone, by multicast DNS; no address is tried that didn't answer.
pub fn nearby() -> Vec<String> {
    let mut found = Vec::new();
    let ask = || -> std::io::Result<std::net::UdpSocket> {
        let s = std::net::UdpSocket::bind("0.0.0.0:0")?;
        s.set_read_timeout(Some(Duration::from_millis(300)))?;
        let mut q = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        q.extend_from_slice(b"\x04_ftp\x04_tcp\x05local\0\x00\x0c\x80\x01");
        s.send_to(&q, "224.0.0.251:5353")?;
        Ok(s)
    };
    let Ok(socket) = ask() else { return found };
    let until = std::time::Instant::now() + Duration::from_millis(1500);
    let mut buf = [0; 4096];
    while std::time::Instant::now() < until && found.len() < 20 {
        let Ok((n, from)) = socket.recv_from(&mut buf) else { continue };
        if let Some(port) = ftp_port(&buf[..n]) {
            let at = format!("ftp://{}:{port}", from.ip());
            if !found.contains(&at) {
                found.push(at);
            }
        }
    }
    found
}

/// The port in an answer about an FTP server; 21 when it isn't said. None for other answers.
fn ftp_port(b: &[u8]) -> Option<u16> {
    let word = |i: usize| Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]));
    if word(2)? & 0x8000 == 0 {
        return None;
    }
    let skip = |mut i: usize| loop {
        match *b.get(i)? {
            0 => return Some(i + 1),
            n if n >= 0xc0 => return Some(i + 2),
            n => i += n as usize + 1,
        }
    };
    let mut i = 12;
    for _ in 0..word(4)? {
        i = skip(i)? + 4;
    }
    let mut port = None;
    for _ in 0..(word(6)? as u32 + word(8)? as u32 + word(10)? as u32) {
        let Some(at) = skip(i) else { break };
        let (Some(kind), Some(len)) = (word(at), word(at + 8)) else { break };
        if kind == 33 {
            port = port.or(word(at + 14));
        }
        i = at + 10 + len as usize;
    }
    b.windows(5).any(|w| w == b"\x04_ftp").then(|| port.unwrap_or(21))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn server(url: &str, user: &str, password: &str) -> Server {
        Server { name: "x".into(), url: url.into(), user: user.into(), password: password.into() }
    }

    fn brief(items: &[Item]) -> Vec<(&str, bool, Option<u64>)> {
        items.iter().map(|i| (i.name.as_str(), i.dir, i.size)).collect()
    }

    fn html(at: &str, page: &str) -> Vec<Item> {
        html_items(&url(at), page).expect("a listing")
    }

    #[test]
    fn dates_in_every_dress() {
        let now = crate::time::days(2026, 12, 25) * 86_400;
        let day = |t: &str| crate::time::format_unix(when(t, now))[..16].to_string();
        for t in [
            "2026-04-10 23:20",
            "10-Apr-2026 23:20  1.4G",
            "04-10-26  11:20PM <DIR> x",
            "4/10/2026 11:20 PM",
            "-rw- 1 a b 9 Apr 10 23:20 x",
        ] {
            assert_eq!(day(t), "2026-04-10 23:20", "{t}");
        }
        assert_eq!(day("drwx 2 a b 4096 Jan  5  2024 Dec 1 2020"), "2024-01-05 00:00");
        assert_eq!(day("Dec 30 10:00"), "2025-12-30 10:00", "not in the future");
        for t in ["", "-", "99-99-9999 1:1", "Jan x 2024", "a-b-c", "2026-13-01", "Jan 5 :", "1-1-1 \u{9ac}:\u{9ac}\u{9ac}"] {
            when(t, now);
        }
        assert_eq!((when("2026-13-01", now), when("- 12:30", now)), (0, 0));
    }

    #[test]
    fn ftp_files_are_asked_for_by_their_real_names() {
        assert_eq!(plain_ftp("ftp://h/Films/A%20B%20%282021%29.mkv"), "ftp://h/Films/A B (2021).mkv");
        assert_eq!(plain_ftp("ftp://h/a%0D%0ADELE%20x"), "ftp://h/a%0D%0ADELE%20x", "no second command");
        assert_eq!(plain_ftp("http://h/A%20B.mkv"), "http://h/A%20B.mkv");
        let s = Server { name: "h".into(), url: "ftp://h/".into(), user: "me".into(), password: "p@ss".into() };
        assert_eq!(play_url(&s, "ftp://h/A%20B.mkv"), "ftp://me:p%40ss@h/A B.mkv");
    }

    #[test]
    fn apache() {
        let table = r#"<title>Index of /films</title><h1>Index of /films</h1><table>
<tr><th><a href="?C=N;O=D">Name</a></th><th><a href="?C=M;O=A">Last modified</a></th></tr>
<tr><td><a href="/">Parent Directory</a></td><td>&nbsp;</td><td align="right">  - </td></tr>
<tr><td><a href="Tom%20%26%20Jerry/">Tom &amp; Jerry/</a></td><td align="right">2024-01-02 10:00  </td><td align="right">  - </td></tr>
<tr><td><a href="a.mkv">a.mkv</a></td><td align="right">2024-01-02 10:00  </td><td align="right">1.5K</td><td>&nbsp;</td></tr></table>"#;
        let items = html("http://h/films/", table);
        assert_eq!(brief(&items), [("Tom & Jerry", true, None), ("a.mkv", false, Some(1536))]);
        assert_eq!(items[0].url, "http://h/films/Tom%20%26%20Jerry/");
        let pre = "<h1>Index of /</h1><pre><img alt=\"[VID]\"> <a href=\"b.mp4\">b.mp4</a>   02-Jan-2024 10:00  2.0M  \n<hr></pre>";
        assert_eq!(brief(&html("http://h/", pre)), [("b.mp4", false, Some(2 * 1024 * 1024))]);
    }

    #[test]
    fn nginx_lighttpd_python_iis_h5ai() {
        let nginx = "<title>Index of /</title><pre><a href=\"../\">../</a>\n\
<a href=\"S01/\">S01/</a>      02-Jan-2024 10:00       -\n\
<a href=\"e10.mkv\">e10.mkv</a>  02-Jan-2024 10:00    1234\n\
<a href=\"e2.mkv\">e2.mkv</a>    02-Jan-2024 10:00      99\n</pre>";
        assert_eq!(brief(&html("http://h/", nginx)), [("S01", true, None), ("e2.mkv", false, Some(99)), ("e10.mkv", false, Some(1234))]);
        let lighttpd = r#"<title>Index of /v/</title><tr><td class="n"><a href="x.avi">x.avi</a></td><td class="m">2024-Jan-02 10:00:00</td><td class="s">3.0K</td><td class="t">video/x</td></tr>"#;
        assert_eq!(brief(&html("http://h/v/", lighttpd)), [("x.avi", false, Some(3072))]);
        let python =
            r#"<title>Directory listing for /</title><ul><li><a href="d%20d/">d d/</a></li><li><a href="%E0%A6%AC.mp4">b</a></li></ul>"#;
        assert_eq!(brief(&html("http://h/", python)), [("d d", true, None), ("\u{9ac}.mp4", false, None)]);
        let iis = r#"<title>h - /films/</title><H1>h - /films/</H1><pre><A HREF="/">[To Parent Directory]</A><br><br>
 1/2/2024 10:00 AM        &lt;dir&gt; <A HREF="/films/New/">New</A><br> 1/2/2024 10:00 AM      5000 <A HREF="/films/My%20Film.mp4">My Film.mp4</A><br></pre>"#;
        assert_eq!(brief(&html("http://h/films/", iis)), [("New", true, None), ("My Film.mp4", false, Some(5000))]);
        let h5ai = r#"<div id="fallback"><table><tr><td><a href="..">Parent Directory</a></td></tr>
<tr><td class="fb-n"><a href="/m/one.mp4">one.mp4</a></td><td class="fb-d">2024-01-02 10:00</td><td class="fb-s">12 KB</td></tr></table></div>
<a href="/_h5ai/">h5ai</a><a href="https://larsjung.de/h5ai/">powered by h5ai</a>"#;
        assert_eq!(brief(&html("http://h/m/", h5ai)), [("one.mp4", false, Some(12288))]);
    }

    #[test]
    fn the_size_of_a_file() {
        let moved =
            "HTTP/1.1 302 Found\r\nLocation: /b\r\n\r\nHTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/1568688813\r\n\r\nx";
        assert_eq!(total(moved, false), Some(1_568_688_813));
        assert_eq!(total("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello", false), None, "it can't start in the middle");
        assert_eq!(total("Content-Length: 77\r\n", true), Some(77));
        assert_eq!(total("Content-Range: bytes 0-0/*\r\n", false), None);
        assert!(!part("http://a/b.mkv", "me", "secret", "5-").unwrap().contains("max-filesize"));
    }

    #[test]
    fn a_welcome_page_links_to_folders() {
        let page = r##"<a href="index.html">Home</a><a class="x" href="http://172.16.50.7/F/English%20Movies/">English
            Movies</a><a href="http://172.16.50.14/F/A%20%26%20B/">A &amp; B</a><a href="https://example.com/films/">No</a>
            <a href="http://172.16.50.7/F/English%20Movies/">Again</a><a href="http://10.0.0.2/TV/"><b>TV</b></a><a href="#">x"##;
        let got = portal_items(page).unwrap();
        assert_eq!(got.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["English Movies", "A & B", "TV"]);
        assert_eq!(got[0].url, "http://172.16.50.7/F/English%20Movies/");
        assert!(portal_items(r#"<a href="https://a.com/x/">1</a><a href="/y/">2</a><a href="http://8.8.8.8/z/">3</a>"#).is_none());
    }

    #[test]
    fn only_what_is_inside_the_folder() {
        let page = r##"<title>Index of /a/</title>
<a href="http://evil.example/a/x">x</a> <a href="//evil.example/a/x">x</a> <a href="https://h/a/x">x</a> <a href="http://h:81/a/x">x</a>
<a href="../">up</a> <a href="/">top</a> <a href="%2e%2e/b">b</a> <a href="/b">b</a> <a href="c/d">d</a> <a href=".">.</a> <a href="/a/">self</a>
<a href="#top">t</a> <a href="?C=S">s</a> <a href="javascript:alert(1)">j</a> <a href="mailto:a@h">m</a> <a href="x%2F..%2Fy">y</a>
<a name="n">n</a> <abbr href="no">no</abbr> <a class=q href=ok.mp4>ok</a> <A HREF='http://H:80/a/ok.mp4'>again</A> <a href="./c:d.mp4">c</a>"##;
        let items = html("http://h/a/", page);
        assert_eq!(items.iter().map(|i| i.url.as_str()).collect::<Vec<_>>(), ["http://h/a/c:d.mp4", "http://h/a/ok.mp4"]);
        assert!(html_items(&url("http://h/"), "<title>My shop</title><a href=\"about.html\">About</a>").is_none());
    }

    #[test]
    fn unix_and_dos_ftp() {
        let text = "total 8\r\ndrwxr-xr-x 2 ftp ftp 4096 Jan 01 12:00 .\r\ndrwxr-xr-x 2 ftp ftp 4096 Jan 01 12:00 ..\r\n\
drwxr-xr-x    2 ftp      ftp          4096 Jan 01  2023 My Films\r\n\
-rw-r--r--    1 0        0         7000000 May  9 08:30 a #1 100%.mkv\r\n\
-rw-r--r-- 1 owner 12 Feb 2 2022 nogroup.txt\r\n\
lrwxrwxrwx 1 ftp ftp 9 Jan 01 12:00 shows -> /data/shows\r\n\
lrwxrwxrwx 1 ftp ftp 9 Jan 01 12:00 last.mp4 -> old/x.mp4\r\n";
        let items = ftp_items(&url("ftp://h/"), text).unwrap();
        assert_eq!(
            brief(&items),
            [
                ("My Films", true, None),
                ("shows", true, None),
                ("a #1 100%.mkv", false, Some(7000000)),
                ("last.mp4", false, Some(9)),
                ("nogroup.txt", false, Some(12)),
            ]
        );
        assert_eq!(items[2].url, "ftp://h/a%20%231%20100%25.mkv");
        let dos = "01-18-24  10:15AM       <DIR>          Old Stuff\r\n01-18-2024  10:15PM           123456 b movie.mp4\r\n";
        let items = ftp_items(&url("ftp://h/x/"), dos).unwrap();
        assert_eq!(brief(&items), [("Old Stuff", true, None), ("b movie.mp4", false, Some(123456))]);
        assert_eq!(items[0].url, "ftp://h/x/Old%20Stuff/");
        assert_eq!(ftp_items(&url("ftp://h/"), ""), Some(vec![]));
        assert_eq!(ftp_items(&url("ftp://h/"), "<html>hello</html>"), None);
    }

    #[test]
    fn addresses() {
        let all = |a: &str| candidates(a).unwrap().iter().map(Url::text).collect::<Vec<_>>();
        assert_eq!(all(" 172.16.50.4 "), ["http://172.16.50.4/", "https://172.16.50.4/", "ftp://172.16.50.4/"]);
        assert_eq!(all("media.example.com:8080/My Films")[0], "http://media.example.com:8080/My%20Films/");
        assert_eq!(all("HTTPS://Media.Example.com:443/a/?C=M"), ["https://media.example.com/a/"]);
        assert_eq!(all("ftp://h/a@b"), ["ftp://h/a@b/"]);
        assert_eq!(all("::1")[0], "http://[::1]/");
        assert_eq!(all("[::1]:8080")[0], "http://[::1]:8080/");
        for bad in ["", "  ", "file:///etc", "sftp://h", "user:pw@host", "ftp://u@h/", "a b", "h:99999", "-h", "http://"] {
            assert!(candidates(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn passwords_stay_home() {
        let s = server("http://h/films/", "me@x", "p:/?#@ %\"\\");
        assert_eq!(play_url(&s, "http://h/films/a.mp4"), "http://me%40x:p%3A%2F%3F%23%40%20%25%22%5C@h/films/a.mp4");
        assert!(play_url(&s, "https://h/films/a.mp4").contains('@'));
        for other in ["http://evil/films/a.mp4", "ftp://h/a.mp4", "http://h:81/a"] {
            assert_eq!(play_url(&s, other), other);
        }
        assert_eq!(play_url(&server("https://h/", "u", "p"), "http://h/a"), "http://h/a");
        assert!(!format!("{:?}", server("http://h/", "u", "hunter2")).contains("hunter2"));
        let c = config("http://h/\r\nx", Some(("u", "a\"b\\c\nlocation-trusted\t")), 9);
        assert!(c.starts_with("url = \"http://h/x\"\nuser = \"u:a\\\"b\\\\clocation-trusted\\t\"\n"), "{c}");
    }

    #[test]
    fn parents() {
        let s = server("http://h/films/", "", "");
        assert_eq!(parent(&s, "http://h/films/a/b%20c/"), Some("http://h/films/a/".into()));
        assert_eq!(parent(&s, "http://h/films/a/"), Some("http://h/films/".into()));
        assert_eq!(parent(&s, "http://h/films/"), None);
        assert_eq!(parent(&s, "http://h/other/a/"), None);
        assert_eq!(parent(&s, "http://evil/films/a/"), None);
    }

    #[test]
    fn natural_order() {
        let mut v = ["file10", "File2", "file1", "b", "A", "file02x", "99999999999999999999999", "9"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["9", "99999999999999999999999", "A", "b", "file1", "File2", "file02x", "file10"]);
    }

    #[test]
    fn junk() {
        let junk =
            ["", "<a", "<a href", "<a href=", "<a href=\"", "<a \u{9ac}=\u{9ac}>", "&#xFFFFFFFF;&\u{9ac}\u{9ac}\u{9ac};&", "%", "%\u{9ac}"];
        for j in junk {
            let page = format!("<title>Index of /</title>{j}");
            html_items(&url("http://h/"), &page);
            ftp_items(&url("ftp://h/"), j);
            ftp_items(&url("ftp://h/"), &format!("-rw-r--r-- \u{9ac} Jan 1 {j}\n01-01-01 1:00 {j}"));
            let _ = candidates(j);
            entities(j);
            decode(j);
            Url::parse(&format!("http://{j}"));
        }
        assert_eq!(entities("a &amp; &#66; &#x43; & d"), "a & B C & d");
    }

    #[test]
    fn save_and_load() {
        let dir = std::env::temp_dir().join(format!("tidyfold-server-{}", std::process::id()));
        let file = dir.join("servers.txt");
        let list = vec![
            server("http://h/", "a\tb", "p=\n\r\t\\t\\"),
            Server { name: "# \u{9ac}".into(), url: "ftp://h/".into(), user: String::new(), password: String::new() },
        ];
        save(&file, &list).unwrap();
        save(&file, &list).unwrap();
        assert_eq!(load(&file), list);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777, 0o600);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(load(&file).is_empty());
    }

    /// A web server for one test: a password-protected folder with one sub-folder.
    fn serve() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || answer(stream));
            }
        });
        port
    }

    fn answer(mut stream: std::net::TcpStream) {
        // the FTP and https probes say nothing we understand: hang up on them soon
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        let mut req = Vec::new();
        let mut buf = [0; 1024];
        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
            match stream.read(&mut buf) {
                Ok(n) if n > 0 && (req.first().unwrap_or(&buf[0]) == &b'G') => req.extend_from_slice(&buf[..n]),
                _ => return,
            }
        }
        let req = String::from_utf8_lossy(&req);
        // "me:s3 cr\"et\\" in base64
        let ok = req.contains("Basic bWU6czMgY3IiZXRc\r\n");
        let (status, body) = match (ok, req.split_whitespace().nth(1)) {
            (false, _) => ("401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"", ""),
            (true, Some("/")) => ("200 OK", "<title>Index of /</title><a href=\"sub/\">sub/</a><a href=\"v.mp4\">v.mp4</a>"),
            (true, Some("/sub/")) => ("200 OK", "<title>Index of /sub/</title><a href=\"../\">../</a><a href=\"w.mkv\">w</a>"),
            (true, Some("/sub")) => ("301 Moved Permanently\r\nLocation: /sub/", ""),
            (true, Some("/away/")) => ("302 Found\r\nLocation: http://localhost:1/", ""),
            _ => ("404 Not Found", ""),
        };
        let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    }

    #[test]
    fn through_curl() {
        let port = serve();
        let (user, password) = ("me", "s3 cr\"et\\");
        let at = format!("127.0.0.1:{port}");
        let (root, items) = find(&at, user, password).unwrap();
        assert_eq!(root, format!("http://{at}/"));
        assert_eq!(brief(&items), [("sub", true, None), ("v.mp4", false, None)]);
        let s = server(&root, user, password);
        assert_eq!(brief(&list(&s, &items[0].url).unwrap()), [("w.mkv", false, None)]);
        assert_eq!(find(&format!("http://{at}/sub"), user, password).unwrap().0, format!("http://{at}/sub/"));
        assert_eq!(list(&server(&root, "me", "no"), &root), Err("Wrong name or password".into()));
        assert_eq!(find(&at, "", "").unwrap_err(), "Wrong name or password");
        assert_eq!(list(&s, &format!("{root}gone/")), Err("That folder isn't there".into()));
        // a redirect to another host gets no password, and nothing answers there
        assert_eq!(list(&s, &format!("{root}away/")), Err("Can't reach the server".into()));
        assert_eq!(list(&s, "http://127.0.0.1:1/"), Err("Can't reach the server".into()));
    }

    #[test]
    fn finds_the_addresses_in_a_pasted_list() {
        let text = "1. Films: http://172.16.50.4/ (fast)\n2) ftp.example.com:2121, v1.2\nftp://10.0.0.5/Films. 172.16.50.4 172.16.50.4 file:///etc/x 999.1.1.1";
        assert_eq!(super::addresses(text), ["http://172.16.50.4/", "ftp.example.com:2121", "ftp://10.0.0.5/Films", "172.16.50.4"]);
        assert!(super::addresses("no servers here. Really...").is_empty());
    }

    #[test]
    fn reads_an_announcement_and_survives_junk() {
        let mut b = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        b.extend_from_slice(b"\x03nas\x04_ftp\x04_tcp\x05local\0\x00\x21\x00\x01\x00\x00\x00\x78\x00\x08\x00\x00\x00\x00\x08\x49\xc0\x0c");
        assert_eq!(ftp_port(&b), Some(2121));
        for n in 0..b.len() {
            let _ = ftp_port(&b[..n]);
        }
        b[2] = 0;
        assert_eq!(ftp_port(&b), None, "a question, not an answer");
    }
}
