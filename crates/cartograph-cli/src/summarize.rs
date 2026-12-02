//! `cartograph summarize` (AI-21): the summaries job in this process, with no server. Off until
//! the summaries setting is on; `local_only` and the secret gate apply as they do in the app.
//! Services and modules by default, every file too with `--files`.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use cartograph_core::{ExitCode, Report};
use cartograph_server::mcp::Tools;
use cartograph_server::summaries::{self, Options};
use serde_json::json;

use crate::data_dir;
use crate::output::Out;

pub fn run(out: &Out, dir: &Path, files: bool) -> Result<(), Report> {
    let data = data_dir()?;
    let ws = Tools::new(data.clone(), dir.to_owned())
        .workspace_id()
        .ok_or_else(|| Report {
            what: "no index for this folder".into(),
            why: "summaries read an index and there is none here".into(),
            action: "run `cartograph init` here first".into(),
            exit_code: ExitCode::Error,
        })?;
    // ponytail: no provider client is built into this binary yet (as for `ask`), so with the
    // setting on this stops at "no model is ready"; the job itself is tested against a fake.
    let done = summaries::run_local(
        &data,
        &ws,
        None,
        Options { files },
        |_, done, total| {
            if !out.json && !out.quiet {
                eprint!("\rsummaries {done}/{total}");
            }
        },
        &AtomicBool::new(false),
    )
    .map_err(|p| Report {
        what: p.what,
        why: p.why,
        action: p.action,
        exit_code: ExitCode::Error,
    })?;
    out.print(
        &format!(
            "\n{} summaries: {} written, {} already current",
            done.total, done.calls, done.hits
        ),
        json!({ "total": done.total, "written": done.calls, "current": done.hits }),
    );
    Ok(())
}
