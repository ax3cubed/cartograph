//! `cartograph ai …` (AI-07, AI-08): the model providers and their keys. Nothing here opens a
//! socket.

use cartograph_core::{ExitCode, Report};
use cartograph_server::ai::registry;
use serde_json::json;

use crate::output::Out;
use crate::{AiCommand, data_dir};

pub fn run(out: &Out, cmd: AiCommand) -> Result<(), Report> {
    match cmd {
        AiCommand::Providers => providers(out),
    }
}

fn providers(out: &Out) -> Result<(), Report> {
    let data = data_dir()?;
    let reg = registry::load(&data).map_err(|e| Report {
        what: "providers.toml can't be read".into(),
        why: e.to_string(),
        action: "fix the line it names, or delete the file to use the built-in providers".into(),
        exit_code: ExitCode::Error,
    })?;
    let rows = registry::list(&reg, |p| {
        match p.key_env.as_deref().and_then(std::env::var_os) {
            Some(v) if !v.is_empty() => (true, "env"),
            _ => (false, "none"),
        }
    });
    let human: Vec<String> = rows
        .iter()
        .map(|r| {
            format!(
                "{:<12} {:<8} {:<42} key {}",
                r.id,
                r.origin,
                r.base_url,
                if r.key_saved { r.source } else { "not saved" }
            )
        })
        .collect();
    out.print(&human.join("\n"), json!({ "providers": rows }));
    Ok(())
}
