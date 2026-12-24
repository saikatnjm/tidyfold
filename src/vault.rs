//! The Safe folder: private files, encrypted on disk and opened with a password.
//!
//! How it is kept (all in one folder, see `dir`):
//! - `key`: a random master key, wrapped twice: once by the password, once by the recovery key,
//!   each stretched with Argon2id. Changing the password only re-wraps it.
//! - `index`: the names, folders and dates, sealed with the master key (`index.bak`: the one before).
//! - `files/<random id>`: one file each. A sealed header (its name and its own random key, so files
//!   can be rescued without the index), then the contents in 1 MB pieces, sealed with the STREAM
//!   construction, so a changed, shortened, swapped or reordered piece is noticed.
//!
//! The cryptography is XChaCha20-Poly1305 and Argon2id from the RustCrypto crates.
//!
//! Rules: an original is removed only after its encrypted copy was written to disk, read back and
//! compared, and the index names it. A failure at any point leaves the original or the encrypted
//! copy, never neither.
use crate::fsops::{free_path, Progress};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::stream::{DecryptorBE32, EncryptorBE32};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use zeroize::Zeroizing;

const KEY_MAGIC: &[u8; 8] = b"TFSAFE1\n";
const FILE_MAGIC: &[u8; 8] = b"TFFILE1\n";
const CHUNK: usize = 1 << 20;
const TAG: usize = 16;
/// salt + nonce + wrapped key
const SLOT: usize = 16 + 24 + 32 + TAG;
/// Memory (KB), passes and lanes for Argon2id. Kept in the key file, so they can grow later.
const COST: (u32, u32, u32) = if cfg!(test) { (64, 1, 1) } else { (64 * 1024, 3, 1) };
pub const MIN_PASSWORD: usize = 8;
/// Where files whose index entry was lost come back.
const RECOVERED: &str = "Recovered";

type Key = Zeroizing<[u8; 32]>;
pub type Bytes = Zeroizing<Vec<u8>>;
type Res<T> = Result<T, String>;

#[derive(Clone)]
pub struct Item {
    id: [u8; 16],
    key: Key,
    /// Place inside the Safe folder: `Taxes/2025/return.pdf`.
    pub path: String,
    pub dir: bool,
    pub size: u64,
    pub modified: i64,
    /// The folder it came from, to put it back.
    pub from: String,
}

impl Item {
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

#[derive(Debug, PartialEq)]
pub enum OpenError {
    Wrong,
    /// Another Tidyfold window has it open.
    Busy,
    Other(String),
}

pub struct Safe {
    dir: PathBuf,
    master: Key,
    pub items: Vec<Item>,
    /// Held while open, so two windows can't write the index over each other.
    _lock: File,
}

/// What happened to a move in: how many went, and what to tell about the rest.
#[derive(Default)]
pub struct Added {
    pub moved: usize,
    pub failed: Vec<(PathBuf, String)>,
    /// Safely inside, but the original could not be removed (or changed meanwhile).
    pub left: Vec<PathBuf>,
}

// ---------- places ----------

/// Where the Safe folder lives. The dot keeps it out of search, categories and Clean everywhere.
pub fn dir() -> PathBuf {
    let home = crate::places::home();
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Tidyfold")
    } else if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map_or_else(|| home.join("AppData/Local"), PathBuf::from).join("Tidyfold")
    } else {
        let data = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty());
        data.map_or_else(|| home.join(".local/share"), PathBuf::from).join("tidyfold")
    };
    base.join(".safe")
}

pub fn exists(dir: &Path) -> bool {
    dir.join("key").exists() || dir.join("key.bak").exists()
}

// ---------- small tools ----------

fn random<const N: usize>() -> Res<[u8; N]> {
    let mut b = [0; N];
    getrandom::fill(&mut b).map_err(|e| format!("No random numbers from the system: {e}"))?;
    Ok(b)
}

fn io(e: std::io::Error) -> String {
    e.to_string()
}

const DAMAGED: &str = "This file is damaged and can't be opened";

fn seal(key: &[u8; 32], aad: &[u8], msg: &[u8]) -> Res<Vec<u8>> {
    let nonce = random::<24>()?;
    let sealed = XChaCha20Poly1305::new(key.into()).encrypt(XNonce::from_slice(&nonce), Payload { msg, aad });
    Ok([&nonce[..], &sealed.map_err(|_| "Couldn't encrypt")?].concat())
}

fn unseal(key: &[u8; 32], aad: &[u8], sealed: &[u8]) -> Option<Bytes> {
    if sealed.len() < 24 {
        return None;
    }
    let (nonce, msg) = sealed.split_at(24);
    XChaCha20Poly1305::new(key.into()).decrypt(XNonce::from_slice(nonce), Payload { msg, aad }).ok().map(Zeroizing::new)
}

fn hex(id: &[u8; 16]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

fn create_private(path: &Path) -> Res<File> {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path).map_err(io)
}

fn private_dir(path: &Path) -> Res<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(path).map_err(io)
}

/// Makes renames and new names in `dir` survive a power cut (Windows does this by itself).
fn sync_dir(dir: &Path) {
    if cfg!(unix) {
        let _ = File::open(dir).and_then(|f| f.sync_all());
    }
}

/// Replaces a small file in one step: after a crash it is the old one or the new one, whole.
fn replace(path: &Path, bytes: &[u8]) -> Res<()> {
    let tmp = path.with_extension("new");
    let _ = fs::remove_file(&tmp);
    let done = create_private(&tmp).and_then(|mut f| f.write_all(bytes).and_then(|_| f.sync_all()).map_err(io));
    if let Err(e) = done.and_then(|_| fs::rename(&tmp, path).map_err(io)) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    path.parent().into_iter().for_each(sync_dir);
    Ok(())
}

fn read_full(r: &mut impl Read, buf: &mut [u8]) -> Res<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(io(e)),
        }
    }
    Ok(n)
}

// ---------- the key file ----------

struct KeyFile {
    cost: (u32, u32, u32),
    password: [u8; SLOT],
    recovery: [u8; SLOT],
}

impl KeyFile {
    fn head(cost: (u32, u32, u32)) -> Vec<u8> {
        [&KEY_MAGIC[..], &cost.0.to_le_bytes(), &cost.1.to_le_bytes(), &cost.2.to_le_bytes()].concat()
    }

    fn parse(b: &[u8]) -> Option<KeyFile> {
        if b.len() != 20 + 2 * SLOT || b[..8] != KEY_MAGIC[..] {
            return None;
        }
        let n = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let cost = (n(8), n(12), n(16));
        // A tampered file must not ask for all the computer's memory.
        if !(8..=1 << 20).contains(&cost.0) || !(1..=20).contains(&cost.1) || !(1..=16).contains(&cost.2) {
            return None;
        }
        Some(KeyFile { cost, password: b[20..20 + SLOT].try_into().ok()?, recovery: b[20 + SLOT..].try_into().ok()? })
    }

    fn load(dir: &Path) -> Res<KeyFile> {
        ["key", "key.bak"]
            .iter()
            .find_map(|n| KeyFile::parse(&fs::read(dir.join(n)).ok()?))
            .ok_or_else(|| "The Safe folder's key file is missing or damaged".into())
    }

    /// Both copies, so a changed password never leaves the old one working in the spare.
    fn save(&self, dir: &Path) -> Res<()> {
        let bytes = [&Self::head(self.cost)[..], &self.password, &self.recovery].concat();
        replace(&dir.join("key"), &bytes)?;
        replace(&dir.join("key.bak"), &bytes)
    }
}

fn stretch(secret: &str, salt: &[u8], cost: (u32, u32, u32)) -> Res<Key> {
    let params = Params::new(cost.0, cost.1, cost.2, Some(32)).map_err(|e| e.to_string())?;
    let mut out = Key::default();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(secret.as_bytes(), salt, &mut out[..])
        .map_err(|e| e.to_string())?;
    Ok(out)
}

fn wrap(master: &Key, secret: &str, label: &str, cost: (u32, u32, u32)) -> Res<[u8; SLOT]> {
    let salt = random::<16>()?;
    let aad = [&KeyFile::head(cost)[..], label.as_bytes()].concat();
    let sealed = seal(&*stretch(secret, &salt, cost)?, &aad, &master[..])?;
    [&salt[..], &sealed].concat().try_into().map_err(|_| "Couldn't wrap the key".into())
}

fn unwrap(slot: &[u8; SLOT], secret: &str, label: &str, cost: (u32, u32, u32)) -> Res<Option<Key>> {
    let aad = [&KeyFile::head(cost)[..], label.as_bytes()].concat();
    let plain = unseal(&*stretch(secret, &slot[..16], cost)?, &aad, &slot[16..]);
    Ok(plain.map(|p| {
        let mut k = Key::default();
        k.copy_from_slice(&p);
        k
    }))
}

const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// 160 random bits as eight groups of four, without letters that look alike.
fn new_recovery() -> Res<Zeroizing<String>> {
    let raw = Zeroizing::new(random::<20>()?);
    let mut out = Zeroizing::new(String::with_capacity(39));
    for i in 0..32 {
        let at = i * 5;
        let two = u16::from_be_bytes([raw[at / 8], *raw.get(at / 8 + 1).unwrap_or(&0)]);
        if i > 0 && i % 4 == 0 {
            out.push('-');
        }
        out.push(LETTERS[(two >> (11 - at % 8) & 31) as usize] as char);
    }
    Ok(out)
}

/// A typed recovery key: any case, dashes and spaces optional, O for 0 and I or L for 1 forgiven.
fn tidy_recovery(typed: &str) -> Option<Zeroizing<String>> {
    let mut out = Zeroizing::new(String::with_capacity(39));
    let mut n = 0;
    for c in typed.chars().filter(|c| !c.is_whitespace() && *c != '-') {
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        if n == 32 || !c.is_ascii() || !LETTERS.contains(&(c as u8)) {
            return None;
        }
        if n > 0 && n % 4 == 0 {
            out.push('-');
        }
        out.push(c);
        n += 1;
    }
    (n == 32).then_some(out)
}

// ---------- the list of items ----------

fn put(out: &mut Bytes, b: &[u8]) {
    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
    out.extend_from_slice(b);
}

fn write_item(out: &mut Bytes, i: &Item) {
    out.push(i.dir as u8);
    out.extend_from_slice(&i.id);
    out.extend_from_slice(&i.key[..]);
    out.extend_from_slice(&i.size.to_le_bytes());
    out.extend_from_slice(&i.modified.to_le_bytes());
    put(out, i.path.as_bytes());
    put(out, i.from.as_bytes());
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, rest) = b.split_at_checked(n)?;
    *b = rest;
    Some(head)
}

fn read_item(b: &mut &[u8]) -> Option<Item> {
    let dir = take(b, 1)?[0] == 1;
    let id = take(b, 16)?.try_into().ok()?;
    let mut key = Key::default();
    key.copy_from_slice(take(b, 32)?);
    let size = u64::from_le_bytes(take(b, 8)?.try_into().ok()?);
    let modified = i64::from_le_bytes(take(b, 8)?.try_into().ok()?);
    let mut text = || {
        let n = u32::from_le_bytes(take(b, 4)?.try_into().ok()?) as usize;
        String::from_utf8(take(b, n)?.to_vec()).ok()
    };
    let (path, from) = (text()?, text()?);
    Some(Item { id, key, path, dir, size, modified, from })
}

fn parse_index(plain: &[u8]) -> Option<Vec<Item>> {
    let mut b = plain;
    let n = u32::from_le_bytes(take(&mut b, 4)?.try_into().ok()?);
    let items: Option<Vec<Item>> = (0..n).map(|_| read_item(&mut b)).collect();
    items.filter(|_| b.is_empty())
}

// ---------- one encrypted file ----------

struct Reader {
    file: File,
    stream: Option<DecryptorBE32<XChaCha20Poly1305>>,
    buf: Vec<u8>,
}

impl Reader {
    fn open(path: &Path, key: &Key) -> Res<Reader> {
        let mut file = File::open(path).map_err(|_| "This file is missing from the Safe folder".to_string())?;
        read_header(&mut file)?;
        let mut nonce = [0; 19];
        file.read_exact(&mut nonce).map_err(|_| DAMAGED)?;
        let stream = DecryptorBE32::from_aead(XChaCha20Poly1305::new((&**key).into()), (&nonce).into());
        Ok(Reader { file, stream: Some(stream), buf: vec![0; CHUNK + TAG] })
    }

    /// The next piece, checked; `None` after the last. A file cut short is an error, not an end.
    fn next(&mut self) -> Res<Option<Bytes>> {
        let Some(mut s) = self.stream.take() else { return Ok(None) };
        let n = read_full(&mut self.file, &mut self.buf)?;
        let plain = if n == self.buf.len() {
            let p = s.decrypt_next(&self.buf[..n]);
            self.stream = Some(s);
            p
        } else {
            s.decrypt_last(&self.buf[..n])
        };
        plain.map(|p| Some(Zeroizing::new(p))).map_err(|_| DAMAGED.into())
    }
}

fn read_header(f: &mut File) -> Res<Vec<u8>> {
    let mut head = [0; 12];
    f.read_exact(&mut head).map_err(|_| DAMAGED)?;
    let n = u32::from_le_bytes([head[8], head[9], head[10], head[11]]) as usize;
    if head[..8] != FILE_MAGIC[..] || n > 1 << 20 {
        return Err(DAMAGED.into());
    }
    let mut sealed = vec![0; n];
    f.read_exact(&mut sealed).map_err(|_| DAMAGED)?;
    Ok(sealed)
}

fn blob(dir: &Path, id: &[u8; 16]) -> PathBuf {
    dir.join("files").join(hex(id))
}

fn header_aad(id: &[u8; 16]) -> Vec<u8> {
    [&FILE_MAGIC[..], id].concat()
}

/// Size and date: enough to notice that a file changed while it was being moved.
fn stamp(path: &Path) -> Res<(u64, Option<std::time::SystemTime>)> {
    let m = fs::symlink_metadata(path).map_err(io)?;
    Ok((m.len(), m.modified().ok()))
}

// ---------- the Safe folder ----------

impl Safe {
    /// Makes a new, empty one. Gives back the recovery key, which is kept nowhere.
    pub fn create(dir: &Path, password: &str) -> Res<(Safe, Zeroizing<String>)> {
        if exists(dir) {
            return Err("There is a Safe folder already".into());
        }
        if password.chars().count() < MIN_PASSWORD {
            return Err(format!("Use at least {MIN_PASSWORD} characters"));
        }
        private_dir(&dir.join("files"))?;
        let _lock = lock(dir).map_err(|_| "Another Tidyfold window is making it".to_string())?;
        // Files from a Safe folder whose key is gone could never be opened by this one.
        if fs::read_dir(dir.join("files")).map_err(io)?.next().is_some() {
            return Err(format!("There are encrypted files without their key in {}", dir.display()));
        }
        let master: Key = Zeroizing::new(random()?);
        let recovery = new_recovery()?;
        let safe = Safe { dir: dir.to_path_buf(), master, items: Vec::new(), _lock };
        safe.save()?;
        let _ = fs::write(
            dir.join("READ ME.txt"),
            "This is Tidyfold's Safe folder. The files here are encrypted; open them in Tidyfold.\n\
             Deleting anything here loses private files for good. To back it up, copy the whole folder.\n",
        );
        let keys = KeyFile {
            cost: COST,
            password: wrap(&safe.master, password, "password", COST)?,
            recovery: wrap(&safe.master, &recovery, "recovery", COST)?,
        };
        keys.save(dir)?;
        Ok((safe, recovery))
    }

    /// Opens it with the password or the recovery key; the flag says it was the recovery key.
    pub fn open(dir: &Path, secret: &str) -> Result<(Safe, bool), OpenError> {
        let other = OpenError::Other;
        let keys = KeyFile::load(dir).map_err(other)?;
        let mut used_recovery = false;
        let mut master = unwrap(&keys.password, secret, "password", keys.cost).map_err(other)?;
        if master.is_none() {
            if let Some(r) = tidy_recovery(secret) {
                master = unwrap(&keys.recovery, &r, "recovery", keys.cost).map_err(other)?;
                used_recovery = true;
            }
        }
        let master = master.ok_or(OpenError::Wrong)?;
        let _lock = lock(dir)?;
        let mut safe = Safe { dir: dir.to_path_buf(), master, items: Vec::new(), _lock };
        safe.load().map_err(other)?;
        Ok((safe, used_recovery))
    }

    pub fn set_password(&self, password: &str) -> Res<()> {
        if password.chars().count() < MIN_PASSWORD {
            return Err(format!("Use at least {MIN_PASSWORD} characters"));
        }
        let mut keys = KeyFile::load(&self.dir)?;
        keys.password = wrap(&self.master, password, "password", keys.cost)?;
        keys.save(&self.dir)
    }

    /// Makes a new recovery key; the old one stops working.
    pub fn new_recovery(&self) -> Res<Zeroizing<String>> {
        let mut keys = KeyFile::load(&self.dir)?;
        let recovery = new_recovery()?;
        keys.recovery = wrap(&self.master, &recovery, "recovery", keys.cost)?;
        keys.save(&self.dir)?;
        Ok(recovery)
    }

    fn blob(&self, id: &[u8; 16]) -> PathBuf {
        blob(&self.dir, id)
    }

    fn save(&self) -> Res<()> {
        let mut plain = Zeroizing::new(Vec::new());
        plain.extend_from_slice(&(self.items.len() as u32).to_le_bytes());
        self.items.iter().for_each(|i| write_item(&mut plain, i));
        let sealed = seal(&self.master, b"index", &plain)?;
        let index = self.dir.join("index");
        if let Ok(old) = fs::read(&index) {
            replace(&self.dir.join("index.bak"), &old)?;
        }
        replace(&index, &sealed)
    }

    fn load(&mut self) -> Res<()> {
        let read = |name: &str| parse_index(&unseal(&self.master, b"index", &fs::read(self.dir.join(name)).ok()?)?);
        let mut changed = false;
        self.items = match read("index") {
            Some(v) => v,
            None => {
                changed = true;
                let mut v = read("index.bak").unwrap_or_default();
                v.retain(|i| i.dir || self.blob(&i.id).exists());
                v
            }
        };
        // Files the index doesn't name: a crash came between writing one and naming it, or the
        // index was lost. Their own headers say what they are.
        let known: std::collections::HashSet<[u8; 16]> = self.items.iter().filter(|i| !i.dir).map(|i| i.id).collect();
        for e in fs::read_dir(self.dir.join("files")).map_err(io)?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".part") {
                let _ = fs::remove_file(e.path()); // half written; its original was never touched
                continue;
            }
            let id: Option<Vec<u8>> = (0..32).step_by(2).map(|i| u8::from_str_radix(name.get(i..i + 2)?, 16).ok()).collect();
            let Some(id) = id.and_then(|v| <[u8; 16]>::try_from(v).ok()).filter(|_| name.len() == 32) else { continue };
            if known.contains(&id) {
                continue;
            }
            let header = File::open(e.path()).map_err(io).and_then(|mut f| read_header(&mut f));
            let plain = header.ok().and_then(|h| unseal(&self.master, &header_aad(&id), &h));
            if let Some(mut item) = plain.and_then(|p| read_item(&mut &p[..])) {
                let (parent, leaf) =
                    item.path.rsplit_once('/').map_or((String::new(), item.path.clone()), |(a, b)| (format!("/{a}"), b.into()));
                let parent = format!("{RECOVERED}{parent}");
                self.make_dirs(&parent);
                item.path = self.free(&parent, &leaf);
                self.items.push(item);
                changed = true;
            }
        }
        if changed {
            self.save()?;
        }
        Ok(())
    }

    fn make_dirs(&mut self, path: &str) {
        for (i, _) in path.match_indices('/').chain([(path.len(), "")]) {
            let p = &path[..i];
            if !p.is_empty() && !self.items.iter().any(|x| x.path == p) {
                let item = Item { id: [0; 16], key: Key::default(), path: p.into(), dir: true, size: 0, modified: 0, from: String::new() };
                self.items.push(item);
            }
        }
    }

    /// A path in `parent` not taken yet: `a.txt`, then `a (copy).txt`…
    fn free(&self, parent: &str, name: &str) -> String {
        let (stem, ext) = name.rfind('.').filter(|&i| i > 0).map_or((name, ""), |i| name.split_at(i));
        let at = |n: usize| {
            let name = match n {
                0 => name.to_string(),
                1 => format!("{stem} (copy){ext}"),
                n => format!("{stem} (copy {n}){ext}"),
            };
            if parent.is_empty() {
                name
            } else {
                format!("{parent}/{name}")
            }
        };
        (0..).map(at).find(|p| !self.items.iter().any(|i| i.path == *p)).unwrap_or_default()
    }

    /// What is directly in a folder of the Safe folder ("" is its top).
    pub fn list(items: &[Item], folder: &str) -> Vec<Item> {
        let parent = |i: &Item| i.path.rsplit_once('/').map_or("", |p| p.0) == folder;
        let mut out: Vec<Item> = items.iter().filter(|i| parent(i)).cloned().collect();
        for d in out.iter_mut().filter(|i| i.dir) {
            d.size = items.iter().filter(|i| within(&i.path, &d.path)).map(|i| i.size).sum();
        }
        out.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| crate::fsops::natural(&a.path, &b.path)));
        out
    }

    // ---------- moving in ----------

    /// Moves files and folders in, one after another; a failed one stays where it was.
    pub fn add(&mut self, sources: &[PathBuf], folder: &str, pr: &Progress) -> Added {
        let mut out = Added::default();
        for src in sources {
            match self.add_one(src, folder, pr) {
                Ok(left) => {
                    out.moved += 1;
                    out.left.extend(left);
                }
                Err(e) => out.failed.push((src.clone(), e)),
            }
        }
        out
    }

    fn add_one(&mut self, src: &Path, folder: &str, pr: &Progress) -> Res<Vec<PathBuf>> {
        let real = fs::canonicalize(src).map_err(io)?;
        let own = fs::canonicalize(&self.dir).map_err(io)?;
        if own.starts_with(&real) || real.starts_with(&own) {
            return Err("The Safe folder itself is in there".into());
        }
        let name = text(src.file_name())?;
        let root = self.free(folder, &name);
        let from = src.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let mut plan = Vec::new();
        walk(src, &root, &mut plan)?;
        let mut new: Vec<Item> = Vec::new();
        let mut stamps = Vec::new();
        let mut write = || -> Res<()> {
            for (path, inside, dir) in &plan {
                let before = stamp(path)?;
                let modified = before.1.map_or(0, crate::time::unix);
                let mut item = Item {
                    id: random()?,
                    key: Zeroizing::new(random()?),
                    path: inside.clone(),
                    dir: *dir,
                    size: 0,
                    modified,
                    from: from.clone(),
                };
                if !dir {
                    item.size = before.0;
                    // Named before it is written, so a failure below knows what to clean up.
                    new.push(item.clone());
                    self.write_blob(path, &item, pr)?;
                    if stamp(path)? != before {
                        return Err("It changed while it was being moved; try again".into());
                    }
                } else {
                    new.push(item);
                }
                stamps.push(before);
            }
            Ok(())
        };
        let mut done = write();
        if done.is_ok() {
            sync_dir(&self.dir.join("files"));
            let before = self.items.len();
            self.items.extend(new.iter().cloned());
            done = self.save();
            if done.is_err() {
                self.items.truncate(before);
            }
        }
        if let Err(e) = done {
            for i in new.iter().filter(|i| !i.dir) {
                let _ = fs::remove_file(self.blob(&i.id));
            }
            return Err(e);
        }
        // Everything is inside, checked and named: only now do the originals go. Only what was
        // moved is removed, so a file that appeared in the folder meanwhile stays.
        let mut left = Vec::new();
        for ((path, _, dir), before) in plan.iter().zip(&stamps).rev() {
            let gone = if *dir {
                fs::remove_dir(path)
            } else if stamp(path).as_ref() == Ok(before) {
                fs::remove_file(path)
            } else {
                Err(std::io::ErrorKind::Other.into())
            };
            if gone.is_err() {
                left.push(path.clone());
            } else if !dir {
                crate::thumbs::forget(path);
            }
        }
        Ok(left)
    }

    /// Encrypts one file, writes it out to the disk, then reads it back and compares.
    fn write_blob(&self, src: &Path, item: &Item, pr: &Progress) -> Res<()> {
        let end = self.blob(&item.id);
        let part = end.with_extension("part");
        let result = (|| {
            let mut from = File::open(src).map_err(io)?;
            let mut to = create_private(&part)?;
            let mut about = Zeroizing::new(Vec::new());
            write_item(&mut about, item);
            let header = seal(&self.master, &header_aad(&item.id), &about)?;
            let nonce = random::<19>()?;
            for b in [&FILE_MAGIC[..], &(header.len() as u32).to_le_bytes(), &header, &nonce] {
                to.write_all(b).map_err(io)?;
            }
            let mut stream = EncryptorBE32::from_aead(XChaCha20Poly1305::new((&*item.key).into()), (&nonce).into());
            let mut buf = Zeroizing::new(vec![0; CHUNK]);
            loop {
                if pr.stop.load(Ordering::Relaxed) {
                    return Err("Stopped".to_string());
                }
                let n = read_full(&mut from, &mut buf)?;
                pr.done.fetch_add(n as u64, Ordering::Relaxed);
                if n < CHUNK {
                    // The last piece, marked as such (empty when the size is a round number).
                    let sealed = stream.encrypt_last(&buf[..n]).map_err(|_| "Couldn't encrypt")?;
                    to.write_all(&sealed).map_err(io)?;
                    break;
                }
                to.write_all(&stream.encrypt_next(&buf[..n]).map_err(|_| "Couldn't encrypt")?).map_err(io)?;
            }
            to.sync_all().map_err(io)?;
            drop(to);
            // Read it back and compare with the original, piece by piece.
            let mut from = File::open(src).map_err(io)?;
            let mut back = Reader::open(&part, &item.key)?;
            let mut total = 0;
            while let Some(piece) = back.next()? {
                if pr.stop.load(Ordering::Relaxed) {
                    return Err("Stopped".to_string());
                }
                let n = read_full(&mut from, &mut buf[..piece.len()])?;
                if buf[..n] != piece[..] {
                    return Err("The encrypted copy didn't match, so nothing was moved".into());
                }
                total += n as u64;
                pr.done.fetch_add(n as u64, Ordering::Relaxed);
            }
            if total != item.size || read_full(&mut from, &mut buf[..1])? != 0 {
                return Err("It changed while it was being moved; try again".into());
            }
            fs::rename(&part, &end).map_err(io)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&part);
        }
        result
    }

    // ---------- moving out ----------

    /// Decrypts items to `to` (or back where they came from), then takes them out of the Safe
    /// folder. Gives back where each went.
    pub fn take_out(&mut self, paths: &[String], to: Option<&Path>, pr: &Progress) -> (Vec<PathBuf>, Option<String>) {
        let mut out = Vec::new();
        for path in paths {
            match self.take_one(path, to, pr) {
                Ok(p) => out.push(p),
                Err(e) => return (out, Some(format!("{}: {e}", path.rsplit('/').next().unwrap_or(path)))),
            }
        }
        (out, None)
    }

    fn take_one(&mut self, path: &str, to: Option<&Path>, pr: &Progress) -> Res<PathBuf> {
        let root = self.items.iter().find(|i| i.path == path).ok_or("It isn't there any more")?.clone();
        let from = PathBuf::from(&root.from);
        let to = to.map_or_else(|| if from.is_dir() { from } else { crate::places::home() }, Path::to_path_buf);
        let target = free_path(&to, root.name());
        // Files first go beside the target under a hidden name, so a half-done one is never
        // mistaken for the real thing.
        let staging = free_path(&to, &format!(".tidyfold-{}", hex(&random()?)));
        let mut parts: Vec<&Item> = self.items.iter().filter(|i| i.path == path || within(&i.path, path)).collect();
        parts.sort_by_key(|i| (i.path.matches('/').count(), !i.dir));
        let written = (|| {
            for i in parts {
                let at = i.path[path.len()..].split('/').filter(|s| !s.is_empty()).fold(staging.clone(), |p, s| p.join(s));
                if i.dir {
                    private_dir(&at)?;
                } else {
                    Self::decrypt_to(&self.dir, i, &at, pr)?;
                }
            }
            if fs::symlink_metadata(&target).is_ok() {
                return Err("Something with that name just appeared there".to_string());
            }
            fs::rename(&staging, &target).map_err(io)
        })();
        if let Err(e) = written {
            let _ = if root.dir { fs::remove_dir_all(&staging) } else { fs::remove_file(&staging) };
            return Err(e);
        }
        sync_dir(&to);
        self.remove(&[path.to_string()])?;
        Ok(target)
    }

    fn decrypt_to(dir: &Path, item: &Item, at: &Path, pr: &Progress) -> Res<()> {
        let mut reader = Reader::open(&blob(dir, &item.id), &item.key)?;
        let mut f = create_private(at)?;
        while let Some(piece) = reader.next()? {
            if pr.stop.load(Ordering::Relaxed) {
                return Err("Stopped".into());
            }
            f.write_all(&piece).map_err(io)?;
            pr.done.fetch_add(piece.len() as u64, Ordering::Relaxed);
        }
        if item.modified > 0 {
            let _ = f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(item.modified as u64));
        }
        f.sync_all().map_err(io)
    }

    /// Takes items out of the Safe folder for good.
    pub fn remove(&mut self, paths: &[String]) -> Res<()> {
        let hit = |i: &Item| paths.iter().any(|p| i.path == *p || within(&i.path, p));
        let (gone, kept): (Vec<Item>, Vec<Item>) = std::mem::take(&mut self.items).into_iter().partition(hit);
        self.items = kept;
        // The index first: a crash in between brings an item back rather than leaving a name
        // with nothing behind it.
        if let Err(e) = self.save() {
            self.items.extend(gone);
            return Err(e);
        }
        for i in gone.iter().filter(|i| !i.dir) {
            fs::remove_file(self.blob(&i.id)).map_err(io)?;
        }
        Ok(())
    }

    // ---------- looking inside ----------

    /// A file's contents in memory, up to `max` bytes (the start of a bigger one).
    pub fn read(dir: &Path, item: &Item, max: usize) -> Res<Bytes> {
        let mut reader = Reader::open(&blob(dir, &item.id), &item.key)?;
        // Room for all of it from the start: growing would leave old copies behind in memory.
        let mut out = Zeroizing::new(Vec::with_capacity(max.min(item.size as usize)));
        while let Some(piece) = reader.next()? {
            let n = piece.len().min(max - out.len());
            out.extend_from_slice(&piece[..n]);
            if out.len() == max {
                break;
            }
        }
        Ok(out)
    }

    /// Writes a read-only, private copy for another app to open. `clear_opened` removes them.
    pub fn open_copy(dir: &Path, item: &Item, pr: &Progress) -> Res<PathBuf> {
        let to = opened_dir().join(hex(&random()?));
        private_dir(&to)?;
        let at = to.join(item.name());
        if let Err(e) = Self::decrypt_to(dir, item, &at, pr) {
            let _ = fs::remove_dir_all(&to);
            return Err(e);
        }
        if let Ok(m) = fs::metadata(&at) {
            let mut perm = m.permissions();
            perm.set_readonly(true);
            let _ = fs::set_permissions(&at, perm);
        }
        Ok(at)
    }
}

/// Is `path` somewhere below `folder`?
pub fn within(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder).is_some_and(|r| r.starts_with('/'))
}

fn text(name: Option<&std::ffi::OsStr>) -> Res<String> {
    name.and_then(|n| n.to_str()).map(String::from).ok_or_else(|| "Its name can't be kept; rename it first".into())
}

/// Everything under `path` with its place in the Safe folder, parents first.
fn walk(path: &Path, inside: &str, out: &mut Vec<(PathBuf, String, bool)>) -> Res<()> {
    let m = fs::symlink_metadata(path).map_err(io)?;
    if m.is_file() {
        out.push((path.to_path_buf(), inside.into(), false));
    } else if m.is_dir() {
        out.push((path.to_path_buf(), inside.into(), true));
        for e in fs::read_dir(path).map_err(io)? {
            let e = e.map_err(io)?;
            walk(&e.path(), &format!("{inside}/{}", text(Some(&e.file_name()))?), out)?;
        }
    } else {
        return Err(format!("“{}” is a link or a special file, which the Safe folder can't hold", crate::app::file_name(path)));
    }
    Ok(())
}

fn lock(dir: &Path) -> Result<File, OpenError> {
    let f = OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("lock")).map_err(|e| OpenError::Other(io(e)))?;
    // A program being started from here holds copies of our open files for a moment, and the lock
    // with them: wait that out before saying another window has the Safe folder open.
    for _ in 0..20 {
        match f.try_lock() {
            Err(fs::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(25)),
            // Some network drives have no locks; one window still works fine there.
            _ => return Ok(f),
        }
    }
    Err(OpenError::Busy)
}

/// Copies opened in other apps: in memory on Linux (`/run/user/…`), else the private temp folder.
fn opened_dir() -> PathBuf {
    let run = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_dir());
    run.unwrap_or_else(std::env::temp_dir).join("tidyfold-opened")
}

/// At start: removes copies a crash left behind, unless another window has the Safe folder open
/// and may still be using them.
pub fn clear_leftovers(dir: &Path) {
    if exists(dir) && lock(dir).is_ok() {
        clear_opened();
    }
}

/// Removes every copy made for another app: on lock and on exit.
pub fn clear_opened() {
    let dir = opened_dir();
    if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return;
    }
    // Windows won't delete read-only files.
    #[cfg(windows)]
    for d in fs::read_dir(&dir).into_iter().flatten().flatten() {
        for f in fs::read_dir(d.path()).into_iter().flatten().flatten() {
            if let Ok(m) = f.metadata() {
                let mut perm = m.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                perm.set_readonly(false);
                let _ = fs::set_permissions(f.path(), perm);
            }
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsops::tests::scratch;

    const PW: &str = "correct horse";

    fn new(tag: &str) -> (PathBuf, PathBuf, Safe, Zeroizing<String>) {
        let d = scratch(tag);
        let dir = d.join(".safe");
        let (safe, key) = Safe::create(&dir, PW).unwrap();
        (d, dir, safe, key)
    }
    fn add(s: &mut Safe, p: &Path) -> Added {
        s.add(&[p.to_path_buf()], "", &Progress::default())
    }
    fn item(s: &Safe, path: &str) -> Item {
        s.items.iter().find(|i| i.path == path).unwrap_or_else(|| panic!("{path} missing")).clone()
    }
    fn look(s: &Safe, i: &Item, max: usize) -> Res<Bytes> {
        Safe::read(&s.dir, i, max)
    }
    fn names(s: &Safe) -> Vec<String> {
        let mut v: Vec<String> = s.items.iter().map(|i| i.path.clone()).collect();
        v.sort();
        v
    }
    fn blobs(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir.join("files")).unwrap().flatten().map(|e| e.path()).collect()
    }

    #[test]
    fn files_of_every_awkward_size_come_back_the_same() {
        let (d, dir, mut s, _) = new("safe-sizes");
        for n in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 2 * CHUNK + 777] {
            let data: Vec<u8> = (0..n).map(|i| (i * 31 % 251) as u8).collect();
            let f = d.join("ছবি plan.bin");
            fs::write(&f, &data).unwrap();
            let a = add(&mut s, &f);
            assert!(a.failed.is_empty() && a.left.is_empty() && !f.exists(), "{n}: {:?}", a.failed);
            assert_eq!(look(&s, &item(&s, "ছবি plan.bin"), usize::MAX / 2).unwrap()[..], data[..]);
            // Nothing readable on disk: not the name, not the contents.
            for p in blobs(&dir).into_iter().chain([dir.join("index")]) {
                let raw = fs::read(&p).unwrap();
                assert!(!raw.windows(4).any(|w| w == b"plan"));
                assert!(n < 64 || !raw.windows(32).any(|w| w == &data[..32]));
            }
            let (out, err) = s.take_out(&["ছবি plan.bin".into()], None, &Progress::default());
            assert_eq!((out, err), (vec![f.clone()], None));
            assert_eq!(fs::read(&f).unwrap(), data);
            assert!(s.items.is_empty() && blobs(&dir).is_empty());
        }
    }

    #[test]
    fn password_and_recovery_key() {
        let (d, dir, mut s, key) = new("safe-keys");
        fs::write(d.join("a.txt"), "secret").unwrap();
        add(&mut s, &d.join("a.txt"));
        assert_eq!(Safe::open(&dir, PW).err(), Some(OpenError::Busy), "two windows at once");
        drop(s);
        for wrong in ["", "correct horsE", "correct horse ", "0000-0000-0000-0000-0000-0000-0000-0000"] {
            assert_eq!(Safe::open(&dir, wrong).err(), Some(OpenError::Wrong), "{wrong}");
        }
        assert!(!Safe::open(&dir, PW).unwrap().1);
        // Typed carelessly it still works.
        let typed = key.to_lowercase().replace('-', " ").replace('0', "o").replace('1', "l");
        let (s, by_recovery) = Safe::open(&dir, &typed).unwrap();
        assert!(by_recovery);
        assert!(s.set_password("short").is_err());
        s.set_password("a brand new one").unwrap();
        let newer = s.new_recovery().unwrap();
        assert_eq!(&look(&s, &item(&s, "a.txt"), 100).unwrap()[..], b"secret");
        drop(s);
        // The old ones are dead, also in the spare key file.
        for gone in ["key", "nothing"] {
            let _ = fs::remove_file(dir.join(gone));
            assert_eq!(Safe::open(&dir, PW).err(), Some(OpenError::Wrong));
            assert_eq!(Safe::open(&dir, &key).err(), Some(OpenError::Wrong));
            assert!(Safe::open(&dir, "a brand new one").is_ok() && Safe::open(&dir, &newer).is_ok());
        }
        assert!(Safe::create(&dir, PW).is_err(), "never over an existing one");
    }

    #[test]
    fn recovery_keys_are_random_and_well_formed() {
        let (a, b) = (new_recovery().unwrap(), new_recovery().unwrap());
        assert!(a != b && a.len() == 39);
        assert_eq!(tidy_recovery(&a).unwrap(), a);
        assert!(tidy_recovery(&a[1..]).is_none() && tidy_recovery(&format!("{}7", *a)).is_none());
    }

    #[test]
    fn folders_go_in_whole_and_come_back_whole() {
        let (d, dir, mut s, _) = new("safe-tree");
        let t = d.join("Taxes");
        fs::create_dir_all(t.join("2025/empty")).unwrap();
        fs::write(t.join("2025/return.pdf"), "pdf").unwrap();
        fs::write(t.join("notes.txt"), "notes").unwrap();
        fs::write(d.join("Taxes2.txt"), "other").unwrap();
        assert!(add(&mut s, &t).failed.is_empty() && add(&mut s, &d.join("Taxes2.txt")).failed.is_empty());
        assert!(!t.exists());
        drop(s);
        let (mut s, _) = Safe::open(&dir, PW).unwrap();
        let top = Safe::list(&s.items, "");
        assert_eq!(top.iter().map(|i| (i.name(), i.dir, i.size)).collect::<Vec<_>>(), [("Taxes", true, 8), ("Taxes2.txt", false, 5)]);
        // The place it came from is gone, and something has its name where it goes.
        let to = d.join("elsewhere");
        fs::create_dir_all(to.join("Taxes")).unwrap();
        let (out, err) = s.take_out(&["Taxes".into()], Some(&to), &Progress::default());
        assert_eq!((out, err), (vec![to.join("Taxes (copy)")], None));
        assert_eq!(fs::read(to.join("Taxes (copy)/2025/return.pdf")).unwrap(), b"pdf");
        assert!(to.join("Taxes (copy)/2025/empty").is_dir());
        assert_eq!(names(&s), ["Taxes2.txt"], "a similar name is not the same folder");
        assert_eq!(fs::read_dir(&to).unwrap().count(), 2, "no leftovers");
    }

    #[test]
    fn same_names_do_not_collide() {
        let (d, _, mut s, _) = new("safe-same");
        for text in ["one", "two", "three"] {
            fs::write(d.join("a.txt"), text).unwrap();
            assert_eq!(add(&mut s, &d.join("a.txt")).moved, 1);
        }
        assert_eq!(names(&s), ["a (copy 2).txt", "a (copy).txt", "a.txt"]);
        assert_eq!(&look(&s, &item(&s, "a (copy).txt"), 9).unwrap()[..], b"two");
    }

    #[test]
    fn every_kind_of_damage_is_noticed_and_nothing_bad_comes_out() {
        let (d, dir, mut s, _) = new("safe-damage");
        let data: Vec<u8> = (0..2 * CHUNK + 50).map(|i| (i / 7) as u8).collect();
        fs::write(d.join("big"), &data).unwrap();
        add(&mut s, &d.join("big"));
        let it = item(&s, "big");
        let p = s.blob(&it.id);
        let good = fs::read(&p).unwrap();
        let body = good.len() - (data.len() + 3 * TAG);
        let sealed = CHUNK + TAG;
        let mut bad: Vec<(&str, Vec<u8>)> = vec![
            ("cut in a piece", good[..good.len() - 10].to_vec()),
            ("cut between pieces", good[..body + sealed].to_vec()),
            ("cut to the header", good[..body].to_vec()),
            ("nearly empty", good[..5].to_vec()),
            ("empty", vec![]),
            ("longer", [&good[..], b"x"].concat()),
        ];
        for (what, at) in [("magic", 0), ("nonce", body - 1), ("first piece", body), ("last byte", good.len() - 1)] {
            let mut b = good.clone();
            b[at] ^= 1;
            bad.push((what, b));
        }
        let mut b = good.clone();
        b[body..body + sealed].copy_from_slice(&good[body + sealed..body + 2 * sealed]);
        b[body + sealed..body + 2 * sealed].copy_from_slice(&good[body..body + sealed]);
        bad.push(("pieces swapped", b));
        for (what, bytes) in bad {
            fs::write(&p, bytes).unwrap();
            assert!(look(&s, &it, usize::MAX / 2).is_err(), "{what} was not noticed");
            let (out, err) = s.take_out(&["big".into()], None, &Progress::default());
            assert!(out.is_empty() && err.is_some() && !d.join("big").exists(), "{what}");
            assert_eq!(fs::read_dir(&d).unwrap().count(), 1, "{what} left something behind");
            assert_eq!(names(&s), ["big"], "{what}: still listed");
        }
        // Repaired (from a backup, say), it opens again.
        fs::write(&p, &good).unwrap();
        assert_eq!(look(&s, &it, usize::MAX / 2).unwrap()[..], data[..]);
        // One file put in another's place is noticed too.
        fs::write(d.join("small"), "tiny").unwrap();
        add(&mut s, &d.join("small"));
        fs::write(s.blob(&item(&s, "small").id), &good).unwrap();
        assert!(look(&s, &item(&s, "small"), 100).is_err());
        assert!(dir.exists());
    }

    #[test]
    fn a_lost_or_damaged_index_is_rebuilt() {
        for how in ["one", "both", "gone"] {
            let (d, dir, mut s, _) = new(&format!("safe-index-{how}"));
            fs::create_dir(d.join("T")).unwrap();
            fs::write(d.join("T/a.txt"), "aaa").unwrap();
            fs::write(d.join("b.txt"), "bbb").unwrap();
            add(&mut s, &d.join("T"));
            add(&mut s, &d.join("b.txt"));
            drop(s);
            match how {
                "one" => fs::write(dir.join("index"), "junk").unwrap(),
                "both" => ["index", "index.bak"].iter().for_each(|n| fs::write(dir.join(n), "junk").unwrap()),
                _ => ["index", "index.bak"].iter().for_each(|n| fs::remove_file(dir.join(n)).unwrap()),
            }
            for _ in 0..2 {
                let (s, _) = Safe::open(&dir, PW).unwrap();
                let texts: Vec<Vec<u8>> = s.items.iter().filter(|i| !i.dir).map(|i| look(&s, i, 9).unwrap().to_vec()).collect();
                assert_eq!(texts.len(), 2, "{how}: {:?}", names(&s));
                assert!(texts.contains(&b"aaa".to_vec()) && texts.contains(&b"bbb".to_vec()));
            }
        }
    }

    #[test]
    fn a_crash_at_any_step_loses_nothing() {
        let (d, dir, mut s, _) = new("safe-crash");
        let f = d.join("a.txt");
        fs::write(&f, "precious").unwrap();
        // Crashed while writing: half a file, the original untouched.
        fs::write(dir.join("files").join(format!("{}.part", hex(&[7; 16]))), "half").unwrap();
        // Crashed after writing but before naming it: put the index back as it was.
        let old = fs::read(dir.join("index")).unwrap();
        add(&mut s, &f);
        drop(s);
        fs::write(dir.join("index"), &old).unwrap();
        fs::write(&f, "precious").unwrap();
        let (mut s, _) = Safe::open(&dir, PW).unwrap();
        assert_eq!(names(&s), ["Recovered", "Recovered/a.txt"]);
        assert_eq!(&look(&s, &item(&s, "Recovered/a.txt"), 99).unwrap()[..], b"precious");
        assert!(f.exists() && blobs(&dir).len() == 1, "the half-written one is cleared away");
        // Crashed while taking out, after the index forgot it: it comes back.
        let it = item(&s, "Recovered/a.txt");
        let raw = fs::read(s.blob(&it.id)).unwrap();
        s.remove(&["Recovered".into()]).unwrap();
        fs::write(s.blob(&it.id), raw).unwrap();
        drop(s);
        let (s, _) = Safe::open(&dir, PW).unwrap();
        assert_eq!(s.items.iter().filter(|i| !i.dir).count(), 1);
    }

    #[test]
    fn a_failed_move_leaves_the_original_and_no_trace() {
        let (d, dir, mut s, _) = new("safe-fail");
        let f = d.join("a.txt");
        fs::write(&f, "x").unwrap();
        // Stopped by the person.
        let pr = Progress::default();
        pr.stop.store(true, Ordering::Relaxed);
        assert_eq!(s.add(std::slice::from_ref(&f), "", &pr).failed[0].1, "Stopped");
        assert!(f.exists() && s.items.is_empty() && blobs(&dir).is_empty());
        // The Safe folder can't go inside itself.
        assert!(!add(&mut s, &d).failed.is_empty() && !add(&mut s, &dir.join("key")).failed.is_empty());
        // No index can be written: a folder is in the way.
        fs::create_dir(dir.join("index.new")).unwrap();
        assert_eq!(add(&mut s, &f).failed.len(), 1);
        assert!(f.exists() && s.items.is_empty() && blobs(&dir).is_empty());
        fs::remove_dir(dir.join("index.new")).unwrap();
        assert_eq!(add(&mut s, &f).moved, 1);
        assert_eq!(add(&mut s, &d.join("nope")).failed.len(), 1);
    }

    /// A Safe folder made by the first version must open for ever. If this fails, the format
    /// changed: keep reading the old one instead of making the example again.
    #[test]
    fn a_safe_folder_from_the_first_version_opens() {
        let old = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/safe-v1");
        if !old.exists() {
            // `TIDYFOLD_MAKE_SAFE_V1=1 cargo test` made it, once.
            assert!(std::env::var_os("TIDYFOLD_MAKE_SAFE_V1").is_some(), "the example is missing");
            let (d, _, mut s, key) = new("safe-v1-make");
            fs::create_dir(d.join("Notes")).unwrap();
            fs::write(d.join("Notes/ছবি.txt"), "kept since version 1").unwrap();
            assert!(add(&mut s, &d.join("Notes")).failed.is_empty());
            s.items.iter_mut().for_each(|i| i.from = "/home/alex".into());
            s.save().unwrap();
            fs::create_dir_all(old.join("files")).unwrap();
            for n in ["key", "index"] {
                fs::copy(s.dir.join(n), old.join(n)).unwrap();
            }
            for b in blobs(&s.dir) {
                fs::copy(&b, old.join("files").join(b.file_name().unwrap())).unwrap();
            }
            fs::write(old.join("recovery.txt"), key.as_bytes()).unwrap();
        }
        let dir = scratch("safe-v1").join(".safe");
        fs::create_dir_all(dir.join("files")).unwrap();
        for n in ["key", "index"] {
            fs::copy(old.join(n), dir.join(n)).unwrap();
        }
        for b in blobs(&old) {
            fs::copy(&b, dir.join("files").join(b.file_name().unwrap())).unwrap();
        }
        let key = fs::read_to_string(old.join("recovery.txt")).unwrap();
        for secret in [PW, &key] {
            let (s, _) = Safe::open(&dir, secret).unwrap();
            assert_eq!(&look(&s, &item(&s, "Notes/ছবি.txt"), 99).unwrap()[..], "kept since version 1".as_bytes());
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_are_refused_and_everything_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let (d, dir, mut s, _) = new("safe-unix");
        fs::create_dir(d.join("f")).unwrap();
        fs::write(d.join("f/a"), "a").unwrap();
        std::os::unix::fs::symlink(d.join("f/a"), d.join("f/link")).unwrap();
        assert!(add(&mut s, &d.join("f")).failed[0].1.contains("link"));
        assert!(d.join("f/a").exists() && blobs(&dir).is_empty());
        add(&mut s, &d.join("f/a"));
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o077;
        assert_eq!([mode(&dir), mode(&dir.join("key")), mode(&dir.join("index")), mode(&blobs(&dir)[0])], [0; 4]);
    }
}
