//! "Tidyfold 0.2.0 is out · Update now". At most once a day Tidyfold asks GitHub which release is
//! the latest: one HEAD request through the system's own `curl` (Linux, macOS and Windows 10+ all
//! have it), so the app carries no network code. It sends nothing about the person's files, and
//! About (F1) turns it off.
//!
//! Update now runs the same installer as the install page, pinned to that release. The script is
//! built into the app, never fetched, so nobody who gets into the website can run anything here. It
//! checks the download against the release's SHA256SUMS before replacing anything. A .deb install
//! is updated with the new .deb through the system's password prompt.
use std::path::{Path, PathBuf};
use std::process::Command;

const REPO: &str = "https://github.com/saikatnjm/tidyfold";
pub const SITE: &str = "https://tidyfold.pages.dev";
pub const INSTALL_PAGE: &str = "https://tidyfold.pages.dev/install";
/// Older versions, for whoever wants to go back to one.
pub const ALL_VERSIONS: &str = "https://github.com/saikatnjm/tidyfold/releases";

const INSTALL_SH: &str = include_str!("../site/install.sh");
const INSTALL_PS1: &str = include_str!("../site/install.ps1");

/// This is Tidyfold Movies: the same release, other files.
fn movies() -> bool {
    crate::PROGRAM == "tidyfold-movies"
}

/// Debian's list of what our package put on the disk: there only when it came as a .deb.
fn deb_list() -> PathBuf {
    PathBuf::from(format!("/var/lib/dpkg/info/{}.list", crate::PROGRAM))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Update {
    #[default]
    None,
    /// A newer release, by version number ("0.2.0").
    Available(String),
    Running(String),
    /// Installed: restart into this program.
    Done(PathBuf),
    /// It couldn't update itself; the steps are open in the browser.
    Failed(String),
}

fn parse(v: &str) -> (u32, u32, u32) {
    let mut it = v
        .trim()
        .trim_start_matches('v')
        .split('.')
        .map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

/// Exactly "1.2.3": a version goes into web addresses and commands, so nothing else may.
fn plain(v: &str) -> bool {
    v.split('.').count() == 3 && v.split('.').all(|p| (1..=6).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Is `version` a newer release than this app?
pub fn newer(version: &str) -> bool {
    parse(version) > parse(env!("CARGO_PKG_VERSION"))
}

/// The version in GitHub's answer to /releases/latest: `location: …/releases/tag/v0.2.0`.
fn version_from_headers(headers: &str) -> Option<String> {
    let loc = headers.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case("location").then(|| v.trim().to_string())
    })?;
    let tag = loc.rsplit_once("/tag/")?.1.trim_end_matches('/');
    let v = tag.strip_prefix('v').unwrap_or(tag);
    (plain(v) && parse(v) != (0, 0, 0)).then(|| v.to_string())
}

fn quiet(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(c, 0x0800_0000); // no console window
    c.stdin(std::process::Stdio::null())
}

/// Asks GitHub for the latest release (blocking: call it off the window's thread).
pub fn latest() -> Option<String> {
    let mut c = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    c.args(["-sSI", "--max-time", "15", "-A", concat!("tidyfold/", env!("CARGO_PKG_VERSION"))]).arg(format!("{REPO}/releases/latest"));
    let out = quiet(&mut c).output().ok()?;
    version_from_headers(&String::from_utf8_lossy(&out.stdout))
}

/// The .deb this copy came from: download the new one, check it against SHA256SUMS, install it
/// through pkexec (the system's own password prompt).
fn deb(url: &str, exe: &Path) -> Option<Command> {
    let ours = exe.starts_with("/usr") && deb_list().exists();
    let pkexec = ["/usr/bin/pkexec", "/bin/pkexec"].into_iter().find(|p| Path::new(p).exists())?;
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) || !ours {
        return None;
    }
    let f = if movies() { "Tidyfold-Movies-linux-x86_64.deb" } else { "Tidyfold-linux-x86_64.deb" };
    let script = format!(
        "set -e; d=$(mktemp -d); trap 'rm -rf \"$d\"' EXIT; cd \"$d\"; \
         get() {{ curl -fsSL -o \"$1\" \"$2\" || wget -qO \"$1\" \"$2\"; }}; \
         get {f} {url}/{f}; get SHA256SUMS {url}/SHA256SUMS; \
         grep '  {f}$' SHA256SUMS | sha256sum -c - >/dev/null; \
         {pkexec} dpkg -i \"$d/{f}\""
    );
    let mut c = Command::new("sh");
    c.args(["-c", &script]);
    Some(c)
}

/// The installer for this copy, and where it leaves the new program.
fn installer(version: &str) -> Option<(Command, PathBuf)> {
    if !plain(version) {
        return None;
    }
    let url = format!("{REPO}/releases/download/v{version}");
    let exe = std::env::current_exe().ok()?;
    if let Some(c) = deb(&url, &exe) {
        return Some((c, exe));
    }
    if cfg!(windows) {
        let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Programs").join(crate::APP_NAME);
        let mut c = Command::new("powershell");
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            // The script comes beside the command, so nothing in it needs quoting. What went wrong is
            // said in one plain line, not as PowerShell's own block of error text.
            "try { iex $env:TIDYFOLD_SCRIPT } catch { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }",
        ])
        // Started from PowerShell 7, Tidyfold inherits its module folders, and Windows' own
        // PowerShell then can't find Get-FileHash. Without this it uses its own.
        .env_remove("PSModulePath")
        .env("TIDYFOLD_SCRIPT", INSTALL_PS1)
        .env("TIDYFOLD_URL", &url)
        .env("TIDYFOLD_APP", crate::PROGRAM);
        return Some((c, dir.join(format!("{}.exe", crate::APP_NAME))));
    }
    let mut c = Command::new("sh");
    c.args(["-c", INSTALL_SH])
        .env("TIDYFOLD_URL", &url)
        .env("TIDYFOLD_APP", crate::PROGRAM);
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if cfg!(target_os = "macos") {
        // the script installs to /Applications when it can write there, else ~/Applications
        let probe = Path::new("/Applications/.tidyfold-update");
        let apps = if std::fs::write(probe, b"").is_ok() {
            let _ = std::fs::remove_file(probe);
            PathBuf::from("/Applications")
        } else {
            home.join("Applications")
        };
        return Some((c, apps.join(format!("{}.app/Contents/MacOS/{}", crate::APP_NAME, crate::PROGRAM))));
    }
    // Linux: a copy named tidyfold outside /usr is replaced where it is; any other copy gets the
    // one-line install in ~/.local/bin
    let dir = match exe.parent() {
        Some(d) if exe.file_name()? == crate::PROGRAM && !exe.starts_with("/usr") => d.to_path_buf(),
        _ => home.join(".local/bin"),
    };
    c.env("TIDYFOLD_DIR", &dir);
    Some((c, dir.join(crate::PROGRAM)))
}

/// Installs `version` (blocking: run it on a thread). Ok(the new program) or Err(what to say).
pub fn install(version: &str) -> Result<PathBuf, String> {
    let Some((mut cmd, exe)) = installer(version) else { return Err("this system isn't supported".into()) };
    let before = std::fs::metadata(&exe).and_then(|m| m.modified()).ok();
    let out = quiet(&mut cmd).output().map_err(|e| e.to_string())?;
    // trust the file, not only the exit code: the program must really have been replaced
    let changed = std::fs::metadata(&exe).and_then(|m| m.modified()).ok().is_some_and(|t| Some(t) != before);
    if out.status.success() && changed {
        Ok(exe)
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it stopped").trim();
        // the installers' own messages are plain sentences; drop the colour codes
        Err(last.replace("\u{1b}[31m", "").replace("\u{1b}[0m", "").trim_start_matches("x ").to_string())
    }
}

/// The install page's update steps for this system.
pub fn steps_page() -> String {
    if movies() {
        return format!("{SITE}/movies#install");
    }
    let anchor = if cfg!(windows) {
        "update-windows"
    } else if cfg!(target_os = "macos") {
        "update-macos"
    } else if deb_list().exists() {
        "update-debian"
    } else {
        "update-linux"
    };
    format!("{INSTALL_PAGE}#{anchor}")
}

pub fn release_page(version: &str) -> String {
    format!("{REPO}/releases/tag/v{version}")
}

/// Starts the new program; the caller closes this one.
pub fn restart(exe: &Path) -> bool {
    if cfg!(target_os = "macos") {
        exe.ancestors().nth(3).is_some_and(|app| Command::new("open").arg("-n").arg(app).spawn().is_ok())
    } else {
        Command::new(exe).spawn().is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(parse("0.2.10") > parse("0.2.9"));
        assert!(parse("v1.0.0") > parse("0.9.9"));
        assert_eq!(parse("0.2.5-rc1"), (0, 2, 5));
        assert!(!newer(env!("CARGO_PKG_VERSION")));
        assert!(!newer("0.0.1"));
        assert!(newer("999.0.0"));
    }

    #[test]
    fn reads_the_latest_tag() {
        let h = "HTTP/2 302 \r\ndate: x\r\nLocation: https://github.com/saikatnjm/tidyfold/releases/tag/v0.2.0\r\n\r\n";
        assert_eq!(version_from_headers(h), Some("0.2.0".into()));
        // no release yet: GitHub sends the releases list instead
        assert_eq!(version_from_headers("HTTP/2 302\r\nlocation: https://github.com/saikatnjm/tidyfold/releases\r\n"), None);
        assert_eq!(version_from_headers("HTTP/2 404\r\n"), None);
    }

    #[test]
    fn only_plain_versions_reach_a_command() {
        for bad in ["9.0.0;id", "9.0.0'; calc; '", "9.0.0-rc1", "9.0", "9.0.0.1", "9..0", "9.0.0/../x", "$(id).0.0", "", "9999999.0.0"] {
            assert!(!plain(bad), "{bad}");
            assert!(installer(bad).is_none(), "{bad}");
            assert_eq!(version_from_headers(&format!("location: {REPO}/releases/tag/v{bad}\r\n")), None, "{bad}");
        }
        assert!(plain("0.2.10"));
    }

    /// What "Update now" does, for real: only on CI's throwaway machines, as it installs the app.
    #[test]
    #[ignore = "downloads and installs a release"]
    fn updates_for_real() {
        // the second time it replaces the first one's copy
        for _ in 0..2 {
            let exe = install("0.2.0").unwrap();
            let out = Command::new(&exe).arg("--version").output().unwrap();
            assert!(out.status.success(), "{}", exe.display());
            println!("installed {}: {}", exe.display(), String::from_utf8_lossy(&out.stdout));
        }
    }

    #[test]
    fn the_installer_is_built_in() {
        let (c, _) = installer("9.0.0").unwrap();
        let said = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<String>();
        assert!(!said.contains("install.sh ||") && !said.contains("irm "));
        // both still refuse a file they couldn't check
        assert!(INSTALL_SH.contains("Checksum mismatch") && INSTALL_PS1.contains("Checksum mismatch"));
    }
}
