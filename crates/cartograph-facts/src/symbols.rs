//! Symbols and call links (XS-25).
//!
//! A blob's `symbol.def` and `symbol.ref` facts (from the `symbols` adapters) are packed into one
//! [`FileSymbols`] per blob and kept as a blob fact, so a file that doesn't change costs nothing
//! after the first read. A call is not stored: [`edges_of`] resolves a file's refs against the files
//! around it when a view or an impact query asks, in this order.
//!
//! 1. The same file defines the name: exact.
//! 2. The file imports the name (or its namespace or class) and the import resolved to a file
//!    that exports it, through at most three re-exports: exact.
//! 3. Exactly one definition of the name is exported in the same package: likely.
//! 4. A few definitions of that name elsewhere: guessed, and hidden from the focus view by default.
//!
//! The result is a set: the order the inputs arrive in never changes it.
//!
//! Identity is SCIP-style (`cartograph <manager> <package> <version> <descriptor>`) with the file's
//! lineage standing for its path, so a symbol keeps its id when its file moves.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use crate::adapters::{AdapterSet, Limits};
use crate::schema::{AttrValue, BlobFact, FactKind, Part};

/// A definition and what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DefKind {
    Function,
    Method,
    Class,
    Type,
}

impl DefKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Method => "method",
            Self::Class => "class",
            Self::Type => "type",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "function" => Self::Function,
            "method" => Self::Method,
            "class" => Self::Class,
            "type" => Self::Type,
            _ => return None,
        })
    }
}

/// How a reference uses a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Role {
    Call,
    New,
    Type,
    /// A name this file imports: `name` as the other file calls it, `local` as this one does.
    Import,
    /// A name this file serves from another one (`export { a } from "./b"`, `export * from`).
    Reexport,
}

impl Role {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "call" => Self::Call,
            "new" => Self::New,
            "type" => Self::Type,
            "import" => Self::Import,
            "reexport" => Self::Reexport,
            _ => return None,
        })
    }
}

/// `symbol.def`: a name, its kind, where it is, whether other files can import it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Def {
    pub name: String,
    pub kind: DefKind,
    /// The class a method belongs to.
    pub container: Option<String>,
    pub exported: bool,
    /// `[start_line, start_col, end_line, end_col]`.
    pub span: [u32; 4],
    /// The declaration's first characters on one line, secrets masked: repo text, untrusted.
    pub sig: String,
    /// `name().`, `Class#`, `Class#method().` (SCIP descriptors), unique in the file.
    pub descriptor: String,
}

/// `symbol.ref`: a use of a name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Ref {
    pub name: String,
    pub role: Role,
    pub receiver: Option<String>,
    pub local: Option<String>,
    pub spec: Option<String>,
    pub span: [u32; 4],
}

/// Everything the symbols adapters say about one blob.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSymbols {
    pub defs: Vec<Def>,
    pub refs: Vec<Ref>,
}

/// `symbols@1.0.0+symbols-ts@1.0.0+...`: changes whenever one of the adapters does.
pub fn version() -> String {
    AdapterSet::symbols()
        .adapters()
        .iter()
        .map(|a| format!("{}@{}", a.name, a.version))
        .collect::<Vec<_>>()
        .join("+")
}

/// Whether the symbols adapters read a file of this path.
pub fn applies(path: &str) -> bool {
    matches!(
        path.rsplit_once('.').map(|x| x.1),
        Some("ts" | "mts" | "cts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "go" | "py")
    )
}

/// The package manager a path's language belongs to, for a moniker.
pub fn manager(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|x| x.1) {
        Some("go") => "go",
        Some("py") => "pip",
        _ => "npm",
    }
}

/// An attribute as text: an identifier is an expression to the adapters, so it arrives as one part.
fn str_attr(f: &BlobFact, key: &str) -> Option<String> {
    Some(match f.attrs.get(key)? {
        AttrValue::Str(s) => s.as_str().to_owned(),
        AttrValue::Parts { parts } => parts
            .as_slice()
            .iter()
            .map(|p| match p {
                Part::Lit(s) | Part::Expr(s) => s.as_str(),
            })
            .collect(),
    })
}

impl FileSymbols {
    /// Defs and refs from the facts the symbols adapters made, in span order, with descriptors.
    pub fn from_facts(facts: impl IntoIterator<Item = BlobFact>) -> Self {
        let (mut defs, mut refs) = (Vec::new(), Vec::new());
        for f in facts {
            match f.kind {
                FactKind::SymbolDef => {
                    let (Some(name), Some(kind)) = (
                        str_attr(&f, "name"),
                        str_attr(&f, "kind").as_deref().and_then(DefKind::parse),
                    ) else {
                        continue;
                    };
                    defs.push(Def {
                        name,
                        kind,
                        container: str_attr(&f, "container"),
                        exported: str_attr(&f, "exported").as_deref() == Some("true"),
                        span: f.span.0,
                        sig: f.evidence.text.as_str().to_owned(),
                        descriptor: String::new(),
                    });
                }
                FactKind::SymbolRef => {
                    let (Some(name), Some(role)) = (
                        str_attr(&f, "name"),
                        str_attr(&f, "role").as_deref().and_then(Role::parse),
                    ) else {
                        continue;
                    };
                    refs.push(Ref {
                        name,
                        role,
                        receiver: str_attr(&f, "receiver"),
                        local: str_attr(&f, "local"),
                        spec: str_attr(&f, "spec"),
                        span: f.span.0,
                    });
                }
                _ => {}
            }
        }
        Self::new(defs, refs)
    }

    /// Sorts, drops repeats and gives each def its descriptor.
    pub fn new(mut defs: Vec<Def>, mut refs: Vec<Ref>) -> Self {
        defs.sort_by(|a, b| (a.span, &a.name).cmp(&(b.span, &b.name)));
        defs.dedup_by(|a, b| a.span == b.span && a.name == b.name);
        refs.sort();
        refs.dedup();
        let mut seen: BTreeMap<String, u32> = BTreeMap::new();
        for d in &mut defs {
            let base = match (d.kind, &d.container) {
                (DefKind::Method, Some(c)) => format!("{c}#{}().", d.name),
                (DefKind::Method | DefKind::Function, None) | (DefKind::Function, Some(_)) => {
                    format!("{}().", d.name)
                }
                (DefKind::Class | DefKind::Type, _) => format!("{}#", d.name),
            };
            let n = seen.entry(base.clone()).or_default();
            // A second definition of the same name (an overload, a redeclared function) takes a
            // disambiguator, as in SCIP: `name(+1).`.
            d.descriptor = match (*n, base.strip_suffix("().")) {
                (0, _) | (_, None) => base.clone(),
                (k, Some(stem)) => format!("{stem}(+{k})."),
            };
            *n += 1;
        }
        Self { defs, refs }
    }

    pub fn encode(&self) -> Vec<u8> {
        postcard::to_stdvec(self).expect("symbols always encode")
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        postcard::from_bytes(bytes).ok()
    }

    pub fn def(&self, descriptor: &str) -> Option<&Def> {
        self.defs.iter().find(|d| d.descriptor == descriptor)
    }
}

/// The defs and refs of one blob, or None when no adapter reads the path. One parse serves every
/// adapter of the language.
pub fn extract(path: &str, bytes: &[u8]) -> Option<FileSymbols> {
    if !applies(path) {
        return None;
    }
    let facts = AdapterSet::symbols().run(path, bytes, &Limits::default());
    Some(FileSymbols::from_facts(
        facts.into_iter().flat_map(|a| a.facts),
    ))
}

/// A SCIP symbol string: `cartograph <manager> <package> <version> <descriptor>`, where the
/// descriptor is the file's namespace (the path it was first added at, so a moved file keeps it)
/// and the symbol's own descriptor. Spaces in a part are escaped as `%20`.
pub fn moniker(
    manager: &str,
    package: &str,
    version: &str,
    first_path: &str,
    desc: &str,
) -> String {
    let esc = |s: &str| s.replace(' ', "%20");
    let version = if version.is_empty() { "." } else { version };
    format!(
        "cartograph {} {} {} {}/{}",
        esc(manager),
        esc(package),
        esc(version),
        esc(first_path),
        esc(desc)
    )
}

// ------------------------------------------------------------------ resolution

/// How well a call is tied to its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Exact,
    Likely,
    Guessed,
}

/// A symbol: the lineage of its file and its descriptor. The empty descriptor is the file's top
/// level (a call made outside any function).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymId {
    pub file: i64,
    pub descriptor: String,
}

/// One call from a symbol to a symbol.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Edge {
    pub from: SymId,
    pub to: SymId,
    pub level: Level,
    /// Where the call is, in the caller's file.
    pub at: [u32; 4],
}

/// A file as the resolver sees it.
#[derive(Debug, Clone)]
pub struct FileCtx {
    pub id: i64,
    pub path: String,
    /// The service or library node the file belongs to.
    pub package: Option<i64>,
    pub syms: FileSymbols,
    /// The files this one imports, as the import links resolved them (IDX-06): lineage and path.
    pub imports: Vec<(i64, String)>,
}

/// What the resolver asks of the index: other files' symbols, and which files define a name.
pub trait World {
    fn file(&self, id: i64) -> Option<Rc<FileCtx>>;
    /// Files of the package with a definition called `name`.
    fn package_files(&self, package: Option<i64>, name: &str) -> Vec<i64>;
    /// Files anywhere with a definition called `name`, at most [`MAX_GUESS`] + 1 of them.
    fn all_files(&self, name: &str) -> Vec<i64>;
}

/// More candidates than this and a name-only match says nothing.
pub const MAX_GUESS: usize = 8;
/// Re-exports followed from a barrel file.
const MAX_REEXPORT: u8 = 3;

fn contains(outer: [u32; 4], inner: [u32; 4]) -> bool {
    (outer[0], outer[1]) <= (inner[0], inner[1]) && (inner[2], inner[3]) <= (outer[2], outer[3])
}

/// The innermost def whose span holds `at`.
fn enclosing(syms: &FileSymbols, at: [u32; 4]) -> Option<&Def> {
    syms.defs
        .iter()
        .filter(|d| contains(d.span, at))
        .min_by_key(|d| {
            (
                d.span[2] - d.span[0],
                d.span[3] as i64 - d.span[1] as i64,
                d.span,
            )
        })
}

fn strip_ext(p: &str) -> &str {
    for e in [
        ".d.ts", ".tsx", ".ts", ".mts", ".cts", ".jsx", ".js", ".mjs", ".cjs", ".py", ".go",
    ] {
        if let Some(s) = p.strip_suffix(e) {
            return s;
        }
    }
    p
}

fn dir(p: &str) -> &str {
    p.rsplit_once('/').map_or("", |x| x.0)
}

/// `a/b/../c` as `a/c`.
fn normalise(p: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for s in p.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    out.join("/")
}

/// Whether the import `spec`, written in `from`, can name the file `target`. The import links have
/// already said that `from` imports `target`: this only picks which specifier is which.
fn spec_matches(from: &str, spec: &str, target: &str) -> bool {
    let t = strip_ext(target);
    let t_index = t
        .strip_suffix("/index")
        .or_else(|| t.strip_suffix("/__init__"))
        .unwrap_or(t);
    let tail = |want: &str| {
        let want = want.trim_matches('/');
        !want.is_empty()
            && [t, t_index]
                .iter()
                .any(|t| *t == want || t.ends_with(&format!("/{want}")))
    };
    if from.ends_with(".py") {
        let dots = spec.chars().take_while(|c| *c == '.').count();
        let rest = spec[dots..].replace('.', "/");
        if dots == 0 {
            return tail(&rest);
        }
        let mut base = dir(from).to_owned();
        for _ in 1..dots {
            base = dir(&base).to_owned();
        }
        let joined = normalise(&format!("{base}/{rest}"));
        return [t, t_index].contains(&joined.as_str());
    }
    let spec = strip_ext(spec);
    if spec.starts_with('.') {
        let joined = normalise(&format!("{}/{spec}", dir(from)));
        return [t, t_index].contains(&joined.as_str());
    }
    // An alias (`@/lib/x`, `~/x`) or a workspace package: the path's tail.
    tail(spec.trim_start_matches(['@', '~', '#']))
}

fn targets_of<'a>(f: &'a FileCtx, spec: &'a str) -> impl Iterator<Item = i64> + 'a {
    f.imports
        .iter()
        .filter(move |(_, p)| spec_matches(&f.path, spec, p))
        .map(|(id, _)| *id)
}

/// The exported definitions of `name` in `file`, through its re-exports.
fn find_export(
    world: &dyn World,
    file: i64,
    name: &str,
    left: u8,
    seen: &mut BTreeSet<i64>,
) -> BTreeSet<SymId> {
    let mut out = BTreeSet::new();
    let Some(ctx) = world.file(file) else {
        return out;
    };
    if !seen.insert(file) {
        return out;
    }
    let exported = || {
        ctx.syms
            .defs
            .iter()
            .filter(|d| d.exported && d.container.is_none())
    };
    for d in exported() {
        let hit = d.name == name || (name == "default" && exported().count() == 1);
        if hit {
            out.insert(SymId {
                file,
                descriptor: d.descriptor.clone(),
            });
        }
    }
    if out.is_empty() && left > 0 {
        for r in ctx.syms.refs.iter().filter(|r| r.role == Role::Reexport) {
            let Some(spec) = r.spec.as_deref() else {
                continue;
            };
            let (as_name, from_name) = (r.local.as_deref().unwrap_or(&r.name), r.name.as_str());
            let (star, named) = (from_name == "*", as_name == name);
            if !star && !named {
                continue;
            }
            for t in targets_of(&ctx, spec) {
                let want = if star { name } else { from_name };
                out.extend(find_export(world, t, want, left - 1, seen));
            }
        }
    }
    out
}

fn sym(file: i64, d: &Def) -> SymId {
    SymId {
        file,
        descriptor: d.descriptor.clone(),
    }
}

/// What a call ref resolves to, with the level.
fn resolve(
    world: &dyn World,
    f: &FileCtx,
    r: &Ref,
    caller: Option<&Def>,
) -> BTreeSet<(SymId, Level)> {
    let exact = |s: BTreeSet<SymId>| s.into_iter().map(|s| (s, Level::Exact)).collect();
    let binding = |local: &str| {
        f.syms
            .refs
            .iter()
            .filter(|b| b.role == Role::Import && b.local.as_deref().unwrap_or(&b.name) == local)
            .min()
    };
    let member = r.receiver.is_some();
    let mut seen = BTreeSet::new();
    match r.receiver.as_deref() {
        None => {
            let same: BTreeSet<SymId> = f
                .syms
                .defs
                .iter()
                .filter(|d| d.name == r.name && d.container.is_none())
                .map(|d| sym(f.id, d))
                .collect();
            if !same.is_empty() {
                return exact(same);
            }
            if let Some(b) = binding(&r.name).filter(|b| b.name != "*") {
                let mut hits = BTreeSet::new();
                for t in b.spec.iter().flat_map(|s| targets_of(f, s)) {
                    seen.clear();
                    hits.extend(find_export(world, t, &b.name, MAX_REEXPORT, &mut seen));
                }
                if !hits.is_empty() {
                    return exact(hits);
                }
            }
        }
        Some("this" | "self") => {
            if let Some(c) = caller.and_then(|c| c.container.as_deref()) {
                let same: BTreeSet<SymId> = f
                    .syms
                    .defs
                    .iter()
                    .filter(|d| d.name == r.name && d.container.as_deref() == Some(c))
                    .map(|d| sym(f.id, d))
                    .collect();
                if !same.is_empty() {
                    return exact(same);
                }
            }
        }
        Some(x)
            if x.chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '$') =>
        {
            // A class defined here: its static method.
            let own: BTreeSet<SymId> = f
                .syms
                .defs
                .iter()
                .filter(|d| d.name == r.name && d.container.as_deref() == Some(x))
                .map(|d| sym(f.id, d))
                .collect();
            if !own.is_empty() {
                return exact(own);
            }
            if let Some(b) = binding(x) {
                let mut hits = BTreeSet::new();
                for t in b.spec.iter().flat_map(|s| targets_of(f, s)) {
                    if b.name == "*" {
                        seen.clear();
                        hits.extend(find_export(world, t, &r.name, MAX_REEXPORT, &mut seen));
                    } else if let Some(c) = world.file(t) {
                        hits.extend(
                            c.syms
                                .defs
                                .iter()
                                .filter(|d| {
                                    d.exported
                                        && d.name == r.name
                                        && d.container.as_deref() == Some(b.name.as_str())
                                })
                                .map(|d| sym(t, d)),
                        );
                    }
                }
                if !hits.is_empty() {
                    return exact(hits);
                }
            }
        }
        Some(_) => {}
    }
    // Neither this file nor its imports say: other files that define the name.
    // A Go call `pkg.Func()` names a function through its package, so there the receiver doesn't
    // make the target a method.
    let qualified = f.path.ends_with(".go");
    let wanted = |d: &Def| {
        d.name == r.name
            && (d.container.is_some() == member || (qualified && d.container.is_none()))
            && !(d.kind == DefKind::Type && r.role != Role::Type)
    };
    let mut theirs = BTreeSet::new();
    for file in world.package_files(f.package, &r.name) {
        if let Some(c) = world.file(file) {
            theirs.extend(
                c.syms
                    .defs
                    .iter()
                    .filter(|d| d.exported && wanted(d))
                    .map(|d| sym(file, d)),
            );
        }
    }
    if theirs.len() == 1 {
        return theirs.into_iter().map(|s| (s, Level::Likely)).collect();
    }
    let mut guess = BTreeSet::new();
    let files = world.all_files(&r.name);
    if files.len() <= MAX_GUESS {
        for file in files {
            if let Some(c) = world.file(file) {
                guess.extend(
                    c.syms
                        .defs
                        .iter()
                        .filter(|d| wanted(d))
                        .map(|d| sym(file, d)),
                );
            }
        }
    }
    if guess.len() <= MAX_GUESS {
        return guess.into_iter().map(|s| (s, Level::Guessed)).collect();
    }
    BTreeSet::new()
}

/// Every call a file makes, from the symbol it is made in (or the file's top level) to what it
/// resolves to. A set: sorted, and the same whatever order the world hands its files in.
pub fn edges_of(world: &dyn World, f: &FileCtx) -> Vec<Edge> {
    let mut out = BTreeSet::new();
    for r in &f.syms.refs {
        if !matches!(r.role, Role::Call | Role::New) {
            continue;
        }
        let caller = enclosing(&f.syms, r.span);
        let from = SymId {
            file: f.id,
            descriptor: caller.map(|d| d.descriptor.clone()).unwrap_or_default(),
        };
        for (to, level) in resolve(world, f, r, caller) {
            out.insert(Edge {
                from: from.clone(),
                to,
                level,
                at: r.span,
            });
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests;
