//! The failure recorder behind `cartograph report` (SRV-25): a panic hook and an error recorder
//! that append one structured record to `<data>/logs/failures.jsonl`.
//!
//! The record is on an allowlist: a version, the OS, a command name, a step, an extractor and its
//! version, counts and an error chain. The chain is the only free text, and it is scrubbed before
//! it is stored: URLs, quoted text (where an error would quote code or a commit message), paths,
//! file names, object ids and e-mail addresses are replaced by placeholders. Nothing here opens a
//! network connection.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};

/// The file the records are appended to, inside `<data>/logs/`.
pub const FILE: &str = "failures.jsonl";
/// The file is renamed to `failures.jsonl.1` (replacing the older one) past this size.
pub const ROTATE_BYTES: u64 = 10 * 1024 * 1024;
/// The longest a line of the error chain may be.
const LINE_MAX: usize = 240;
/// Extensions kept in a placeholder; any other is dropped.
const KEEP_EXT: &[&str] = &[
    "ts", "tsx", "js", "jsx", "mjs", "cjs", "go", "py", "php", "json", "yaml", "yml", "proto",
    "md", "toml", "rs", "lock", "sql", "graphql",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub schema: u32,
    /// UTC, `2026-01-02T03:04:05Z`.
    pub at: String,
    /// `error` or `panic`.
    pub kind: String,
    pub version: String,
    pub os: String,
    pub arch: String,
    pub command: String,
    pub step: String,
    pub extractor: Option<String>,
    pub extractor_version: Option<String>,
    pub chain: Vec<String>,
    pub counts: BTreeMap<String, u64>,
}

#[derive(Default, Clone)]
struct Ctx {
    command: String,
    roots: Vec<String>,
    step: Option<String>,
    extractor: Option<(String, String)>,
    counts: BTreeMap<String, u64>,
}

static CTX: Mutex<Ctx> = Mutex::new(Ctx {
    command: String::new(),
    roots: Vec::new(),
    step: None,
    extractor: None,
    counts: BTreeMap::new(),
});

fn with_ctx<T>(f: impl FnOnce(&mut Ctx) -> T) -> Option<T> {
    // try_lock: a panic raised while the lock is held must not deadlock the panic hook.
    let mut g = match CTX.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
        Err(_) => return None,
    };
    Some(f(&mut g))
}

/// Names the command that runs and the folders whose paths become `<repo-N>` (first is `<repo-1>`).
pub fn begin(command: &str, roots: &[PathBuf]) {
    with_ctx(|c| {
        c.command = command.to_owned();
        c.roots = roots
            .iter()
            .map(|r| r.to_string_lossy().trim_end_matches(['/', '\\']).to_owned())
            .filter(|r| !r.is_empty())
            .collect();
    });
}

/// The step now running, as a short fixed phrase.
pub fn note_step(step: &'static str) {
    with_ctx(|c| c.step = Some(step.to_owned()));
}

/// The extractor that was running; both are fixed strings of the program.
pub fn note_extractor(name: &'static str, version: &'static str) {
    with_ctx(|c| c.extractor = Some((name.to_owned(), version.to_owned())));
}

/// A count to show in the report (blobs, commits).
pub fn note_count(key: &'static str, n: usize) {
    with_ctx(|c| {
        c.counts.insert(key.to_owned(), n as u64);
    });
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("the scrub pattern compiles"))
}

/// Replaces everything that could name the user's code, repositories or remotes. Idempotent.
pub fn scrub(text: &str, roots: &[String]) -> String {
    static URL: OnceLock<Regex> = OnceLock::new();
    static SCP: OnceLock<Regex> = OnceLock::new();
    static MAIL: OnceLock<Regex> = OnceLock::new();
    static DQ: OnceLock<Regex> = OnceLock::new();
    static SQ: OnceLock<Regex> = OnceLock::new();
    static BQ: OnceLock<Regex> = OnceLock::new();
    static PATH: OnceLock<Regex> = OnceLock::new();
    static FILE_RE: OnceLock<Regex> = OnceLock::new();
    static OID: OnceLock<Regex> = OnceLock::new();

    let s = re(&URL, r"[A-Za-z][A-Za-z0-9+.-]*://\S+").replace_all(text, "<url>");
    let s = re(&SCP, r"[\w.-]+@[\w.-]+:[\w./~-]+").replace_all(&s, "<url>");
    let s = re(&MAIL, r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+").replace_all(&s, "<email>");
    let s = re(&DQ, r#""[^"\n]*""#).replace_all(&s, "<quoted>");
    let s = re(&BQ, r"`[^`\n]*`").replace_all(&s, "<quoted>");
    // An apostrophe in "can't" is not a quote: a quote opens after a space or a bracket.
    let s = re(&SQ, r"(^|[\s(\[:=,])'[^'\n]*'").replace_all(&s, "${1}<quoted>");
    let s = re(&PATH, r#"[^\s"'|;,()\[\]{}=]*[\\/][^\s"'|;,()\[\]{}=]*"#).replace_all(
        &s,
        |c: &Captures| {
            let m = &c[0];
            if m.starts_with("<repo-") || m.starts_with("<path>/") || m.starts_with("<url>") {
                return m.to_owned();
            }
            let keep = m.trim_end_matches(['.', ':']).len();
            place(&m[..keep], roots) + &m[keep..]
        },
    );
    let s = re(
        &FILE_RE,
        r"\b[\w@+-][\w@.+-]*\.(ts|tsx|js|jsx|mjs|cjs|go|py|php|json|ya?ml|proto|md|toml|rs|lock|sql|graphql)\b",
    )
    .replace_all(&s, "<file>.$1");
    let s = re(&OID, r"\b[0-9a-f]{12,64}\b").replace_all(&s, |c: &Captures| {
        let m = &c[0];
        if m.bytes().any(|b| b.is_ascii_digit()) && m.bytes().any(|b| b.is_ascii_lowercase()) {
            "<oid>".to_owned()
        } else {
            m.to_owned()
        }
    });
    s.lines()
        .map(|l| match l.char_indices().nth(LINE_MAX) {
            Some((i, _)) => format!("{}…", &l[..i]),
            None => l.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `<repo-1>/<depth-3>.ts`: the repo, how deep the file is and its extension, nothing else.
fn place(path: &str, roots: &[String]) -> String {
    let norm = path.replace('\\', "/");
    let mut best: Option<(usize, String)> = None;
    for (i, r) in roots.iter().enumerate() {
        let r = r.replace('\\', "/");
        let hit = norm == r || norm.strip_prefix(&r).is_some_and(|t| t.starts_with('/'));
        if hit && best.as_ref().is_none_or(|(_, b)| r.len() > b.len()) {
            best = Some((i, r));
        }
    }
    let (label, rest) = match &best {
        Some((i, r)) => (format!("<repo-{}>", i + 1), &norm[r.len()..]),
        None => ("<path>".to_owned(), norm.as_str()),
    };
    let parts: Vec<&str> = rest
        .split('/')
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .collect();
    if parts.is_empty() {
        return label;
    }
    let ext = parts
        .last()
        .and_then(|f| f.rsplit_once('.'))
        .map(|(_, e)| e.to_ascii_lowercase())
        .filter(|e| KEEP_EXT.contains(&e.as_str()))
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    format!("{label}/<depth-{}>{ext}", parts.len())
}

/// A fixed word: lowercase letters, digits and `-_.: `, or `unknown`.
pub fn word(s: &str) -> String {
    if !s.is_empty()
        && s.len() <= 48
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.: ".contains(&b))
    {
        s.to_owned()
    } else {
        "unknown".to_owned()
    }
}

fn now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    utc(secs)
}

/// `2026-01-02T03:04:05Z` for Unix seconds (civil-from-days).
pub fn utc(secs: u64) -> String {
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn build(kind: &str, chain: &[String]) -> Record {
    let c = with_ctx(|c| c.clone()).unwrap_or_default();
    Record {
        schema: 1,
        at: now(),
        kind: kind.to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        step: word(c.step.as_deref().unwrap_or(&c.command)),
        command: word(&c.command),
        extractor: c.extractor.as_ref().map(|e| word(&e.0)),
        extractor_version: c.extractor.as_ref().map(|e| word(&e.1)),
        chain: chain.iter().map(|l| scrub(l, &c.roots)).collect(),
        counts: c.counts,
    }
}

/// Appends a record for a failed command: `what`, `why` and any causes become the chain.
pub fn record_error(data: &Path, chain: &[String]) -> std::io::Result<()> {
    append(data, &build("error", chain))
}

fn append(data: &Path, rec: &Record) -> std::io::Result<()> {
    let dir = data.join("logs");
    crate::paths::create_private_dir(&dir)?;
    let file = dir.join(FILE);
    if std::fs::metadata(&file).is_ok_and(|m| m.len() > ROTATE_BYTES) {
        std::fs::rename(&file, dir.join(format!("{FILE}.1")))?;
    }
    let mut line = serde_json::to_string(rec).map_err(std::io::Error::other)?;
    line.push('\n');
    let mut o = std::fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(&file)?.write_all(line.as_bytes())
}

/// The newest record, or `None` when no failure was recorded.
pub fn last(data: &Path) -> Option<Record> {
    let dir = data.join("logs");
    [FILE.to_owned(), format!("{FILE}.1")].iter().find_map(|f| {
        let text = std::fs::read_to_string(dir.join(f)).ok()?;
        text.lines()
            .rev()
            .find_map(|l| serde_json::from_str::<Record>(l).ok())
    })
}

/// Records a panic, then runs the hook that was there. The message is scrubbed; the location is
/// kept only when it is one of the program's own source paths.
pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic with no message".into());
        let mut chain = vec![format!("panic: {msg}")];
        if let Some(l) = info.location() {
            let f = l.file().replace('\\', "/");
            if let Some(i) = f.find("crates/") {
                chain.push(format!("at {}:{}", &f[i..], l.line()));
            }
        }
        if let Ok(data) = crate::paths::data_dir() {
            let _ = append(&data, &build("panic", &chain));
        }
        prev(info);
    }));
}

#[cfg(test)]
mod tests;
