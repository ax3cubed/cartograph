//! `cargo xtask docs [--check]` (HD-15): writes the generated reference pages of the site, each
//! from what the binary itself says, so a page can't drift from the code:
//!
//! - `site/cli.html`, the command reference, from `--help`. It starts at `cartograph --help`, reads
//!   the `Commands:` list and follows each command down.
//! - `site/config.html`, the configuration reference, from the JSON Schemas `cartograph schema`
//!   prints for each file Cartograph reads (`manifest`, `overrides`, `config`, `providers`).
//! - `site/mcp.html`, the MCP tool reference, from the server's own `tools/list` and
//!   `resources/list`, asked over stdio of `cartograph mcp` in an empty data folder.
//! - `site/adapters.html`, the adapter reference: the guide bundled in the binary
//!   (`cartograph adapters guide`), the `adapter.toml` schema (`cartograph schema adapter`), and
//!   the fact line from `crates/cartograph-facts/fact.schema.json` (generated from the fact types,
//!   and checked by that crate's tests).
//!
//! `--check` writes nothing and fails when a file on disk differs. CI instead regenerates and runs
//! `git diff --exit-code site/`, which shows the difference in the log.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use serde_json::{Map, Value, json};

/// Every generated page, in the order of the site's navigation.
const PAGES: [&str; 4] = [
    "site/cli.html",
    "site/config.html",
    "site/mcp.html",
    "site/adapters.html",
];

pub fn run(args: Vec<String>) -> ExitCode {
    let check = match args.as_slice() {
        [] => false,
        [a] if a == "--check" => true,
        _ => {
            eprintln!("usage: cargo xtask docs [--check]");
            return ExitCode::from(2);
        }
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut failed = false;
    for page in PAGES {
        let html = match render(&root, page) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("xtask docs: {page}: {e}");
                return ExitCode::FAILURE;
            }
        };
        let file: PathBuf = root.join(page);
        if check {
            if std::fs::read_to_string(&file).ok().as_deref() != Some(html.as_str()) {
                eprintln!("{page} is out of date; run `cargo xtask docs` and commit it");
                failed = true;
            }
            continue;
        }
        if let Err(e) = std::fs::write(&file, html) {
            eprintln!("xtask docs: can't write {page}: {e}");
            return ExitCode::FAILURE;
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn render(root: &Path, page: &str) -> Result<String, String> {
    match page {
        "site/cli.html" => cli_page(root),
        "site/config.html" => config_page(root),
        "site/mcp.html" => mcp_page(root),
        "site/adapters.html" => adapters_page(root),
        _ => Err("no such page".into()),
    }
}

/// `cargo run -p cartograph-cli -- args`, with no colour and no terminal, in `dir` with
/// `CARTOGRAPH_HOME` set to it, so nothing on this machine leaks into a page.
fn cartograph(root: &Path, args: &[&str]) -> Result<String, String> {
    let home = scratch()?;
    let out = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .current_dir(root)
        .args(["run", "--quiet", "--package", "cartograph-cli", "--"])
        .args(args)
        .env("NO_COLOR", "1")
        .env("CARTOGRAPH_HOME", &home)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("can't run cargo: {e}"))?;
    let _ = std::fs::remove_dir_all(&home);
    if !out.status.success() {
        return Err(format!(
            "`cartograph {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_owned())
}

/// An empty folder of our own under the system's temp folder.
fn scratch() -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let d = std::env::temp_dir().join(format!(
        "cartograph-docs-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).map_err(|e| format!("{d:?}: {e}"))?;
    Ok(d)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Doc-comment text as one paragraph: the line breaks rustdoc keeps become spaces, a rustdoc link
/// such as `[MAX_EVIDENCE]` loses its brackets, and `code` spans become `<code>`.
fn prose(s: &str) -> String {
    let mut joined = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut from = 0;
    while let Some(a) = joined[from..].find('[').map(|a| a + from) {
        let Some(b) = joined[a..].find(']').map(|b| b + a) else {
            break;
        };
        let inner = &joined[a + 1..b];
        let link = !inner.is_empty()
            && inner
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '`'))
            && !joined[b + 1..].starts_with('(');
        if link {
            joined = format!("{}{}{}", &joined[..a], inner, &joined[b + 1..]);
            from = b - 1;
        } else {
            from = a + 1;
        }
    }
    let mut out = String::new();
    for (i, part) in esc(&joined).split('`').enumerate() {
        if i % 2 == 1 {
            out.push_str(&format!("<code>{part}</code>"));
        } else {
            out.push_str(part);
        }
    }
    out
}

/// The page around `body`: the shared header with the site's navigation.
fn shell(
    page: &str,
    title: &str,
    meta: &str,
    h1: &str,
    lede: &str,
    toc: &[(String, String)],
    body: &str,
) -> String {
    let nav = [
        ("get-started.html", "Get started"),
        ("cli.html", "Commands"),
        ("config.html", "Configuration"),
        ("mcp.html", "MCP tools"),
        ("adapters.html", "Adapters"),
        ("research.html", "Research"),
    ]
    .iter()
    .map(|(href, name)| {
        let current = if page.ends_with(href) {
            " aria-current=\"page\""
        } else {
            ""
        };
        format!("<a href=\"{href}\"{current}>{name}</a>")
    })
    .collect::<String>();
    let toc = toc
        .iter()
        .map(|(id, name)| format!("<a href=\"#{id}\">{}</a>\n", esc(name)))
        .collect::<String>();
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<meta name="description" content="{meta}">
<link rel="icon" href="assets/favicon.svg">
<title>{title}</title>
<link rel="stylesheet" href="assets/docs.css">
</head>
<body>
<main class="page">

<header>
  <div class="top">
    <a class="brand" href="index.html">Cartograph</a>
    <nav aria-label="Pages">{nav}</nav>
  </div>
  <h1>{h1}</h1>
  <p class="lede">{lede}</p>
  <nav class="toc" aria-label="On this page">
{toc}  </nav>
</header>

{body}</main>
</body>
</html>
"#
    )
}

// ---------------------------------------------------------------- the command reference

/// The names under `Commands:`, without clap's own `help`.
fn subcommands(text: &str) -> Vec<String> {
    text.lines()
        .skip_while(|l| *l != "Commands:")
        .skip(1)
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_whitespace().next())
        .filter(|n| *n != "help")
        .map(str::to_owned)
        .collect()
}

fn walk(
    root: &Path,
    path: Vec<String>,
    out: &mut Vec<(Vec<String>, String)>,
) -> Result<(), String> {
    let mut args: Vec<&str> = path.iter().map(String::as_str).collect();
    args.push("--help");
    let text = cartograph(root, &args)?;
    let subs = subcommands(&text);
    out.push((path.clone(), text));
    for s in subs {
        let mut p = path.clone();
        p.push(s);
        walk(root, p, out)?;
    }
    Ok(())
}

fn cli_page(root: &Path) -> Result<String, String> {
    let mut all = Vec::new();
    walk(root, Vec::new(), &mut all)?;
    let name = |p: &[String]| {
        if p.is_empty() {
            "cartograph".to_owned()
        } else {
            format!("cartograph {}", p.join(" "))
        }
    };
    let id = |p: &[String]| {
        if p.is_empty() {
            "cartograph".to_owned()
        } else {
            format!("cartograph-{}", p.join("-"))
        }
    };
    let mut toc = Vec::new();
    let mut body = String::new();
    for (p, text) in &all {
        toc.push((id(p), name(p)));
        body.push_str(&format!(
            "<section id=\"{}\">\n<h2><code>{}</code></h2>\n<pre><code>{}</code></pre>\n</section>\n\n",
            id(p),
            esc(&name(p)),
            esc(text)
        ));
    }
    Ok(shell(
        "cli.html",
        "Cartograph command reference",
        "Every cartograph command and option, as the program prints them.",
        "Command reference",
        "Every command and option, as <code>--help</code> prints them. This page is generated from the command definitions by <code>cargo xtask docs</code>, and CI fails if it differs from them. For a walk-through, start with <a href=\"get-started.html\">Get started</a>.",
        &toc,
        &body,
    ))
}

// ---------------------------------------------------------------- JSON Schema to a field list

/// One field of a file, flattened: `repos[].path`.
struct Field {
    name: String,
    kind: String,
    required: bool,
    default: Option<String>,
    about: String,
}

/// `#/$defs/X` in `root`.
fn deref<'a>(root: &'a Value, v: &'a Value) -> &'a Value {
    match v.get("$ref").and_then(Value::as_str) {
        Some(r) => r
            .strip_prefix("#/")
            .map(|p| p.split('/').fold(root, |at, k| &at[k]))
            .filter(|t| !t.is_null())
            .unwrap_or(v),
        None => v,
    }
}

/// The variants of an enum-like schema: `(value, description)`.
fn variants(root: &Value, v: &Value) -> Vec<(String, String)> {
    let v = deref(root, v);
    let mut out = Vec::new();
    if let Some(e) = v.get("enum").and_then(Value::as_array) {
        out.extend(
            e.iter()
                .filter(|x| !x.is_null())
                .map(|x| (x.to_string(), String::new())),
        );
    }
    if let Some(c) = v.get("const") {
        out.push((c.to_string(), String::new()));
    }
    for key in ["oneOf", "anyOf"] {
        for b in v.get(key).and_then(Value::as_array).into_iter().flatten() {
            let b = deref(root, b);
            let about = b["description"].as_str().unwrap_or_default().to_owned();
            if let Some(c) = b.get("const") {
                out.push((c.to_string(), about));
            } else if let Some(e) = b.get("enum").and_then(Value::as_array) {
                out.extend(
                    e.iter()
                        .filter(|x| !x.is_null())
                        .map(|x| (x.to_string(), about.clone())),
                );
            }
        }
    }
    out
}

/// A short type name: `string`, `integer, 1 to 1`, `list of string`, `one of "a", "b"`.
fn kind(root: &Value, v: &Value) -> String {
    let v = deref(root, v);
    let vars = variants(root, v);
    if !vars.is_empty() {
        let names: Vec<String> = vars.iter().map(|(n, _)| n.clone()).collect();
        return format!("one of {}", names.join(", "));
    }
    // `["string", "null"]`, or an anyOf with a null branch: an optional value.
    if let Some(any) = v.get("anyOf").and_then(Value::as_array) {
        let kinds: Vec<String> = any
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) != Some("null"))
            .map(|b| kind(root, b))
            .collect();
        return kinds.join(" or ");
    }
    let mut t = match &v["type"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| *s != "null")
            .collect::<Vec<_>>()
            .join(" or "),
        _ if v.get("properties").is_some() => "object".into(),
        _ => "any".into(),
    };
    if t == "array" {
        t = format!("list of {}", kind(root, &v["items"]));
        if let Some(n) = v["maxItems"].as_u64() {
            t.push_str(&format!(", at most {n}"));
        }
        return t;
    }
    if t == "object"
        && v.get("properties").is_none()
        && let Some(ap) = v.get("additionalProperties").filter(|a| a.is_object())
    {
        return format!("map of {}", kind(root, ap));
    }
    let mut limits = Vec::new();
    match (v["minimum"].as_f64(), v["maximum"].as_f64()) {
        (Some(a), Some(b)) => limits.push(format!("{a} to {b}")),
        (Some(a), None) if a > 0.0 => limits.push(format!("at least {a}")),
        (None, Some(b)) => limits.push(format!("at most {b}")),
        _ => {}
    }
    match (v["minLength"].as_u64(), v["maxLength"].as_u64()) {
        (Some(a), Some(b)) => limits.push(format!("{a} to {b} characters")),
        (None, Some(b)) => limits.push(format!("at most {b} characters")),
        _ => {}
    }
    if let Some(p) = v["pattern"].as_str() {
        limits.push(format!("matching {p}"));
    }
    if limits.is_empty() {
        t
    } else {
        format!("{t}, {}", limits.join(", "))
    }
}

/// The object schema behind `v`, if it has properties: `v` itself, its items, or its map values.
fn nested<'a>(root: &'a Value, v: &'a Value) -> Option<(&'a Value, &'static str)> {
    let v = deref(root, v);
    let is_obj = |x: &Value| {
        x.get("properties")
            .and_then(Value::as_object)
            .is_some_and(|p| !p.is_empty())
    };
    if is_obj(v) {
        return Some((v, "."));
    }
    let items = deref(root, &v["items"]);
    if is_obj(items) {
        return Some((items, "[]."));
    }
    let values = deref(root, &v["additionalProperties"]);
    if is_obj(values) {
        return Some((values, ".<name>."));
    }
    None
}

fn fields(root: &Value, obj: &Value, prefix: &str, out: &mut Vec<Field>, depth: usize) {
    let required: Vec<&str> = obj["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let Some(props) = obj["properties"].as_object() else {
        return;
    };
    for (name, v) in props {
        let target = deref(root, v);
        // A property's own description wins over its type's.
        let about = v["description"]
            .as_str()
            .or(target["description"].as_str())
            .unwrap_or_default();
        let mut about = prose(about);
        for (value, what) in variants(root, v) {
            if !what.is_empty() {
                about.push_str(&format!(" <code>{}</code>: {}", esc(&value), prose(&what)));
            }
        }
        out.push(Field {
            name: format!("{prefix}{name}"),
            kind: kind(root, v),
            required: required.contains(&name.as_str()),
            default: v
                .get("default")
                .or(target.get("default"))
                .map(Value::to_string),
            about: about.trim().to_owned(),
        });
        if depth < 6
            && let Some((inner, sep)) = nested(root, v)
        {
            fields(root, inner, &format!("{prefix}{name}{sep}"), out, depth + 1);
        }
    }
}

/// A field list as the site's two-column list.
fn field_list(list: &[Field]) -> String {
    let mut s = String::from("<ul class=\"cmdlist\">\n");
    for f in list {
        let mut meta = esc(&f.kind);
        if f.required {
            meta.push_str(", required");
        }
        if let Some(d) = &f.default {
            meta.push_str(&format!(", default <code>{}</code>", esc(d)));
        }
        s.push_str(&format!(
            "<li><code>{}</code><span><em>{meta}</em>{}{}</span></li>\n",
            esc(&f.name),
            if f.about.is_empty() { "" } else { ". " },
            f.about
        ));
    }
    s.push_str("</ul>\n");
    s
}

fn schema_fields(schema: &Value) -> Vec<Field> {
    let mut out = Vec::new();
    fields(schema, schema, "", &mut out, 0);
    out
}

// ---------------------------------------------------------------- the configuration reference

fn config_page(root: &Path) -> Result<String, String> {
    // (schema name, id, where the file lives)
    let files = [
        (
            "manifest",
            "manifest",
            "<code>cartograph.yaml</code>, beside the workspace (written by <code>cartograph init</code>, committed with the code).",
        ),
        (
            "overrides",
            "overrides",
            "<code>cartograph.overrides.yaml</code>, beside the manifest (corrections to links; committed).",
        ),
        (
            "config",
            "config",
            "<code>config.toml</code> in the data folder (<code>~/.cartograph</code>, or <code>CARTOGRAPH_HOME</code>). Never in a repository.",
        ),
        (
            "providers",
            "providers",
            "<code>providers.toml</code> in the data folder. Never in a repository.",
        ),
    ];
    let mut toc = Vec::new();
    let mut body = String::new();
    for (arg, id, place) in files {
        let schema: Value = serde_json::from_str(&cartograph(root, &["schema", arg])?)
            .map_err(|e| format!("`cartograph schema {arg}` is not JSON: {e}"))?;
        let title = schema["title"].as_str().unwrap_or(arg).to_owned();
        toc.push((id.to_owned(), title.clone()));
        body.push_str(&format!(
            "<section id=\"{id}\">\n<h2><code>{}</code></h2>\n<p>{place}</p>\n<p>{}</p>\n{}<p>The schema: <code>cartograph schema {arg}</code>.</p>\n</section>\n\n",
            esc(&title),
            prose(schema["description"].as_str().unwrap_or_default()),
            field_list(&schema_fields(&schema)),
        ));
    }
    Ok(shell(
        "config.html",
        "Cartograph configuration reference",
        "Every file Cartograph reads and every key in it, from the program's own JSON Schemas.",
        "Configuration reference",
        "Every file Cartograph reads, and every key in each, with its type and default. This page is generated by <code>cargo xtask docs</code> from the JSON Schemas the program prints with <code>cartograph schema</code>, and CI fails if it differs from them. A key path like <code>repos[].path</code> means the <code>path</code> of each entry of <code>repos</code>.",
        &toc,
        &body,
    ))
}

// ---------------------------------------------------------------- the MCP tool reference

/// `tools/list`, `resources/list` and the instructions, from `cartograph mcp` over stdio.
fn mcp_listing(root: &Path) -> Result<(Value, Value, String), String> {
    let home = scratch()?;
    let mut child = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .current_dir(root)
        .args(["run", "--quiet", "--package", "cartograph-cli", "--", "mcp"])
        .env("NO_COLOR", "1")
        .env("CARTOGRAPH_HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("can't run cartograph mcp: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("no stdout")?).lines();
    let mut ask = |id: u64, method: &str, params: Value| -> Result<Value, String> {
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{msg}").map_err(|e| e.to_string())?;
        let result = loop {
            let line = lines
                .next()
                .ok_or("cartograph mcp closed its stdout")?
                .map_err(|e| e.to_string())?;
            let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            if v["id"] == id {
                break v["result"].clone();
            }
        };
        if method == "initialize" {
            let note = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
            writeln!(stdin, "{note}").map_err(|e| e.to_string())?;
        }
        Ok(result)
    };
    let init = ask(
        1,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "xtask-docs", "version": "0"}}),
    )?;
    let tools = ask(2, "tools/list", json!({}))?;
    let resources = ask(3, "resources/list", json!({}))?;
    drop(ask);
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&home);
    Ok((
        tools,
        resources,
        init["instructions"].as_str().unwrap_or_default().to_owned(),
    ))
}

fn mcp_page(root: &Path) -> Result<String, String> {
    let (tools, resources, instructions) = mcp_listing(root)?;
    let tools = tools["tools"].as_array().cloned().unwrap_or_default();
    let mut toc = Vec::new();
    let mut body = String::new();
    for t in &tools {
        let name = t["name"].as_str().unwrap_or_default();
        let id = format!("tool-{name}");
        toc.push((id.clone(), name.to_owned()));
        let a = &t["annotations"];
        let mut traits = Vec::new();
        if a["readOnlyHint"] == true {
            traits.push("read-only");
        } else {
            traits.push("writes");
        }
        if a["destructiveHint"] == true {
            traits.push("destructive");
        }
        if a["idempotentHint"] == true {
            traits.push("idempotent");
        }
        if a["openWorldHint"] == false {
            traits.push("closed world: reads only the local index");
        }
        let input = &t["inputSchema"];
        let args = schema_fields(input);
        let args = if args.is_empty() {
            "<p>No arguments.</p>\n".to_owned()
        } else {
            field_list(&args)
        };
        let output = &t["outputSchema"];
        let returns = if output.is_object() {
            let top: Vec<Field> = schema_fields(output)
                .into_iter()
                // The envelope, and one level of what is inside `data`.
                .filter(|f| {
                    let rest = f.name.strip_prefix("data.").unwrap_or(&f.name);
                    !rest.contains('.') && !rest.contains('[')
                })
                .collect();
            format!(
                "<h3>Returns</h3>\n<p>As <code>structuredContent</code>, with the same as Markdown in <code>content</code>:</p>\n{}",
                field_list(&top)
            )
        } else {
            String::new()
        };
        body.push_str(&format!(
            "<section id=\"{id}\">\n<h2><code>{}</code></h2>\n<p><b>{}</b>. {}</p>\n<p>{}.</p>\n<h3>Arguments</h3>\n{args}{returns}</section>\n\n",
            esc(name),
            esc(t["title"].as_str().or(a["title"].as_str()).unwrap_or(name)),
            prose(t["description"].as_str().unwrap_or_default()),
            esc(&traits.join(", ")),
        ));
    }
    let res = resources["resources"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !res.is_empty() {
        toc.push(("resources".into(), "Resources".into()));
        body.push_str("<section id=\"resources\">\n<h2>Resources</h2>\n<ul class=\"cmdlist\">\n");
        for r in &res {
            body.push_str(&format!(
                "<li><code>{}</code><span>{} ({})</span></li>\n",
                esc(r["uri"].as_str().unwrap_or_default()),
                prose(r["description"].as_str().unwrap_or_default()),
                esc(r["mimeType"].as_str().unwrap_or_default()),
            ));
        }
        body.push_str("</ul>\n</section>\n\n");
    }
    toc.push(("instructions".into(), "Server instructions".into()));
    body.push_str(&format!(
        "<section id=\"instructions\">\n<h2>Server instructions</h2>\n<p>What the server tells an agent when it connects, word for word:</p>\n<pre><code>{}</code></pre>\n</section>\n\n",
        esc(&instructions)
    ));
    Ok(shell(
        "mcp.html",
        "Cartograph MCP tool reference",
        "Every tool the cartograph MCP server offers, with its arguments, from the server's own tool list.",
        "MCP tool reference",
        &format!(
            "The {} tools <code>cartograph mcp</code> offers an editor's agent, over stdio or, with <code>--http</code>, on <code>127.0.0.1</code>. This page is generated by <code>cargo xtask docs</code> from the server's own <code>tools/list</code>, and CI fails if it differs. <code>cartograph tool &lt;name&gt; '&lt;json&gt;'</code> runs any of them from a shell and prints what the server would return. To connect an editor, see <a href=\"get-started.html#editor\">Get started</a>.",
            tools.len()
        ),
        &toc,
        &body,
    ))
}

// ---------------------------------------------------------------- the adapter reference

fn adapters_page(root: &Path) -> Result<String, String> {
    let guide = cartograph(root, &["adapters", "guide"])?;
    let toml: Value = serde_json::from_str(&cartograph(root, &["schema", "adapter"])?)
        .map_err(|e| format!("`cartograph schema adapter` is not JSON: {e}"))?;
    let fact_path = root.join("crates/cartograph-facts/fact.schema.json");
    let fact: Value = serde_json::from_str(
        &std::fs::read_to_string(&fact_path).map_err(|e| format!("{fact_path:?}: {e}"))?,
    )
    .map_err(|e| format!("{fact_path:?}: {e}"))?;

    // The reply's fact line: the request's echo, then the fact's own fields as the fact schema
    // gives them. Repo, commit and extractor are added by Cartograph, not sent by an adapter.
    let mut line = Map::new();
    let echo = [
        (
            "type",
            json!({"const": "fact", "description": "`fact`, or `done` for the line that ends the reply to one request."}),
        ),
        (
            "id",
            json!({"type": "integer", "description": "The request's `id`."}),
        ),
        (
            "blob",
            json!({"type": "string", "description": "The request's `blob`."}),
        ),
        (
            "path",
            json!({"type": "string", "description": "The request's `path`."}),
        ),
    ];
    for (k, v) in echo {
        line.insert(k.into(), v);
    }
    let sent = ["kind", "span", "attrs", "evidence"];
    for k in sent {
        let v = fact["properties"]
            .get(k)
            .cloned()
            .ok_or(format!("fact.schema.json has no {k}"))?;
        line.insert(k.into(), v);
    }
    let mut line_schema = fact.clone();
    line_schema["properties"] = Value::Object(line);
    line_schema["required"] = json!(["type", "id", "blob", "path", "kind", "span", "evidence"]);
    let line_fields = schema_fields(&line_schema);
    let attr_kinds = kind(&fact, &fact["$defs"]["AttrValue"]);

    let toc = vec![
        ("guide".to_owned(), "Guide".to_owned()),
        ("adapter-toml".to_owned(), "adapter.toml".to_owned()),
        ("fact-line".to_owned(), "The fact line".to_owned()),
    ];
    let body = format!(
        "<section id=\"guide\">\n<h2>Guide</h2>\n<p>As <code>cartograph adapters guide</code> prints it, from the binary, with no network:</p>\n<pre><code>{}</code></pre>\n</section>\n\n\
         <section id=\"adapter-toml\">\n<h2><code>adapter.toml</code></h2>\n<p>{}</p>\n{}<p>The schema: <code>cartograph schema adapter</code>.</p>\n</section>\n\n\
         <section id=\"fact-line\">\n<h2>The fact line</h2>\n<p>One line of an adapter's reply, after Cartograph has checked it: the span must lie inside the file, the kind must be one listed here, and a line that breaks a cap or names another request stops the adapter for the rest of the run. Evidence text is masked for secrets and cut to its cap. An attribute value is {}.</p>\n{}<p>From <code>crates/cartograph-facts/fact.schema.json</code>, generated from the fact types.</p>\n</section>\n\n",
        esc(&guide),
        prose(toml["description"].as_str().unwrap_or_default()),
        field_list(&schema_fields(&toml)),
        esc(&attr_kinds),
        field_list(&line_fields),
    );
    Ok(shell(
        "adapters.html",
        "Cartograph adapter reference",
        "How to write a subprocess adapter for Cartograph: adapter.toml, the NDJSON protocol and the fact line.",
        "Adapter reference",
        "A subprocess adapter teaches Cartograph to read files it has no built-in adapter for: routes, HTTP calls, events and tables in a language or framework of your own. This page is generated by <code>cargo xtask docs</code> from the guide bundled in the binary and from the schemas of <code>adapter.toml</code> and of a fact, and CI fails if it differs from them.",
        &toc,
        &body,
    ))
}
