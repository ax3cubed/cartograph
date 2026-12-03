//! `cartograph update --check` (SRV-30): the one command whose job is to ask whether a newer
//! release exists. It never runs by itself: nothing else in the binary looks for a version, so a
//! user who never types it never makes the request.
//!
//! It makes one HTTPS `GET` to the release feed (the GitHub releases API for the repository named in
//! `Cargo.toml`), on the same client Ask uses (`ai::provider::get_blocking`), compares the tag with
//! this binary's version and prints the command that updates *this* copy, judged from the
//! executable's path ([`Install::detect`], no network). It never downloads or replaces anything, so
//! a tampered feed can at worst make it print the wrong version.
//!
//! `CARTOGRAPH_UPDATE_FEED` replaces the feed URL; the tests point it at a loopback server.

use std::path::Path;

use cartograph_core::{ExitCode, Report};
use cartograph_server::ai::provider::get_blocking;
use serde_json::json;

use crate::output::Out;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
pub const FEED_ENV: &str = "CARTOGRAPH_UPDATE_FEED";
/// A releases answer is a few KiB; anything past this is cut and then fails to parse.
const FEED_CAP: usize = 1024 * 1024;

/// How this copy got onto the machine, as far as its path says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    Cargo,
    Homebrew,
    Shell,
    Npm,
    Unknown,
}

impl Install {
    /// From the executable's path alone. The shell installer and `cargo install` can share a
    /// folder, so `~/.cargo/bin` reads as cargo and `~/.local/bin` as the shell installer.
    pub fn detect(exe: &Path) -> Self {
        let p = exe.to_string_lossy().replace('\\', "/");
        let has = |s: &str| p.contains(s);
        if has("/node_modules/") {
            Self::Npm
        } else if has("/Cellar/") || has("/homebrew/") || has("/linuxbrew/") {
            Self::Homebrew
        } else if has("/.cargo/bin/") {
            Self::Cargo
        } else if has("/.local/bin/") {
            Self::Shell
        } else {
            Self::Unknown
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Cargo => "cargo install",
            Self::Homebrew => "Homebrew",
            Self::Shell => "shell installer",
            Self::Npm => "npm",
            Self::Unknown => "unknown",
        }
    }

    /// The command that updates this copy. `Unknown` gets the releases page to read.
    pub fn command(self) -> String {
        match self {
            Self::Cargo => {
                format!("cargo install --locked --force --git {REPOSITORY} cartograph-cli")
            }
            Self::Homebrew => "brew upgrade cartograph".into(),
            Self::Shell => format!(
                "curl --proto '=https' --tlsv1.2 -LsSf \
                 {REPOSITORY}/releases/latest/download/cartograph-cli-installer.sh | sh"
            ),
            Self::Npm => "npm install --global cartograph@latest".into(),
            Self::Unknown => format!("see {REPOSITORY}/releases/latest"),
        }
    }
}

/// This copy's install method, from the running executable.
pub fn current_install() -> Install {
    std::env::current_exe()
        .map(|p| Install::detect(&p))
        .unwrap_or(Install::Unknown)
}

/// The default feed: the latest release of the repository in `Cargo.toml`.
fn default_feed() -> Option<String> {
    let path = REPOSITORY.strip_prefix("https://github.com/")?;
    Some(format!(
        "https://api.github.com/repos/{}/releases/latest",
        path.trim_end_matches('/')
    ))
}

/// `major.minor.patch`, with an optional `-pre` or `+build` tail and a leading `v`. A version
/// with a pre-release tail sorts before the same one without.
fn parse_version(s: &str) -> Option<(u64, u64, u64, bool)> {
    let s = s.trim().trim_start_matches('v');
    let (core, pre) = match s.split_once(['-', '+']) {
        Some((c, _)) => (c, true),
        None => (s, false),
    };
    let mut n = core.split('.').map(|p| p.parse::<u64>().ok());
    let v = (n.next()??, n.next()??, n.next()??, !pre);
    n.next().is_none().then_some(v)
}

/// The latest version named by a releases answer (`tag_name`).
fn latest_tag(body: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let tag = v.get("tag_name")?.as_str()?.trim();
    parse_version(tag)?;
    Some(tag.trim_start_matches('v').to_owned())
}

fn fail(what: impl Into<String>, why: impl Into<String>, action: impl Into<String>) -> Report {
    Report {
        what: what.into(),
        why: why.into(),
        action: action.into(),
        exit_code: ExitCode::Error,
    }
}

pub fn run(out: &Out) -> Result<(), Report> {
    let feed = match std::env::var(FEED_ENV).ok().filter(|v| !v.is_empty()) {
        Some(f) => f,
        None => default_feed().ok_or_else(|| {
            fail(
                "this build has no release feed",
                format!("its repository, {REPOSITORY}, isn't on GitHub"),
                "update the way you installed it",
            )
        })?,
    };
    let releases = format!("{REPOSITORY}/releases/latest");
    let (status, body) = get_blocking(&feed, FEED_CAP).map_err(|e| {
        fail(
            "couldn't reach the release feed",
            e,
            format!("check your connection, or look at {releases}"),
        )
    })?;
    if status != 200 {
        return Err(fail(
            "the release feed didn't give a version",
            format!("it answered {status}"),
            format!("try again later, or look at {releases}"),
        ));
    }
    let latest = latest_tag(&body).ok_or_else(|| {
        fail(
            "the release feed's answer isn't a release",
            "it has no `tag_name` that reads as a version",
            format!("look at {releases}"),
        )
    })?;
    // Both parse: `VERSION` is Cargo's, `latest` was checked above.
    let newer = match (parse_version(&latest), parse_version(VERSION)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    };
    let install = current_install();
    let command = install.command();
    let human = if newer {
        format!(
            "update available: {VERSION} -> {latest}\ninstalled with: {}\nrun: {command}",
            install.name()
        )
    } else {
        format!("cartograph {VERSION} is up to date (latest release: {latest})")
    };
    out.print(
        &human,
        json!({
            "current": VERSION,
            "latest": latest,
            "update_available": newer,
            "install": install.name(),
            "command": if newer { Some(command) } else { None },
        }),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_install_method_comes_from_the_path() {
        let d = |p: &str| Install::detect(Path::new(p));
        assert_eq!(d("/home/a/.cargo/bin/cartograph"), Install::Cargo);
        assert_eq!(
            d("/opt/homebrew/Cellar/cartograph/1.0/bin/cartograph"),
            Install::Homebrew
        );
        assert_eq!(
            d("/home/linuxbrew/.linuxbrew/bin/cartograph"),
            Install::Homebrew
        );
        assert_eq!(d("/home/a/.local/bin/cartograph"), Install::Shell);
        assert_eq!(
            d("/usr/lib/node_modules/cartograph/bin/cartograph"),
            Install::Npm
        );
        assert_eq!(
            d(r"C:\Users\a\AppData\npm\node_modules\cartograph\cartograph.exe"),
            Install::Npm
        );
        assert_eq!(d("/usr/local/bin/cartograph"), Install::Unknown);
    }

    #[test]
    fn versions_compare_by_number_not_text() {
        let p = |s| parse_version(s).unwrap();
        assert!(p("v0.10.0") > p("0.9.9"));
        assert!(p("1.0.0") > p("1.0.0-rc.1"));
        assert_eq!(parse_version("1.0"), None);
        assert_eq!(parse_version("1.0.0.1"), None);
        assert_eq!(parse_version("nightly"), None);
    }
}
