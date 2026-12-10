//! `cartograph mcp`, `mcp --list`, `tool` and `impact` (SRV-15, SRV-17, SRV-11): each calls the
//! one tool registry in `cartograph_server::mcp`, so the shell sees exactly what an agent sees.

use std::io::Read;
use std::path::Path;

use cartograph_core::{ExitCode, Report, logging};
use cartograph_server::mcp::{Tools, http, registry, registry_summary, stdio};
use serde_json::{Value, json};

use crate::output::Out;
use crate::{Format, data_dir};

fn tools(dir: &Path) -> Result<Tools, Report> {
    Ok(Tools::new(data_dir()?, dir.to_owned()))
}

/// `cartograph mcp`: the server on stdin and stdout. Logs go to `logs/` (and stderr with -v);
/// stdout carries protocol frames only.
pub fn serve(dir: &Path, verbose: u8) -> Result<(), Report> {
    let data = data_dir()?;
    let _guard = logging::init(&data.join("logs"), verbose).ok();
    stdio::serve(Tools::new(data, dir.to_owned())).map_err(|e| Report {
        what: "the MCP server stopped".into(),
        why: e.to_string(),
        action: "check the log in the data folder's logs/".into(),
        exit_code: ExitCode::Error,
    })
}

/// `cartograph mcp --http`: Streamable HTTP on 127.0.0.1 (SRV-20). The URL goes to stdout; the
/// token never does (`cartograph mcp token` prints it on request). Logs go to `logs/`.
///
/// The two lines go out in one write whose failure is ignored. Whoever started the server may
/// read the URL and close its end of stdout: `println!` would then panic on the broken pipe and
/// take the server down with requests already queued on its socket, which the kernel resets.
pub fn serve_http(dir: &Path, port: Option<u16>, verbose: u8) -> Result<(), Report> {
    let data = data_dir()?;
    let _guard = logging::init(&data.join("logs"), verbose).ok();
    let stop = |e: std::io::Error| Report {
        what: "the MCP HTTP server stopped".into(),
        why: e.to_string(),
        action: "leave --port out to use any free port, and check the data folder's permissions"
            .into(),
        exit_code: ExitCode::Error,
    };
    http::serve(
        Tools::new(data.clone(), dir.to_owned()),
        &data,
        port,
        |url| {
            use std::io::Write;
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(
                format!(
                    "MCP on {url}\nsend `Authorization: Bearer <token>`; `cartograph mcp token` prints it\n"
                )
                .as_bytes(),
            );
            let _ = out.flush();
        },
    )
    .map_err(stop)
}

/// `cartograph mcp token [--rotate]`: the bearer token in `mcp.token`, made on first use.
pub fn token(out: &Out, rotate: bool) -> Result<(), Report> {
    let data = data_dir()?;
    let t = http::token(&data, rotate).map_err(|e| Report {
        what: "can't read or write mcp.token".into(),
        why: e.to_string(),
        action: "check the data folder's permissions".into(),
        exit_code: ExitCode::Error,
    })?;
    out.print(&t, json!({"token": t}));
    Ok(())
}

/// `cartograph mcp --list`: the registry.
pub fn list(out: &Out) {
    let human = registry()
        .iter()
        .map(|t| format!("{:<10} {}", t.wire_name(), t.description))
        .collect::<Vec<_>>()
        .join("\n");
    out.print(&human, json!({"schema": 1, "tools": registry_summary()}));
}

/// `cartograph tool <name> [json]`: the tool's `structuredContent` as JSON, or its Markdown with
/// `--format md`. The arguments come from the argument or, without one, stdin.
pub fn tool(name: &str, args: Option<String>, format: Format, dir: &Path) -> Result<(), Report> {
    let text = match args {
        Some(a) => a,
        None => {
            let mut s = String::new();
            std::io::stdin()
                .take(1 << 20)
                .read_to_string(&mut s)
                .map_err(|e| usage("can't read the arguments from stdin", &e.to_string()))?;
            s
        }
    };
    let args: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&text)
            .map_err(|e| usage("the arguments aren't JSON", &e.to_string()))?
    };
    if !registry().iter().any(|t| t.wire_name() == name) {
        return Err(usage(
            &format!("there is no tool named {name}"),
            "the tools are status, find, describe, neighbors, path, impact, sync and correct",
        ));
    }
    print(tools(dir)?.call(name, args, None), format)
}

fn usage(what: &str, why: &str) -> Report {
    Report {
        what: what.into(),
        why: why.into(),
        action: "for example: cartograph tool find '{\"query\":\"invoice\"}'".into(),
        exit_code: ExitCode::Usage,
    }
}

fn print(o: cartograph_server::mcp::Output, format: Format) -> Result<(), Report> {
    if o.is_error {
        return Err(Report {
            what: o.content.clone(),
            why: "the tool returned an error".into(),
            action: "the message says what to try".into(),
            exit_code: ExitCode::Error,
        });
    }
    match format {
        Format::Md => println!("{}", o.content),
        Format::Json => println!(
            "{}",
            serde_json::to_string(&o.structured.unwrap_or(Value::Null)).unwrap_or_default()
        ),
    }
    Ok(())
}

/// What `cartograph impact` was asked about.
pub struct ImpactOpts {
    pub reference: Option<String>,
    pub working_tree: bool,
    pub since: Option<String>,
    pub paths: Vec<String>,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
}

/// `cartograph impact`: a ref (a branch gets an overlay on its base, IDX-24; a commit range
/// `A..` or `A..HEAD` is the files changed after A), the working tree, `--since`, or `--path`s.
/// All of it goes through the `impact` tool, so the answer is the one the app and an agent get.
pub fn impact(o: ImpactOpts, format: Format, dir: &Path) -> Result<(), Report> {
    let mut args = match (o.reference.as_deref(), o.working_tree, o.since) {
        (_, true, _) => json!({"working_tree": true}),
        (_, _, Some(since)) => json!({"since": since}),
        (Some(r), false, None) => match r.split_once("..") {
            Some((since, "")) | Some((since, "HEAD")) if !since.is_empty() => {
                json!({"since": since})
            }
            _ => json!({"ref": r}),
        },
        (None, false, None) if !o.paths.is_empty() => json!({"paths": o.paths}),
        (None, false, None) => json!({}),
    };
    if let Some(l) = o.limit {
        args["limit"] = json!(l);
    }
    if let Some(c) = o.cursor {
        args["cursor"] = json!(c);
    }
    print(tools(dir)?.call("impact", args, None), format)
}
