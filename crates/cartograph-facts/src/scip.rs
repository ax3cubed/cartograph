//! SCIP in and out (XS-27): the part that needs no index.
//!
//! A SCIP file is untrusted protobuf. It is read as a stream (the top-level message is walked field
//! by field and each document is parsed alone, so memory holds one document, never the file), under
//! caps on the file, a document, the documents and the occurrences. Nothing in it is executed, a
//! path in it is only ever compared with the paths of the indexed tree (see [`clean_path`]), and
//! every string is kept as untrusted text: capped in its type ([`Capped`]), masked where a
//! secret could ride in it, and dropped, counted, when it is over the cap or malformed.
//!
//! What is kept of a document is [`DocFacts`]: its occurrences (symbol, range, roles, enclosing
//! range) and a short name for each symbol. Documentation, relationships, signatures, diagnostics
//! and the document text are not kept.
//!
//! [`scip_call_edges`] and [`agreement`] are the check of the phase 5 exit gate: how many of the
//! calls scip-typescript found between files of the repository the resolver of `symbols` found too.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Read};

use protobuf::{CodedInputStream, Message};
use scip::symbol::{is_local_symbol, parse_symbol};
use scip::types::descriptor::Suffix;
use scip::types::{
    Document, Metadata, Occurrence, PositionEncoding, ProtocolVersion, SymbolInformation,
    TextEncoding, ToolInfo,
};
use serde::{Deserialize, Serialize};

use crate::schema::Capped;
use crate::symbols::{DefKind, FileSymbols};

/// The extractor name of a tool's facts is this, then the tool's name.
pub const EXTRACTOR_PREFIX: &str = "scip:";
/// `SymbolRole.Definition`.
pub const DEFINITION: i32 = 1;
/// `SymbolRole.Import`.
pub const IMPORT: i32 = 2;

type Symbol = Capped<1024>;
type Name = Capped<200>;

/// What a file may hold and how much of it is read.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The whole file, in bytes (512 MiB, XS-27).
    pub max_bytes: u64,
    /// One document message.
    pub max_doc_bytes: u32,
    pub max_documents: u64,
    /// Kept per document; more are dropped and counted.
    pub max_occurrences: usize,
    /// Kept per document.
    pub max_infos: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 512 << 20,
            max_doc_bytes: 32 << 20,
            max_documents: 1_000_000,
            max_occurrences: 500_000,
            max_infos: 100_000,
        }
    }
}

/// Why a file was refused. Bad documents are not an error: they are dropped and counted.
#[derive(Debug)]
pub enum ScipError {
    Io(io::Error),
    /// Not protobuf, or not a SCIP index.
    Malformed(String),
    /// Over a cap: which one.
    TooLarge(&'static str),
}

impl fmt::Display for ScipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "can't read the file: {e}"),
            Self::Malformed(m) => write!(f, "not a SCIP index: {m}"),
            Self::TooLarge(what) => write!(f, "over the limit on {what}"),
        }
    }
}

impl std::error::Error for ScipError {}

/// Who made the index: the extractor name and version its facts are stored under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meta {
    pub tool: String,
    pub version: String,
}

impl Meta {
    pub fn extractor(&self) -> String {
        format!("{EXTRACTOR_PREFIX}{}", self.tool)
    }
}

/// A tool name or version as a short, plain token: it names a row, so it takes no text from the
/// file beyond letters, digits and `._-`.
fn token(s: &str, max: usize) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .take(max)
        .collect()
}

/// One occurrence of a symbol: where, and in what role.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Occ {
    pub symbol: String,
    /// `[start_line, start_col, end_line, end_col]`.
    pub range: [u32; 4],
    pub roles: i32,
    /// The whole definition, for a definition that says so.
    pub enclosing: Option<[u32; 4]>,
}

/// A short name for a symbol, from the file's `SymbolInformation`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Info {
    pub symbol: String,
    pub kind: i32,
    pub name: String,
}

/// What a document says, sorted and without repeats, so equal documents are equal bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocFacts {
    pub occs: Vec<Occ>,
    pub infos: Vec<Info>,
}

impl DocFacts {
    pub fn new(mut occs: Vec<Occ>, mut infos: Vec<Info>) -> Self {
        occs.sort();
        occs.dedup();
        infos.sort();
        infos.dedup();
        Self { occs, infos }
    }

    pub fn is_empty(&self) -> bool {
        self.occs.is_empty() && self.infos.is_empty()
    }

    pub fn encode(&self) -> Vec<u8> {
        postcard::to_stdvec(self).expect("scip facts always encode")
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        postcard::from_bytes(bytes).ok()
    }

    /// What is here and not in `other`.
    pub fn minus(&self, other: &DocFacts) -> DocFacts {
        let known: BTreeSet<&Occ> = other.occs.iter().collect();
        let known_i: BTreeSet<&Info> = other.infos.iter().collect();
        DocFacts {
            occs: self
                .occs
                .iter()
                .filter(|o| !known.contains(o))
                .cloned()
                .collect(),
            infos: self
                .infos
                .iter()
                .filter(|i| !known_i.contains(i))
                .cloned()
                .collect(),
        }
    }
}

/// A path from a document, as a tree path, or None when it names something outside the tree: an
/// absolute path, a drive, a `..`, a NUL, a backslash or an empty or oversized name. `.` and empty
/// components are dropped. The caller still checks the path exists in the tree.
pub fn clean_path(p: &str) -> Option<String> {
    if p.is_empty() || p.len() > crate::schema::MAX_PATH || p.contains(['\0', '\\']) {
        return None;
    }
    if p.starts_with('/') || p.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let mut out = Vec::new();
    for c in p.split('/') {
        match c {
            "" | "." => {}
            ".." => return None,
            c if c.chars().any(char::is_control) => return None,
            c => out.push(c),
        }
    }
    (!out.is_empty()).then(|| out.join("/"))
}

fn nonneg(v: i32) -> Option<u32> {
    u32::try_from(v).ok()
}

/// A SCIP range (three or four numbers, or a typed range) as four, start not after end.
fn range4(flat: &[i32]) -> Option<[u32; 4]> {
    let r = match flat {
        [l, s, e] => [nonneg(*l)?, nonneg(*s)?, nonneg(*l)?, nonneg(*e)?],
        [sl, sc, el, ec] => [nonneg(*sl)?, nonneg(*sc)?, nonneg(*el)?, nonneg(*ec)?],
        _ => return None,
    };
    ((r[0], r[1]) <= (r[2], r[3])).then_some(r)
}

fn occurrence_range(o: &Occurrence) -> Option<[u32; 4]> {
    use scip::types::occurrence::Typed_range as T;
    match &o.typed_range {
        Some(T::SingleLineRange(r)) => range4(&[r.line, r.start_character, r.end_character]),
        Some(T::MultiLineRange(r)) => {
            range4(&[r.start_line, r.start_character, r.end_line, r.end_character])
        }
        _ if !o.range.is_empty() => range4(&o.range),
        _ => None,
    }
}

fn occurrence_enclosing(o: &Occurrence) -> Option<[u32; 4]> {
    use scip::types::occurrence::Typed_enclosing_range as T;
    match &o.typed_enclosing_range {
        Some(T::SingleLineEnclosingRange(r)) => {
            range4(&[r.line, r.start_character, r.end_character])
        }
        Some(T::MultiLineEnclosingRange(r)) => {
            range4(&[r.start_line, r.start_character, r.end_line, r.end_character])
        }
        _ if !o.enclosing_range.is_empty() => range4(&o.enclosing_range),
        _ => None,
    }
}

/// A symbol string that is local (`local 7`) or parses as a global one, within the cap.
fn valid_symbol(s: &str) -> Option<Symbol> {
    if s.is_empty() {
        return None;
    }
    let capped = Symbol::new(s).ok()?;
    (is_local_symbol(s) || parse_symbol(s).is_ok()).then_some(capped)
}

/// What a document held and what was left out of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocIn {
    pub path: String,
    pub facts: DocFacts,
    /// Occurrences and symbol infos dropped: malformed, over a cap or over the document's quota.
    pub dropped: u64,
}

/// A document's facts, or None when its path is not a tree path. Anything wrong inside the
/// document drops that occurrence only.
pub fn convert(doc: &Document, limits: &Limits) -> Option<DocIn> {
    let path = clean_path(&doc.relative_path)?;
    let mut dropped = 0u64;
    let mut occs = Vec::new();
    for o in &doc.occurrences {
        let ok = occs.len() < limits.max_occurrences;
        let item = (|| {
            let symbol = valid_symbol(&o.symbol)?;
            Some(Occ {
                symbol: symbol.as_str().to_owned(),
                range: occurrence_range(o)?,
                roles: o.symbol_roles,
                enclosing: occurrence_enclosing(o),
            })
        })();
        match item {
            Some(o) if ok => occs.push(o),
            _ => dropped += 1,
        }
    }
    let mut infos = Vec::new();
    for i in &doc.symbols {
        let item = (|| {
            let symbol = valid_symbol(&i.symbol)?;
            // A display name is repo text: masked, then capped by its type.
            let masked = cartograph_core::secrets::mask(&i.display_name);
            let name = Name::new(masked.into_owned()).ok()?;
            Some(Info {
                symbol: symbol.as_str().to_owned(),
                kind: i.kind.value(),
                name: name.as_str().to_owned(),
            })
        })();
        match item {
            Some(i) if infos.len() < limits.max_infos => infos.push(i),
            _ => dropped += 1,
        }
    }
    Some(DocIn {
        path,
        facts: DocFacts::new(occs, infos),
        dropped,
    })
}

/// A reader that stops at the byte cap, so a stream with no end can't be read forever.
struct CapRead<R> {
    inner: R,
    left: u64,
    hit: bool,
}

impl<R: Read> Read for CapRead<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            let mut one = [0u8; 1];
            // Exactly at the cap is a file at the cap; one more byte is over it.
            if self.inner.read(&mut one)? > 0 {
                self.hit = true;
                return Err(io::Error::other("over the file size cap"));
            }
            return Ok(0);
        }
        let n = buf.len().min(self.left.min(usize::MAX as u64) as usize);
        let got = self.inner.read(&mut buf[..n])?;
        self.left -= got as u64;
        Ok(got)
    }
}

/// What a file turned out to hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Totals {
    pub documents: u64,
    /// Documents whose path was not a tree path (absolute, `..`, and so on).
    pub bad_paths: u64,
    pub occurrences: u64,
    pub dropped: u64,
}

/// Reads a SCIP index as a stream. `on_doc` is called once per document, after the metadata,
/// which must come first (every indexer writes it first). Memory holds one document at a time.
pub fn read(
    r: impl Read,
    limits: &Limits,
    mut on_doc: impl FnMut(&Meta, DocIn) -> Result<(), ScipError>,
) -> Result<(Meta, Totals), ScipError> {
    let mut capped = CapRead {
        inner: r,
        left: limits.max_bytes,
        hit: false,
    };
    let mut meta: Option<Meta> = None;
    let mut totals = Totals::default();
    let res = (|| -> Result<(), ScipError> {
        let mut input = CodedInputStream::new(&mut capped);
        input.set_recursion_limit(16);
        let bad = |e: protobuf::Error| ScipError::Malformed(e.to_string());
        while let Some(tag) = input.read_raw_tag_or_eof().map_err(bad)? {
            // Field 1 (metadata) and 2 (documents), length-delimited; the rest is skipped.
            if tag & 7 == 2 && matches!(tag >> 3, 1 | 2) {
                let len = input.read_raw_varint32().map_err(bad)?;
                if len > limits.max_doc_bytes {
                    return Err(ScipError::TooLarge("the size of one document"));
                }
                let bytes = input.read_raw_bytes(len).map_err(bad)?;
                if tag >> 3 == 1 {
                    let m = Metadata::parse_from_bytes(&bytes).map_err(bad)?;
                    let tool: &ToolInfo = &m.tool_info;
                    let name = token(&tool.name, 64);
                    if name.is_empty() {
                        return Err(ScipError::Malformed(
                            "the metadata names no tool".to_owned(),
                        ));
                    }
                    let version = token(&tool.version, 32);
                    meta = Some(Meta {
                        tool: name,
                        version: if version.is_empty() {
                            "0".into()
                        } else {
                            version
                        },
                    });
                    continue;
                }
                let Some(m) = meta.as_ref() else {
                    return Err(ScipError::Malformed(
                        "a document comes before the metadata".to_owned(),
                    ));
                };
                totals.documents += 1;
                if totals.documents > limits.max_documents {
                    return Err(ScipError::TooLarge("the number of documents"));
                }
                let doc = Document::parse_from_bytes(&bytes).map_err(bad)?;
                match convert(&doc, limits) {
                    Some(d) => {
                        totals.occurrences += d.facts.occs.len() as u64;
                        totals.dropped += d.dropped;
                        on_doc(m, d)?;
                    }
                    None => totals.bad_paths += 1,
                }
            } else {
                protobuf::rt::skip_field_for_tag(tag, &mut input).map_err(bad)?;
            }
        }
        Ok(())
    })();
    match res {
        Ok(()) => {}
        Err(_) if capped.hit => return Err(ScipError::TooLarge("the size of the file")),
        Err(e) => return Err(e),
    }
    let meta = meta.ok_or_else(|| ScipError::Malformed("no metadata".to_owned()))?;
    Ok((meta, totals))
}

// ------------------------------------------------------------------ export

/// The index header: this tool, UTF-8 text. The project root names no real folder.
pub fn metadata() -> Metadata {
    let mut tool = ToolInfo::new();
    tool.name = "cartograph".into();
    tool.version = env!("CARGO_PKG_VERSION").into();
    let mut m = Metadata::new();
    m.version = ProtocolVersion::UnspecifiedProtocolVersion.into();
    m.tool_info = Some(tool).into();
    m.project_root = "file:///".into();
    m.text_document_encoding = TextEncoding::UTF8.into();
    m
}

fn flat(r: [u32; 4]) -> Vec<i32> {
    let to = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    if r[0] == r[2] {
        vec![to(r[0]), to(r[1]), to(r[3])]
    } else {
        vec![to(r[0]), to(r[1]), to(r[2]), to(r[3])]
    }
}

fn varint(mut v: u64, out: &mut Vec<u8>) {
    while v >= 0x80 {
        out.push((v as u8 & 0x7f) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// One field of the index message (1 the metadata, 2 a document) as bytes, so a file is written a
/// document at a time and never held whole.
pub fn field(number: u32, msg: &impl Message) -> Vec<u8> {
    let body = msg.write_to_bytes().expect("a message always encodes");
    let mut out = Vec::with_capacity(body.len() + 8);
    varint(u64::from(number) << 3 | 2, &mut out);
    varint(body.len() as u64, &mut out);
    out.extend_from_slice(&body);
    out
}

/// A document of the index for a path.
pub fn document(path: &str, facts: &DocFacts) -> Document {
    let mut d = Document::new();
    d.relative_path = path.to_owned();
    d.language = language(path).into();
    d.position_encoding = PositionEncoding::UTF8CodeUnitOffsetFromLineStart.into();
    for o in &facts.occs {
        let mut x = Occurrence::new();
        x.range = flat(o.range);
        x.symbol = o.symbol.clone();
        x.symbol_roles = o.roles;
        if let Some(e) = o.enclosing {
            x.enclosing_range = flat(e);
        }
        d.occurrences.push(x);
    }
    for i in &facts.infos {
        let mut x = SymbolInformation::new();
        x.symbol = i.symbol.clone();
        x.kind = protobuf::EnumOrUnknown::from_i32(i.kind);
        x.display_name = i.name.clone();
        d.symbols.push(x);
    }
    d
}

fn language(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|x| x.1) {
        Some("ts" | "mts" | "cts") => "TypeScript",
        Some("tsx") => "TypeScriptReact",
        Some("js" | "mjs" | "cjs") => "JavaScript",
        Some("jsx") => "JavaScriptReact",
        Some("go") => "Go",
        Some("py") => "Python",
        _ => "",
    }
}

/// A name as a SCIP descriptor part: plain, or in backticks.
fn escape(name: &str) -> String {
    if !name.is_empty() && scip::symbol::is_simple_identifier(name) {
        name.to_owned()
    } else {
        format!("`{}`", name.replace('`', "``"))
    }
}

/// The SCIP symbol of a definition: `cartograph <manager> <package> . <path as namespaces><descriptor>`.
/// The same identity as [`crate::symbols::moniker`], written so the string parses as SCIP.
pub fn symbol(manager: &str, package: &str, first_path: &str, descriptor: &str) -> Option<String> {
    let sp = |s: &str| {
        if s.is_empty() {
            ".".to_owned()
        } else {
            s.replace(' ', "  ")
        }
    };
    let ns: String = first_path
        .split('/')
        .filter(|c| !c.is_empty())
        .map(|c| format!("{}/", escape(c)))
        .collect();
    let s = format!(
        "cartograph {} {} . {ns}{descriptor}",
        sp(manager),
        sp(package)
    );
    (parse_symbol(&s).is_ok() && s.len() <= 1024).then_some(s)
}

/// SCIP's kind number for a definition.
fn kind_number(k: DefKind) -> i32 {
    match k {
        DefKind::Function => 17,
        DefKind::Method => 26,
        DefKind::Class => 7,
        DefKind::Type => 54,
    }
}

/// A span of the resolver (lines count from 1) as a SCIP range (lines count from 0). Columns are
/// bytes in the resolver and, in an index from scip-typescript, UTF-16 units: they agree on ASCII.
pub fn zero_based(span: [u32; 4]) -> [u32; 4] {
    [
        span[0].saturating_sub(1),
        span[1],
        span[2].saturating_sub(1),
        span[3],
    ]
}

/// A file's own definitions as SCIP: one definition occurrence (range of the name, enclosing range
/// the whole definition) and one info per def. `symbol_of` names a def by its descriptor.
pub fn own_definitions(syms: &FileSymbols, symbol_of: &dyn Fn(&str) -> Option<String>) -> DocFacts {
    let (mut occs, mut infos) = (Vec::new(), Vec::new());
    for d in &syms.defs {
        let Some(symbol) = symbol_of(&d.descriptor) else {
            continue;
        };
        // The signature starts where the definition does, so the name sits at its offset in it.
        let col = d.span[1] + d.sig.find(&d.name).unwrap_or(0) as u32;
        let end = col + d.name.chars().count() as u32;
        let line = d.span[0].saturating_sub(1);
        occs.push(Occ {
            symbol: symbol.clone(),
            range: [line, col, line, end],
            roles: DEFINITION,
            enclosing: Some(zero_based(d.span)),
        });
        infos.push(Info {
            symbol,
            kind: kind_number(d.kind),
            name: Name::truncated(&cartograph_core::secrets::mask(&d.name))
                .as_str()
                .to_owned(),
        });
    }
    DocFacts::new(occs, infos)
}

// ------------------------------------------------------------------ agreement

/// The name of a descriptor of the resolver (`Class#method().`, `fn(+1).`, `Class#`) as the last
/// name in it.
pub fn short_name(descriptor: &str) -> String {
    let d = descriptor.strip_suffix('.').unwrap_or(descriptor);
    let d = match d.rfind('(') {
        Some(i) if d.ends_with(')') => &d[..i],
        _ => d,
    };
    let d = d.strip_suffix('#').unwrap_or(d);
    d.rsplit('#').next().unwrap_or(d).to_owned()
}

/// A call from a named symbol (empty for the top level of a file) of one file to a named function
/// or method of another.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CallKey {
    pub from_path: String,
    pub from: String,
    pub to_path: String,
    pub to: String,
}

/// The last name of a symbol and its kind of descriptor, for a symbol that parses.
pub fn last_descriptor(symbol: &str) -> Option<(String, Suffix)> {
    let s = parse_symbol(symbol).ok()?;
    let d = s.descriptors.last()?;
    Some((d.name.clone(), d.suffix.enum_value().ok()?))
}

/// Whether `inner` lies inside `outer`.
pub fn within(outer: [u32; 4], inner: [u32; 4]) -> bool {
    (outer[0], outer[1]) <= (inner[0], inner[1]) && (inner[2], inner[3]) <= (outer[2], outer[3])
}

/// The calls between files of an index, as its documents say them: a reference to a method or
/// function whose definition is in another document, from the innermost definition that encloses
/// it. SCIP has no call role, so a reference to a function is a call: a function passed as a value
/// counts too, and a class reference is left out, since `new C()` and `x: C` look alike.
pub fn scip_call_edges(docs: &[(String, DocFacts)]) -> BTreeSet<CallKey> {
    let mut defs: BTreeMap<&str, (&str, String)> = BTreeMap::new();
    for (path, d) in docs {
        for o in d.occs.iter().filter(|o| o.roles & DEFINITION != 0) {
            if is_local_symbol(&o.symbol) {
                continue;
            }
            if let Some((name, Suffix::Method)) = last_descriptor(&o.symbol) {
                defs.entry(&o.symbol).or_insert((path, name));
            }
        }
    }
    let mut out = BTreeSet::new();
    for (path, d) in docs {
        let mut owners: Vec<([u32; 4], String)> = Vec::new();
        for o in d.occs.iter().filter(|o| o.roles & DEFINITION != 0) {
            if let (Some(e), Some((name, _))) = (o.enclosing, last_descriptor(&o.symbol)) {
                owners.push((e, name));
            }
        }
        for o in d
            .occs
            .iter()
            .filter(|o| o.roles & (DEFINITION | IMPORT) == 0)
        {
            let Some((to_path, to)) = defs.get(o.symbol.as_str()) else {
                continue;
            };
            let from = owners
                .iter()
                .filter(|(e, _)| within(*e, o.range))
                .min_by_key(|(e, _)| (e[2] - e[0], e[3] as i64 - e[1] as i64))
                .map(|(_, n)| n.clone())
                .unwrap_or_default();
            if (path.as_str(), &from) == (*to_path, to) {
                // A function's own recursion is not a link between two things.
                continue;
            }
            out.insert(CallKey {
                from_path: path.clone(),
                from,
                to_path: (*to_path).to_owned(),
                to: to.clone(),
            });
        }
    }
    out
}

/// How much of the reference edges the resolver has too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agreement {
    /// The edges of the SCIP index.
    pub reference: usize,
    /// The resolver's edges between the same files.
    pub ours: usize,
    /// Edges in both.
    pub both: usize,
}

impl Agreement {
    /// The share of the SCIP edges the resolver found, in percent (100 when there are none).
    pub fn percent(&self) -> f64 {
        if self.reference == 0 {
            return 100.0;
        }
        self.both as f64 * 100.0 / self.reference as f64
    }

    /// The share of the resolver's edges the SCIP index has, in percent.
    pub fn precision(&self) -> f64 {
        if self.ours == 0 {
            return 100.0;
        }
        self.both as f64 * 100.0 / self.ours as f64
    }
}

impl fmt::Display for Agreement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:.1}% of {} SCIP call edges found ({} of ours agree, {:.1}% of {})",
            self.percent(),
            self.reference,
            self.both,
            self.precision(),
            self.ours
        )
    }
}

/// Compares the SCIP edges with the resolver's. Only edges with both ends in a document of the
/// index count on the resolver's side, so a call the SCIP tool had no file for isn't held against
/// either.
pub fn agreement(
    scip: &BTreeSet<CallKey>,
    ours: &BTreeSet<CallKey>,
    paths: &BTreeSet<String>,
) -> Agreement {
    let ours: BTreeSet<&CallKey> = ours
        .iter()
        .filter(|k| paths.contains(&k.from_path) && paths.contains(&k.to_path))
        .collect();
    Agreement {
        reference: scip.len(),
        ours: ours.len(),
        both: scip.iter().filter(|k| ours.contains(k)).count(),
    }
}

#[cfg(test)]
mod tests;
