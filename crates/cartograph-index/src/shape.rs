//! Declared shapes (XS-29): the fields a handler's response type has, read from source text, and
//! the comparison with a spec's response schema.
//!
//! This is text, not a type checker. Each language reads one kind of declaration:
//!
//! - TypeScript: an `interface`, a `class`, or a `type` that is an object literal or an
//!   intersection of them. The response type is a return annotation (`Promise<Order>`, `Order[]`)
//!   or the `Response<Order>` parameter of an Express handler.
//! - Python: a class with annotated fields (a Pydantic model, a dataclass, a `TypedDict`), with
//!   `Field(alias=...)` as the wire name. The response type is `response_model=` or the `->`
//!   annotation.
//! - Go: a struct with `json` tags, embedded structs included. The response type is a declared
//!   result, or the one struct a handler encodes with `JSON(...)` or `Encode(...)`.
//!
//! A type that cannot be read (generics, unions, a name defined twice, a file the index doesn't
//! have) is `None`, and nothing is said about it. Type resolution is bounded: following a parent
//! type or a nested field goes at most [`MAX_DEPTH`] levels deep, so a recursive type ends there.

use std::collections::{BTreeMap, BTreeSet};

use cartograph_parse::openapi::SchemaField;
use regex::Regex;

/// Levels of parents and nested fields followed before a type stops being read (XS-29 security).
pub const MAX_DEPTH: usize = 8;
/// Types looked up for one operation: a second bound, for wide types.
const MAX_STEPS: usize = 2_000;
/// Findings kept for one operation.
const MAX_FINDINGS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Ts,
    Py,
    Go,
}

/// The language a path's declarations are read in.
pub fn lang(path: &str) -> Option<Lang> {
    match path.rsplit_once('.').map(|x| x.1)? {
        "ts" | "tsx" | "mts" | "cts" => Some(Lang::Ts),
        "py" => Some(Lang::Py),
        "go" => Some(Lang::Go),
        _ => None,
    }
}

/// A field of a declared type, as it goes over the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    /// The named type it holds, when it holds one (an array of it, or it).
    pub ty: Option<String>,
}

/// A declared type: its own fields, and the types it takes fields from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decl {
    pub fields: Vec<Field>,
    pub parents: Vec<String>,
}

// ---- text helpers ----

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn take_ident(s: &str) -> &str {
    let end = s
        .char_indices()
        .find(|(_, c)| !(is_ident(*c) || *c == '.'))
        .map_or(s.len(), |x| x.0);
    &s[..end]
}

fn last_segment(s: &str) -> &str {
    s.rsplit('.').next().unwrap_or(s)
}

/// Comments blanked out (newlines kept), outside strings.
fn blank_comments(lang: Lang, src: &str) -> String {
    let b: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let mut quote: Option<char> = None;
    while i < b.len() {
        let c = b[i];
        if let Some(q) = quote {
            out.push(c);
            if c == '\\' && q != '`' && i + 1 < b.len() {
                out.push(b[i + 1]);
                i += 1;
            } else if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '"' | '\'' | '`' => {
                quote = Some(c);
                out.push(c);
            }
            '#' if lang == Lang::Py => {
                while i < b.len() && b[i] != '\n' {
                    out.push(' ');
                    i += 1;
                }
                continue;
            }
            '/' if lang != Lang::Py && b.get(i + 1) == Some(&'/') => {
                while i < b.len() && b[i] != '\n' {
                    out.push(' ');
                    i += 1;
                }
                continue;
            }
            '/' if lang != Lang::Py && b.get(i + 1) == Some(&'*') => {
                out.push_str("  ");
                i += 2;
                while i < b.len() && !(b[i] == '*' && b.get(i + 1) == Some(&'/')) {
                    out.push(if b[i] == '\n' { '\n' } else { ' ' });
                    i += 1;
                }
                if i < b.len() {
                    out.push_str("  ");
                    i += 2;
                }
                continue;
            }
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

/// The byte index of the bracket that closes the one at `open` (which must be one of `([{`),
/// skipping strings.
pub(crate) fn balanced(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut esc = false;
    for (i, c) in s[open..].char_indices() {
        if let Some(q) = quote {
            if esc {
                esc = false;
            } else if c == '\\' && q != '`' {
                esc = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' | '`' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
    }
    None
}

/// `s` split at `sep` where no bracket is open.
pub(crate) fn split_top(s: &str, sep: char) -> Vec<&str> {
    let (mut out, mut depth, mut from) = (Vec::new(), 0i32, 0);
    let mut prev = ' ';
    for (i, c) in s.char_indices() {
        match c {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            // `=>` and `->` are not brackets.
            '>' if prev != '=' && prev != '-' => depth -= 1,
            c if c == sep && depth <= 0 => {
                out.push(&s[from..i]);
                from = i + c.len_utf8();
            }
            _ => {}
        }
        prev = c;
    }
    out.push(&s[from..]);
    out
}

const PRIMITIVES: [&str; 20] = [
    "string",
    "number",
    "boolean",
    "any",
    "unknown",
    "never",
    "void",
    "object",
    "null",
    "undefined",
    "bigint",
    "symbol",
    "int",
    "float",
    "str",
    "bool",
    "bytes",
    "dict",
    "Any",
    "error",
];

/// `Head<inner>` or `Head[inner]` as (head, inner).
fn generic(t: &str, round: char) -> Option<(&str, &str)> {
    let close = if round == '<' { '>' } else { ']' };
    let open = t.find(round)?;
    t.ends_with(close)
        .then(|| (t[..open].trim(), &t[open + 1..t.len() - 1]))
        .filter(|(h, _)| !h.is_empty())
}

/// The named type a type expression holds, and whether it is an array of it. `None` for anything
/// that is not one name: a primitive, a map, a union of two types, a generic of our own.
pub fn peel(lang: Lang, text: &str) -> Option<(String, bool)> {
    let mut t = text.trim().trim_matches(['"', '\'']).trim().to_owned();
    let mut many = false;
    for _ in 0..16 {
        t = t.trim().to_owned();
        if lang != Lang::Go {
            let parts = split_top(&t, '|');
            if parts.len() > 1 {
                let keep: Vec<&str> = parts
                    .iter()
                    .map(|p| p.trim())
                    .filter(|p| !matches!(*p, "null" | "undefined" | "None" | ""))
                    .collect();
                if keep.len() != 1 {
                    return None;
                }
                t = keep[0].to_owned();
                continue;
            }
        }
        if lang == Lang::Go {
            if let Some(r) = t.strip_prefix('*') {
                t = r.to_owned();
                continue;
            }
            if let Some(r) = t.strip_prefix("[]") {
                many = true;
                t = r.to_owned();
                continue;
            }
        }
        if lang == Lang::Ts && t.ends_with("[]") {
            many = true;
            t.truncate(t.len() - 2);
            continue;
        }
        let round = if lang == Lang::Ts { '<' } else { '[' };
        if lang != Lang::Go
            && let Some((head, inner)) = generic(&t, round)
        {
            let args = split_top(inner, ',');
            let first = args.first().map_or("", |a| a.trim()).to_owned();
            match (lang, last_segment(head)) {
                (Lang::Ts, "Promise" | "Readonly" | "Awaited")
                | (Lang::Py, "Optional" | "Annotated" | "Final" | "Required" | "NotRequired") => {
                    t = first;
                    continue;
                }
                (Lang::Ts, "Array" | "ReadonlyArray")
                | (Lang::Py, "list" | "List" | "Sequence" | "Iterable" | "Set" | "set") => {
                    many = true;
                    t = first;
                    continue;
                }
                (Lang::Py, "Union") => {
                    let keep: Vec<&str> = args
                        .iter()
                        .map(|p| p.trim())
                        .filter(|p| !matches!(*p, "None" | ""))
                        .collect();
                    if keep.len() != 1 {
                        return None;
                    }
                    t = keep[0].to_owned();
                    continue;
                }
                _ => return None,
            }
        }
        break;
    }
    let ok = !t.is_empty()
        && t.chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
        && t.chars().all(|c| is_ident(c) || c == '.');
    let name = last_segment(&t);
    (ok && !PRIMITIVES.contains(&name)).then(|| (name.to_owned(), many))
}

// ---- declarations ----

/// The declaration of `name` in `src`, when the file declares it once and as a shape this module
/// reads.
pub fn find_decl(lang: Lang, src: &str, name: &str) -> Option<Decl> {
    let src = blank_comments(lang, src);
    match lang {
        Lang::Ts => ts_decl(&src, name),
        Lang::Py => py_decl(&src, name),
        Lang::Go => go_decl(&src, name),
    }
}

fn decl_regex(pattern: &str, name: &str) -> Option<Regex> {
    Regex::new(&pattern.replace("NAME", &regex::escape(name))).ok()
}

/// The members of a TypeScript object body, split at `;`, `,` and the line ends that end one.
fn ts_members(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut depth, mut prev) = (0i32, ' ');
    let mut quote: Option<char> = None;
    let chars: Vec<char> = body.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if let Some(q) = quote {
            cur.push(c);
            if c == q && prev != '\\' {
                quote = None;
            }
            prev = c;
            continue;
        }
        match c {
            '"' | '\'' | '`' => {
                quote = Some(c);
                cur.push(c);
            }
            '(' | '[' | '{' | '<' => {
                depth += 1;
                cur.push(c);
            }
            ')' | ']' | '}' => {
                depth -= 1;
                cur.push(c);
            }
            '>' if prev != '=' => {
                depth -= 1;
                cur.push(c);
            }
            ';' | ',' if depth <= 0 => out.push(std::mem::take(&mut cur)),
            '\n' if depth <= 0 => {
                let t = cur.trim_end();
                let next = chars[i + 1..]
                    .iter()
                    .find(|c| !c.is_whitespace())
                    .copied()
                    .unwrap_or(';');
                let continues = t.is_empty()
                    || t.ends_with(['|', '&', ':', '?', '='])
                    || t.ends_with("=>")
                    || matches!(next, '|' | '&');
                if continues {
                    cur.push(' ');
                } else {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
        prev = c;
    }
    out.push(cur);
    out
}

fn ts_member(m: &str) -> Option<Field> {
    let mut s = m.trim();
    loop {
        let before = s;
        for kw in ["readonly ", "public ", "declare ", "override "] {
            if let Some(r) = s.strip_prefix(kw) {
                s = r.trim_start();
            }
        }
        if s == before {
            break;
        }
    }
    for kw in [
        "private ",
        "protected ",
        "static ",
        "abstract ",
        "get ",
        "set ",
        "async ",
        "constructor",
    ] {
        if s.starts_with(kw) {
            return None;
        }
    }
    if s.is_empty() || s.starts_with(['[', '(', '<', '#']) {
        return None;
    }
    let (name, rest) = if let Some(q) = s.strip_prefix(['"', '\'']) {
        let quote = s.chars().next()?;
        let end = q.find(quote)?;
        (q[..end].to_owned(), &q[end + 1..])
    } else {
        let n = take_ident(s).split('.').next().unwrap_or("");
        if n.is_empty() {
            return None;
        }
        (n.to_owned(), &s[n.len()..])
    };
    let rest = rest.trim_start();
    let rest = rest.strip_prefix(['?', '!']).unwrap_or(rest).trim_start();
    let ty = rest.strip_prefix(':')?;
    let ty = split_top(ty, '=')[0].trim();
    Some(Field {
        name,
        ty: peel(Lang::Ts, ty).map(|t| t.0),
    })
}

fn ts_parents(header: &str, first_only: bool) -> Vec<String> {
    let Some(i) = header.find("extends") else {
        return Vec::new();
    };
    let rest = &header[i + "extends".len()..];
    let rest = rest.split("implements").next().unwrap_or(rest);
    let names = split_top(rest, ',')
        .into_iter()
        .map(|p| p.split('<').next().unwrap_or("").trim())
        .filter(|p| !p.is_empty())
        .map(|p| last_segment(p).to_owned());
    if first_only {
        names.take(1).collect()
    } else {
        names.collect()
    }
}

fn ts_decl(src: &str, name: &str) -> Option<Decl> {
    let re = decl_regex(
        r"(?m)^[ \t]*(?:export\s+)?(?:default\s+)?(?:declare\s+)?(?:abstract\s+)?(interface|class|type)\s+NAME\b",
        name,
    )?;
    let mut all = re.captures_iter(src);
    let m = all.next()?;
    // Declared twice (an interface merged with another, an overload of the name): not read.
    if all.next().is_some() {
        return None;
    }
    let kind = m.get(1)?.as_str();
    let rest = &src[m.get(0)?.end()..];
    if rest.trim_start().starts_with('<') {
        return None;
    }
    let mut decl = Decl::default();
    if kind == "type" {
        let mut s = rest.trim_start().strip_prefix('=')?.trim_start();
        loop {
            if s.starts_with('{') {
                let end = balanced(s, 0)?;
                decl.fields
                    .extend(ts_members(&s[1..end]).iter().filter_map(|m| ts_member(m)));
                s = s[end + 1..].trim_start();
            } else {
                let id = take_ident(s);
                if id.is_empty() {
                    return None;
                }
                decl.parents.push(last_segment(id).to_owned());
                s = s[id.len()..].trim_start();
                if s.starts_with('<') {
                    return None;
                }
            }
            match s.strip_prefix('&') {
                Some(n) => s = n.trim_start(),
                None => break,
            }
        }
        if s.starts_with('|') {
            return None;
        }
        return Some(decl);
    }
    let open = rest.find('{')?;
    decl.parents = ts_parents(&rest[..open], kind == "class");
    let end = balanced(rest, open)?;
    decl.fields = ts_members(&rest[open + 1..end])
        .iter()
        .filter_map(|m| ts_member(m))
        .collect();
    Some(decl)
}

const PY_BASES: [&str; 14] = [
    "BaseModel",
    "object",
    "ABC",
    "TypedDict",
    "NamedTuple",
    "SQLModel",
    "BaseSettings",
    "Enum",
    "StrEnum",
    "IntEnum",
    "str",
    "int",
    "dict",
    "RootModel",
];

fn py_decl(src: &str, name: &str) -> Option<Decl> {
    let re = decl_regex(r"(?m)^class\s+NAME\s*(?:\(([^)]*)\))?\s*:", name)?;
    let mut all = re.captures_iter(src);
    let m = all.next()?;
    if all.next().is_some() {
        return None;
    }
    let mut decl = Decl::default();
    for arg in split_top(m.get(1).map_or("", |g| g.as_str()), ',') {
        let arg = arg.trim();
        if arg.is_empty() || arg.contains('=') {
            continue;
        }
        if arg.contains('[') {
            // `Generic[T]` and friends: a shape that is not ours.
            return None;
        }
        let base = last_segment(arg);
        if !PY_BASES.contains(&base) {
            decl.parents.push(base.to_owned());
        }
    }
    let body = &src[m.get(0)?.end()..];
    let field = Regex::new(r"^([A-Za-z_]\w*)\s*:\s*(.+)$").ok()?;
    let mut indent: Option<usize> = None;
    let mut lines = body.lines();
    // The rest of the class line is the first body line (`class A: x: int`): not read.
    lines.next();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let n = line.len() - line.trim_start().len();
        match indent {
            None if n == 0 => break,
            None => indent = Some(n),
            Some(i) if n < i => break,
            _ => {}
        }
        if Some(n) != indent {
            continue;
        }
        let Some(c) = field.captures(line.trim()) else {
            continue;
        };
        let fname = &c[1];
        if fname.starts_with('_') || fname == "model_config" {
            continue;
        }
        let rest = &c[2];
        let parts = split_top(rest, '=');
        let ann = parts[0].trim();
        if ann.starts_with("ClassVar") {
            continue;
        }
        let default = parts.get(1..).map(|p| p.join("=")).unwrap_or_default();
        let wire = ["alias", "serialization_alias"]
            .iter()
            .find_map(|k| {
                Regex::new(&format!(r#"\b{k}\s*=\s*["']([^"']+)["']"#))
                    .ok()?
                    .captures(&default)
                    .map(|c| c[1].to_owned())
            })
            .unwrap_or_else(|| fname.to_owned());
        decl.fields.push(Field {
            name: wire,
            ty: peel(Lang::Py, ann).map(|t| t.0),
        });
    }
    Some(decl)
}

fn go_decl(src: &str, name: &str) -> Option<Decl> {
    let re = decl_regex(r"(?m)^type\s+NAME\s+struct\s*\{", name)?;
    let mut all = re.find_iter(src);
    let m = all.next()?;
    if all.next().is_some() {
        return None;
    }
    let open = m.end() - 1;
    let end = balanced(src, open)?;
    let body = &src[open + 1..end];
    let tag = Regex::new(r"`([^`]*)`").ok()?;
    let json = Regex::new(r#"json:"([^"]*)""#).ok()?;
    let named =
        Regex::new(r"^([A-Za-z_]\w*(?:\s*,\s*[A-Za-z_]\w*)*)\s+(\S[^`]*?)\s*(?:`[^`]*`)?\s*$")
            .ok()?;
    let embedded = Regex::new(r"^\*?([A-Za-z_][\w.]*)$").ok()?;
    let mut decl = Decl::default();
    let mut depth = 0i32;
    for raw in body.lines() {
        let plain = tag.replace_all(raw, "");
        let line = raw.trim();
        let here = depth;
        depth += plain.matches('{').count() as i32 - plain.matches('}').count() as i32;
        if here != 0 || line.is_empty() || line.starts_with('}') {
            continue;
        }
        let tag_name = json.captures(line).map(|c| c[1].to_owned());
        let (wire_opt, skip) = match tag_name.as_deref() {
            Some("-") => (None, true),
            Some(t) => {
                let n = t.split(',').next().unwrap_or("");
                ((!n.is_empty()).then(|| n.to_owned()), false)
            }
            None => (None, false),
        };
        if skip {
            continue;
        }
        let head = line.split('`').next().unwrap_or("").trim();
        if !head.contains(char::is_whitespace)
            && let Some(c) = embedded.captures(head)
        {
            // An embedded struct's fields are the struct's own (unless a tag names it).
            if wire_opt.is_none() {
                decl.parents.push(last_segment(&c[1]).to_owned());
            }
            continue;
        }
        let Some(c) = named.captures(line) else {
            continue;
        };
        // An anonymous struct carries its tag on its closing line: not read.
        if c[2].starts_with("struct") || c[2].starts_with("interface") {
            return None;
        }
        let ty = peel(Lang::Go, &c[2]).map(|t| t.0);
        for n in c[1].split(',').map(str::trim) {
            if !n.chars().next().is_some_and(char::is_uppercase) {
                continue;
            }
            decl.fields.push(Field {
                name: wire_opt.clone().unwrap_or_else(|| n.to_owned()),
                ty: ty.clone(),
            });
        }
    }
    Some(decl)
}

// ---- response types of handlers ----

/// Removes the decorators (`@Get(':id')`) a TypeScript declaration starts with.
pub(crate) fn strip_decorators(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        let Some(r) = s.strip_prefix('@') else {
            return s;
        };
        let id = take_ident(r);
        let mut rest = &r[id.len()..];
        if rest.starts_with('(')
            && let Some(end) = balanced(rest, 0)
        {
            rest = &rest[end + 1..];
        }
        s = rest;
    }
}

/// The text from a function's parameter list's close to its body: the result type's text.
fn ts_result(header: &str) -> Option<&str> {
    let open = header.find('(')?;
    let close = balanced(header, open)?;
    let rest = header[close + 1..].trim_start().strip_prefix(':')?;
    let (mut depth, mut prev) = (0i32, ' ');
    for (i, c) in rest.char_indices() {
        match c {
            '(' | '[' | '<' => depth += 1,
            ')' | ']' => depth -= 1,
            '>' if prev != '=' => depth -= 1,
            '{' | ';' if depth <= 0 => return Some(&rest[..i]),
            '=' if depth <= 0 => return Some(&rest[..i]),
            _ => {}
        }
        prev = c;
    }
    Some(rest)
}

/// The type a TypeScript function declares as its response: its return type, or the `T` of a
/// `Response<T>` parameter.
pub fn ts_response(header: &str) -> Option<(String, bool)> {
    let h = strip_decorators(&blank_comments(Lang::Ts, header)).to_owned();
    if let Some(r) = ts_result(&h).and_then(|r| peel(Lang::Ts, r)) {
        return Some(r);
    }
    response_param(&h)
}

/// The `T` of a `Response<T>` in an Express handler's parameters.
pub fn response_param(text: &str) -> Option<(String, bool)> {
    let re = Regex::new(r"\bResponse\s*<").ok()?;
    let m = re.find(text)?;
    let open = m.end() - 1;
    let mut depth = 0i32;
    let mut end = None;
    for (i, c) in text[open..].char_indices() {
        match c {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(open + i);
                    break;
                }
            }
            _ => {}
        }
    }
    let inner = &text[open + 1..end?];
    peel(Lang::Ts, split_top(inner, ',')[0])
}

/// The type a Python function declares: `response_model=` of its decorators, else its `->`.
pub fn py_response(header: &str) -> Option<(String, bool)> {
    let h = blank_comments(Lang::Py, header);
    if let Some(c) = Regex::new(r"response_model\s*=\s*([A-Za-z_][\w.]*(?:\[[^\]\n]*\])?)")
        .ok()?
        .captures(&h)
        && let Some(r) = peel(Lang::Py, &c[1])
    {
        return Some(r);
    }
    let def = Regex::new(r"(?m)^[ \t]*(?:async\s+)?def\s+\w+\s*\(")
        .ok()?
        .find(&h)?;
    let open = def.end() - 1;
    let close = balanced(&h, open)?;
    let rest = h[close + 1..].trim_start().strip_prefix("->")?;
    let end = split_top(rest, ':')[0];
    peel(Lang::Py, end)
}

/// The type a Go function declares as its first non-`error` result.
pub fn go_response(header: &str) -> Option<(String, bool)> {
    let h = blank_comments(Lang::Go, header);
    let mut s = h.trim_start().strip_prefix("func")?.trim_start();
    if s.starts_with('(') {
        let end = balanced(s, 0)?;
        s = s[end + 1..].trim_start();
    }
    let name = take_ident(s);
    s = s[name.len()..].trim_start();
    if s.starts_with('[') {
        let end = balanced(s, 0)?;
        s = s[end + 1..].trim_start();
    }
    let close = balanced(s, 0)?;
    let rest = s[close + 1..].trim_start();
    let rest = rest.split('{').next().unwrap_or(rest).trim();
    if rest.is_empty() {
        return None;
    }
    let results: Vec<&str> = if rest.starts_with('(') {
        let end = balanced(rest, 0)?;
        split_top(&rest[1..end], ',')
    } else {
        vec![rest]
    };
    results
        .iter()
        .map(|r| {
            let r = r.trim();
            // `order *Order` is a named result.
            match r.split_once(char::is_whitespace) {
                Some((_, ty)) if !r.starts_with(['*', '[']) => ty.trim(),
                _ => r,
            }
        })
        .find(|t| *t != "error")
        .and_then(|t| peel(Lang::Go, t))
}

/// The one struct a Go handler body encodes as JSON, when it names exactly one.
pub fn go_encoded(body: &str) -> Option<(String, bool)> {
    let re = Regex::new(
        r"\b(?:JSON|IndentedJSON|Encode|WriteJSON)\(\s*(?:[^()\n]*?,\s*)*&?(\[\])?([A-Z][A-Za-z0-9_]*)\s*\{",
    )
    .ok()?;
    let found: BTreeSet<(String, bool)> = re
        .captures_iter(body)
        .map(|c| (c[2].to_owned(), c.get(1).is_some()))
        .collect();
    (found.len() == 1)
        .then(|| found.into_iter().next())
        .flatten()
}

// ---- comparison ----

/// How a handler's type differs from the spec's schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// The handler has a field the spec's schema doesn't.
    Extra,
    /// The spec requires a field the handler's type doesn't have.
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// The spec schema the field belongs to.
    pub schema: String,
    /// The field, dotted from the response schema when nested.
    pub field: String,
    pub kind: Kind,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// The depth bound or the step bound cut a walk short.
    pub truncated: bool,
    /// The types looked up.
    pub steps: usize,
}

/// A type's declaration, where it is declared: the file key the declaration was found in, and it.
pub type Found<K> = (K, Decl);

struct Walk<'a, K> {
    spec: &'a dyn Fn(&str) -> Option<Vec<SchemaField>>,
    types: &'a mut dyn FnMut(&K, &str) -> Option<Found<K>>,
    out: Report,
    seen: BTreeSet<(String, String, Kind)>,
}

struct Flat<K> {
    fields: BTreeMap<String, (Option<String>, K)>,
    /// Every parent was read.
    complete: bool,
}

/// The schema a spec field type names: `ref:Item` or `array<ref:Item>`.
fn spec_ref(ty: &str) -> Option<&str> {
    let t = ty
        .strip_prefix("array<")
        .map_or(ty, |t| t.trim_end_matches('>'));
    let n = t.strip_prefix("ref:")?;
    let end = n
        .find(|c: char| !(is_ident(c) || c == '.' || c == '-'))
        .unwrap_or(n.len());
    (end > 0).then(|| &n[..end])
}

impl<K: Clone> Walk<'_, K> {
    fn flatten(&mut self, file: &K, name: &str, depth: usize) -> Option<Flat<K>> {
        if depth >= MAX_DEPTH {
            self.out.truncated = true;
            return None;
        }
        if self.out.steps >= MAX_STEPS {
            self.out.truncated = true;
            return None;
        }
        self.out.steps += 1;
        let (at, decl) = (self.types)(file, name)?;
        let mut flat = Flat {
            fields: BTreeMap::new(),
            complete: true,
        };
        for p in &decl.parents {
            match self.flatten(&at, p, depth + 1) {
                Some(parent) => {
                    flat.complete &= parent.complete;
                    flat.fields.extend(parent.fields);
                }
                None => flat.complete = false,
            }
        }
        for f in decl.fields {
            flat.fields.insert(f.name, (f.ty, at.clone()));
        }
        Some(flat)
    }

    fn walk(&mut self, file: &K, ty: &str, schema: &str, path: &str, depth: usize) {
        if depth >= MAX_DEPTH {
            self.out.truncated = true;
            return;
        }
        let Some(fields) = (self.spec)(schema).filter(|f| !f.is_empty()) else {
            return;
        };
        let Some(flat) = self.flatten(file, ty, depth) else {
            return;
        };
        let note = |w: &mut Self, name: &str, kind| {
            // The shallowest finding of a name stands for the deeper ones.
            if w.seen.insert((schema.to_owned(), name.to_owned(), kind)) {
                w.out.findings.push(Finding {
                    schema: schema.to_owned(),
                    field: format!("{path}{name}"),
                    kind,
                });
            }
        };
        let spec: BTreeMap<&str, &SchemaField> =
            fields.iter().map(|f| (f.name.as_str(), f)).collect();
        for name in flat
            .fields
            .keys()
            .filter(|n| !spec.contains_key(n.as_str()))
        {
            note(self, name, Kind::Extra);
        }
        if flat.complete {
            for f in fields.iter().filter(|f| f.required) {
                if !flat.fields.contains_key(&f.name) {
                    note(self, &f.name, Kind::Missing);
                }
            }
        }
        for f in &fields {
            let (Some(next), Some((Some(held), at))) = (spec_ref(&f.ty), flat.fields.get(&f.name))
            else {
                continue;
            };
            let (next, held, at) = (next.to_owned(), held.clone(), at.clone());
            self.walk(&at, &held, &next, &format!("{path}{}.", f.name), depth + 1);
        }
    }
}

/// Compares the type `ty` (found from `file`) with the spec schema `schema`. `spec` gives a schema's
/// fields by name; `types` finds a type's declaration from a file, returning the file it was found
/// in. A type neither can say is left out.
pub fn compare<K: Clone>(
    spec: &dyn Fn(&str) -> Option<Vec<SchemaField>>,
    types: &mut dyn FnMut(&K, &str) -> Option<Found<K>>,
    file: &K,
    ty: &str,
    schema: &str,
) -> Report {
    let mut w = Walk {
        spec,
        types,
        out: Report::default(),
        seen: BTreeSet::new(),
    };
    w.walk(file, ty, schema, "", 0);
    w.out.findings.truncate(MAX_FINDINGS);
    w.out
}

// ---- readers of a response ----

/// The fields of `fields` that code in `window` reads off the response of the call on line
/// `call` (0-based in the window). Returns (line in the window, field) pairs.
///
/// The response is what the call's line assigns, `await`ed or not, what `.json()` of it gives, and
/// `.data` of either (axios); a field is read by `.field`, `["field"]`, `.get("field")` and by a
/// destructuring. In Go a field is matched ignoring case and underscores (`order_id` is `OrderID`).
pub fn reads(lang: Lang, window: &[&str], call: usize, fields: &[String]) -> Vec<(usize, String)> {
    let mut found: BTreeSet<(usize, String)> = BTreeSet::new();
    let norm = |s: &str| s.to_lowercase().replace('_', "");
    let wanted = |name: &str| -> Option<String> {
        fields
            .iter()
            .find(|f| {
                if lang == Lang::Go {
                    norm(f) == norm(name)
                } else {
                    f.as_str() == name
                }
            })
            .cloned()
    };
    let seed = |line: &str| -> Option<String> {
        let re = match lang {
            Lang::Ts => r"(?:\b(?:const|let|var)\s+)?([A-Za-z_$][\w$]*)\s*(?::[^=;]+?)?=[^=>]",
            Lang::Py => r"^\s*([A-Za-z_]\w*)\s*(?::[^=]+)?=[^=]",
            Lang::Go => r"^\s*(?:var\s+)?([A-Za-z_]\w*)\s*(?:,\s*[A-Za-z_]\w*)?\s*:?=[^=]",
        };
        Regex::new(re).ok()?.captures(line).map(|c| c[1].to_owned())
    };
    let mut vars: BTreeSet<String> = BTreeSet::new();
    let lo = call.saturating_sub(1);
    let destructure_seed = Regex::new(r"\{([^}]*)\}\s*=\s*(?:await\s+)?").ok();
    let decode = Regex::new(r"Decode\(\s*&\s*([A-Za-z_]\w*)").ok();
    for i in (lo..=call.min(window.len().saturating_sub(1))).rev() {
        let line = window[i];
        if lang == Lang::Ts
            && let Some(c) = destructure_seed.as_ref().and_then(|r| r.captures(line))
        {
            for part in c[1].split(',') {
                let key = part.split(':').next().unwrap_or("").trim();
                if key == "data" {
                    vars.insert(part.rsplit(':').next().unwrap_or("data").trim().to_owned());
                } else if let Some(f) = wanted(key) {
                    found.insert((i, f));
                }
            }
            break;
        }
        if let Some(v) = seed(line) {
            vars.insert(v);
            break;
        }
    }
    // Inline reads on the call's own line: `(await call()).field`, `call().json()["field"]`.
    if let Some(line) = window.get(call) {
        let inline = [
            r"\)\s*\)\s*\??\.([A-Za-z_$][\w$]*)",
            r#"\.json\(\)\s*\[\s*["']([^"']+)["']"#,
            r#"\.json\(\)\s*\.get\(\s*["']([^"']+)["']"#,
        ];
        for re in inline {
            for c in Regex::new(re).into_iter().flat_map(|r| {
                r.captures_iter(line)
                    .map(|c| c[1].to_owned())
                    .collect::<Vec<_>>()
            }) {
                if let Some(f) = wanted(&c) {
                    found.insert((call, f));
                }
            }
        }
    }
    // What `.json()`, `.data` and plain copies of a response name.
    for _ in 0..4 {
        for line in window.iter().skip(lo) {
            for v in vars.clone() {
                let e = regex::escape(&v);
                let re = format!(
                    r"([A-Za-z_$][\w$]*)\s*(?::[^=;]+?)?=\s*(?:await\s+)?\(?\s*(?:await\s+)?{e}(?:\.json\(\)|\.data)?\s*\)?\s*;?\s*$"
                );
                if let Some(c) = Regex::new(&re).ok().and_then(|r| r.captures(line)) {
                    vars.insert(c[1].to_owned());
                }
            }
        }
        if lang == Lang::Go {
            for line in window.iter().skip(lo) {
                if let Some(c) = decode.as_ref().and_then(|r| r.captures(line)) {
                    vars.insert(c[1].to_owned());
                }
            }
        }
    }
    for v in &vars {
        let e = regex::escape(v);
        let exprs = [e.clone(), format!(r"{e}\.json\(\)")];
        for ex in exprs {
            let access = Regex::new(&format!(
                r#"(?:^|[^\w$.]){ex}(?:\.data)?(?:\??\.\s*([A-Za-z_$][\w$]*)(\s*\()?|\[\s*["']([^"']+)["']\s*\]|\.get\(\s*["']([^"']+)["'])"#
            ));
            let destructure = Regex::new(&format!(
                r"\{{([^}}]*)\}}\s*=\s*(?:await\s+)?{ex}(?:\.data)?\b"
            ));
            for (i, line) in window.iter().enumerate().skip(call) {
                if let Ok(re) = &access {
                    for c in re.captures_iter(line) {
                        if c.get(2).is_some() {
                            continue;
                        }
                        let name = c
                            .get(1)
                            .or_else(|| c.get(3))
                            .or_else(|| c.get(4))
                            .map_or("", |m| m.as_str());
                        if let Some(f) = wanted(name) {
                            found.insert((i, f));
                        }
                    }
                }
                if let Ok(re) = &destructure
                    && let Some(c) = re.captures(line)
                {
                    for part in c[1].split(',') {
                        if let Some(f) = wanted(part.split(':').next().unwrap_or("").trim()) {
                            found.insert((i, f));
                        }
                    }
                }
            }
        }
    }
    found.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(d: &Decl) -> Vec<&str> {
        d.fields.iter().map(|f| f.name.as_str()).collect()
    }

    #[test]
    fn typescript_declarations() {
        let src = r#"
// a comment
export interface Order extends Base, Audited<X> {
  id: string;
  readonly status?: "a" | "b";
  items: Item[];
  "x-total": number,
  note: string | null // trailing
  private secret: string;
  total(): number;
  [key: string]: unknown;
}
export type Item = Base & { sku: string; qty: number }
class Klass extends Parent implements Other { name: string = "x"; static count = 1; }
export type Union = A | B;
"#;
        let o = find_decl(Lang::Ts, src, "Order").unwrap();
        assert_eq!(names(&o), ["id", "status", "items", "x-total", "note"]);
        assert_eq!(o.parents, ["Base", "Audited"]);
        assert_eq!(o.fields[2].ty.as_deref(), Some("Item"));
        let i = find_decl(Lang::Ts, src, "Item").unwrap();
        assert_eq!(
            (names(&i), i.parents.as_slice()),
            (vec!["sku", "qty"], &["Base".to_owned()][..])
        );
        let k = find_decl(Lang::Ts, src, "Klass").unwrap();
        assert_eq!(names(&k), ["name"]);
        assert_eq!(k.parents, ["Parent"]);
        assert!(find_decl(Lang::Ts, src, "Union").is_none());
        assert!(find_decl(Lang::Ts, src, "Missing").is_none());
    }

    #[test]
    fn typescript_responses() {
        let r = |h| ts_response(h);
        assert_eq!(
            r("async function get(id: string): Promise<Order> {"),
            Some(("Order".into(), false))
        );
        assert_eq!(
            r("@Get(':id')\n  findAll(): Order[] {"),
            Some(("Order".into(), true))
        );
        assert_eq!(
            r("(req: Request, res: Response<Order, Locals>) => {"),
            Some(("Order".into(), false))
        );
        assert_eq!(r("function f(a: A): void {"), None);
        assert_eq!(
            r("const f = (a: A): Promise<Array<Order>> => {"),
            Some(("Order".into(), true))
        );
        assert_eq!(r("function f(): string | number {"), None);
    }

    #[test]
    fn python_declarations_and_responses() {
        let src = "class Base(BaseModel):\n    id: str\n\nclass Order(Base):\n    # a note\n    status: Optional[str] = None\n    total_cents: int = Field(..., alias=\"total\")\n    items: list[Item] = []\n    _private: int = 1\n    def method(self):\n        return 1\n\nclass Other:\n    x: int\n";
        let o = find_decl(Lang::Py, src, "Order").unwrap();
        assert_eq!(names(&o), ["status", "total", "items"]);
        assert_eq!(o.parents, ["Base"]);
        assert_eq!(o.fields[2].ty.as_deref(), Some("Item"));
        assert_eq!(names(&find_decl(Lang::Py, src, "Base").unwrap()), ["id"]);
        assert_eq!(names(&find_decl(Lang::Py, src, "Other").unwrap()), ["x"]);
        assert_eq!(
            py_response("@app.get(\"/o/{id}\", response_model=Order)\nasync def get(id: str):"),
            Some(("Order".into(), false))
        );
        assert_eq!(
            py_response("@app.get(\"/o\")\ndef lst() -> List[Order]:"),
            Some(("Order".into(), true))
        );
        assert_eq!(py_response("def f(a: int):"), None);
    }

    #[test]
    fn go_declarations_and_responses() {
        let src = "package orders\n\ntype Base struct {\n\tID string `json:\"id\"`\n}\n\ntype Order struct {\n\tBase\n\tStatus string `json:\"status,omitempty\"`\n\tItems []Item `json:\"items\"`\n\tSecret string `json:\"-\"`\n\tNote string\n\tinternal int\n}\n\ntype Inline struct {\n\tMeta struct {\n\t\tA int\n\t} `json:\"meta\"`\n}\n";
        let o = find_decl(Lang::Go, src, "Order").unwrap();
        assert_eq!(names(&o), ["status", "items", "Note"]);
        assert!(find_decl(Lang::Go, src, "Inline").is_none());
        assert_eq!(o.parents, ["Base"]);
        assert_eq!(names(&find_decl(Lang::Go, src, "Base").unwrap()), ["id"]);
        assert_eq!(
            go_response("func (h *H) Get(ctx context.Context, id string) (*Order, error) {"),
            Some(("Order".into(), false))
        );
        assert_eq!(
            go_response("func List() ([]Order, error) {"),
            Some(("Order".into(), true))
        );
        assert_eq!(
            go_response("func Handle(w http.ResponseWriter, r *http.Request) {"),
            None
        );
        assert_eq!(
            go_encoded("c.JSON(http.StatusOK, Order{ID: 1})"),
            Some(("Order".into(), false))
        );
        assert_eq!(
            go_encoded("json.NewEncoder(w).Encode(&[]Order{})"),
            Some(("Order".into(), true))
        );
        assert_eq!(go_encoded("c.JSON(200, A{}); c.JSON(200, B{})"), None);
    }

    fn sf(name: &str, ty: &str, required: bool) -> SchemaField {
        SchemaField {
            name: name.into(),
            ty: ty.into(),
            required,
        }
    }

    fn decls(src: &'static str) -> impl FnMut(&(), &str) -> Option<Found<()>> {
        move |_, name| find_decl(Lang::Ts, src, name).map(|d| ((), d))
    }

    #[test]
    fn extra_and_missing_fields_are_found_and_nested_ones_dotted() {
        let spec = |n: &str| match n {
            "Order" => Some(vec![
                sf("id", "string", true),
                sf("lines", "array<ref:Line>", false),
                sf("paid", "boolean", true),
            ]),
            "Line" => Some(vec![sf("sku", "string", true)]),
            _ => None,
        };
        let src = "interface Order { id: string; status: string; lines: Line[] }\ninterface Line { sku: string; price: number }";
        let r = compare(&spec, &mut decls(src), &(), "Order", "Order");
        let got: Vec<_> = r
            .findings
            .iter()
            .map(|f| (f.schema.as_str(), f.field.as_str(), f.kind))
            .collect();
        assert_eq!(
            got,
            [
                ("Order", "status", Kind::Extra),
                ("Order", "paid", Kind::Missing),
                ("Line", "lines.price", Kind::Extra)
            ]
        );
        assert!(!r.truncated);
    }

    #[test]
    fn an_unreadable_parent_hides_what_is_missing_but_not_what_is_extra() {
        let spec = |n: &str| (n == "Order").then(|| vec![sf("id", "string", true)]);
        let src = "interface Order extends Gone { extra: string }";
        let r = compare(&spec, &mut decls(src), &(), "Order", "Order");
        assert_eq!(r.findings.len(), 1);
        assert_eq!(r.findings[0].kind, Kind::Extra);
    }

    #[test]
    fn a_recursive_type_stops_at_the_depth_bound() {
        let spec = |n: &str| {
            (n == "Node").then(|| {
                vec![
                    sf("children", "array<ref:Node>", false),
                    sf("id", "string", true),
                ]
            })
        };
        let src = "interface Node { id: string; secret: string; children: Node[] }";
        let r = compare(&spec, &mut decls(src), &(), "Node", "Node");
        assert!(r.truncated);
        // One look at the type per level, never more than the bound.
        assert_eq!(r.steps, MAX_DEPTH);
        // The same name at every level is one finding, the shallowest.
        assert_eq!(r.findings.len(), 1);
        assert_eq!(r.findings[0].field, "secret");
        // A parent that is its own parent ends too.
        let src = "interface A extends A { x: string }";
        let spec = |n: &str| (n == "A").then(|| vec![sf("y", "string", false)]);
        let r = compare(&spec, &mut decls(src), &(), "A", "A");
        assert!(r.truncated && r.steps <= MAX_DEPTH + 1);
    }

    #[test]
    fn a_type_that_cannot_be_read_reports_nothing() {
        let spec = |_: &str| Some(vec![sf("id", "string", true)]);
        let mut none = |_: &(), _: &str| None;
        let r = compare(&spec, &mut none, &(), "Order", "Order");
        assert_eq!(
            r,
            Report {
                findings: vec![],
                truncated: false,
                steps: 1
            }
        );
        let src = "type Order<T> = { id: T }";
        assert!(
            compare(&spec, &mut decls(src), &(), "Order", "Order")
                .findings
                .is_empty()
        );
    }

    #[test]
    fn readers_follow_the_response_of_the_call() {
        let f = vec!["status".to_owned()];
        let ts = [
            "async function show(id: string) {",
            "  const res = await client.getOrder(id);",
            "  const data = await res.json();",
            "  return data.status + res.headers.get(\"x\");",
            "}",
        ];
        assert_eq!(reads(Lang::Ts, &ts, 1, &f), [(3, "status".to_owned())]);
        let ts = ["  const { status, id } = await api.getOrder(id);"];
        assert_eq!(reads(Lang::Ts, &ts, 0, &f), [(0, "status".to_owned())]);
        let ts = ["  return (await api.getOrder(id)).status;"];
        assert_eq!(reads(Lang::Ts, &ts, 0, &f), [(0, "status".to_owned())]);
        let ts = [
            "  const o = await api.getOrder(id);",
            "  return o.id + o.statusText + o.status();",
        ];
        assert!(reads(Lang::Ts, &ts, 0, &f).is_empty());
        let py = [
            "def show(id):",
            "    r = requests.get(url)",
            "    body = r.json()",
            "    return body[\"status\"], r.json().get(\"id\")",
        ];
        assert_eq!(reads(Lang::Py, &py, 1, &f), [(3, "status".to_owned())]);
        let go = [
            "\torder, err := client.GetOrder(id)",
            "\tfmt.Println(order.Status)",
        ];
        assert_eq!(reads(Lang::Go, &go, 0, &f), [(1, "status".to_owned())]);
    }
}
