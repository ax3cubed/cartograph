//! AI-13: the agent loop. The engine has already answered and its rows are in the handle table;
//! this adds the model: it gets the findings and the five tools, may call them up to the AI-04
//! limits, and its text goes through the citation checker (G5). More than 30% unsupported gets one
//! repair call; still failing, or any provider failure, leaves the engine's answer standing with a
//! notice.
//!
//! Nothing the model says is run, opened or used as a path: a tool name is matched against the
//! five-name allow list (G6), its arguments go through the tool's closed schema, and its text is
//! only ever shown after the checker has marked it. The loop never touches the network itself;
//! `ModelClient` is the only door, and no real provider sits behind it yet.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cartograph_api::events::RunEvent;
use cartograph_api::types::{Sentence, Usage};
use futures_util::StreamExt;
use serde_json::Value;

use super::cite::Checked;
use super::prompt::{self, Data};
use super::runs::{MAX_OUTPUT_TOKENS, MAX_ROUND_TRIPS, Run, tool_name};
use super::tools::{AskTools, Handle};
use crate::ai::client::{
    ModelClient, ModelError, ModelEvent, ModelRequest, Step, ToolSpec, ToolUse,
};
use crate::mcp::registry;
use cartograph_api::events::RunActor;

/// Reasoning effort, low to max; the setting's `tier` indexes it.
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
/// Input tokens one run may spend over all its round trips.
pub const DEFAULT_INPUT_CEILING: u32 = 400_000;
/// A tool result is cut here, in characters.
const RESULT_CAP: usize = 20_000;

/// The provider a run talks to, as the settings and the registry resolved it.
#[derive(Clone)]
pub struct Model {
    pub client: Arc<dyn ModelClient>,
    pub name: String,
    pub tier: usize,
    pub input_ceiling: u32,
}

/// How the model's part of a run ended.
#[derive(Debug)]
pub enum Outcome {
    /// The model's checked answer replaces the engine's.
    Model(Vec<Sentence>),
    /// The engine's answer stands; a notice said why.
    Fallback,
    Stopped,
}

pub struct Report {
    pub outcome: Outcome,
    pub usage: Usage,
    pub rounds: u32,
}

enum RoundErr {
    Stopped,
    Model(ModelError),
}

#[derive(Default)]
struct Round {
    text: String,
    calls: Vec<ToolUse>,
}

fn tool_specs() -> Vec<ToolSpec> {
    registry()
        .into_iter()
        .filter(|t| t.ask)
        .map(|t| ToolSpec {
            name: t.wire_name().to_owned(),
            description: t.description.to_owned(),
            schema: t.input,
        })
        .collect()
}

fn sentences(c: &Checked) -> Vec<Sentence> {
    c.sentences
        .iter()
        .map(|s| Sentence {
            p: s.p,
            text: s.text.clone(),
            cites: s.kept(),
            supported: s.supported,
        })
        .collect()
}

/// A 400 that names the reasoning setting: the request is sent again without it, once.
fn names_setting(e: &ModelError) -> bool {
    let l = e.0.to_lowercase();
    l.contains("400")
        && ["effort", "reasoning", "thinking"]
            .iter()
            .any(|w| l.contains(w))
}

async fn wait_cancel(cancel: &AtomicBool) {
    while !cancel.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// One round trip: text goes out as `tail` as it arrives, tool calls and usage are collected.
async fn round(
    client: &dyn ModelClient,
    req: ModelRequest,
    run: &Run,
    usage: &mut Usage,
) -> Result<Round, RoundErr> {
    let mut s = client.stream(req);
    let mut r = Round::default();
    loop {
        let item = tokio::select! {
            it = s.next() => it,
            () = wait_cancel(&run.cancel) => return Err(RoundErr::Stopped),
        };
        match item {
            None | Some(Ok(ModelEvent::Done)) => return Ok(r),
            Some(Err(e)) => return Err(RoundErr::Model(e)),
            Some(Ok(ModelEvent::Text(t))) => {
                run.push(&RunEvent::Tail { text: t.clone() });
                r.text.push_str(&t);
            }
            Some(Ok(ModelEvent::ToolCall { id, name, args })) => {
                r.calls.push(ToolUse { id, name, args });
            }
            Some(Ok(ModelEvent::Usage {
                prompt,
                completion,
                cached,
            })) => {
                usage.prompt_tokens += prompt;
                usage.completion_tokens += completion;
                usage.cached_tokens += cached;
            }
        }
    }
}

fn result_text(out: &crate::ask::tools::ToolOut, nonce: &str) -> String {
    let raw = match (&out.output.structured, out.output.is_error) {
        (Some(v), false) => v["data"].to_string(),
        _ => out.output.content.clone(),
    };
    let cut: String = raw.chars().take(RESULT_CAP).collect();
    prompt::spotlight(nonce, &Data::Free(&cut))
}

/// Runs the model's part of the turn. `check` marks text against the table as the index is now.
#[allow(clippy::too_many_arguments)]
pub fn run(
    run: &Run,
    m: &Model,
    ask: &mut AskTools<'_, '_>,
    check: &dyn Fn(&[Handle], &str) -> Checked,
    engine: &[Sentence],
    question: &str,
    date: &str,
) -> Report {
    let mut usage = Usage {
        prompt_tokens: 0,
        completion_tokens: 0,
        cached_tokens: 0,
    };
    let mut rounds = 0;
    let rt = tokio::runtime::Handle::current();
    let outcome = drive(
        &rt,
        run,
        m,
        ask,
        check,
        engine,
        question,
        date,
        &mut usage,
        &mut rounds,
    );
    if usage.prompt_tokens + usage.completion_tokens > 0 {
        run.push(&RunEvent::Usage(usage.clone()));
    }
    Report {
        outcome,
        usage,
        rounds,
    }
}

#[allow(clippy::too_many_arguments)]
fn drive(
    rt: &tokio::runtime::Handle,
    run: &Run,
    m: &Model,
    ask: &mut AskTools<'_, '_>,
    check: &dyn Fn(&[Handle], &str) -> Checked,
    engine: &[Sentence],
    question: &str,
    date: &str,
    usage: &mut Usage,
    rounds: &mut u32,
) -> Outcome {
    let nonce = prompt::new_nonce();
    let rows: Vec<String> = ask
        .table
        .rows()
        .iter()
        .map(|h| format!("[{}] {}", h.handle, h.label))
        .collect();
    let findings: Vec<Data> = rows.iter().map(|r| Data::Name(r)).collect();
    // ponytail: no earlier turns yet; a thread's history and its nonce arrive with AI-06's reads.
    let p = prompt::build(&nonce, tool_specs(), &[], date, &findings, question);
    let mut effort = EFFORTS.get(m.tier).map(|e| (*e).to_owned());
    let mut steps: Vec<Step> = Vec::new();
    let mut shown = false;
    let fall = |why: String, shown: bool| {
        run.push(&RunEvent::Notice { text: why });
        if shown {
            run.push(&RunEvent::AnswerReplace {
                sentences: engine.to_vec(),
            });
        }
        Outcome::Fallback
    };
    let mut repaired = false;
    loop {
        if run.cancel.load(Ordering::SeqCst) {
            return Outcome::Stopped;
        }
        // A repair is one extra call, outside the round trips the model may spend on tools.
        if *rounds >= MAX_ROUND_TRIPS && !repaired {
            return fall(
                format!(
                    "the model used its {MAX_ROUND_TRIPS} round trips; showing the graph answer"
                ),
                shown,
            );
        }
        if usage.prompt_tokens >= m.input_ceiling {
            return fall(
                format!(
                    "the run reached its {} input token limit; showing the graph answer",
                    m.input_ceiling
                ),
                shown,
            );
        }
        let mut retried = false;
        let r = loop {
            let req = ModelRequest {
                model: m.name.clone(),
                system: p.system.clone(),
                messages: p.messages.clone(),
                // The repair call has no tools: it rewrites, it doesn't look anything up.
                tools: if repaired {
                    Vec::new()
                } else {
                    p.tools.clone()
                },
                effort: effort.clone(),
                max_output_tokens: MAX_OUTPUT_TOKENS,
                steps: steps.clone(),
            };
            *rounds += 1;
            match rt.block_on(round(m.client.as_ref(), req, run, usage)) {
                Ok(r) => break r,
                Err(RoundErr::Stopped) => return Outcome::Stopped,
                Err(RoundErr::Model(e)) if !retried && effort.is_some() && names_setting(&e) => {
                    retried = true;
                    effort = None;
                }
                Err(RoundErr::Model(e)) => {
                    tracing::warn!("the model call failed");
                    let why: String = e.0.chars().take(200).collect();
                    return fall(
                        format!("model call failed: {why}; showing the graph answer"),
                        shown,
                    );
                }
            }
        };
        if !r.calls.is_empty() && !repaired {
            let calls: Vec<(String, Value)> = r
                .calls
                .iter()
                .map(|c| (c.name.clone(), c.args.clone()))
                .collect();
            let outs = ask.call_many(calls);
            let mut results = Vec::new();
            for (c, out) in r.calls.iter().zip(&outs) {
                if let Some(id) = &out.call_id
                    && let Some(l) = ask.log.iter().find(|l| &l.call_id == id)
                {
                    run.push(&RunEvent::ToolCall {
                        call_id: id.clone(),
                        tool: tool_name(&l.tool),
                        args: l.args.clone(),
                        by: RunActor::Model,
                    });
                    run.push(&RunEvent::ToolResult {
                        call_id: id.clone(),
                        rows: out.rows,
                        handles: out.handles.clone(),
                        ms: l.ms,
                    });
                }
                results.push((c.id.clone(), result_text(out, &nonce)));
            }
            steps.push(Step {
                text: r.text,
                calls: r.calls,
                results,
                then: None,
            });
            continue;
        }
        // The answer: every sentence is checked before it is shown as one.
        let checked = check(ask.table.rows(), &r.text);
        let out = sentences(&checked);
        if out.is_empty() {
            return fall(
                "the model gave no answer; showing the graph answer".into(),
                shown,
            );
        }
        if repaired {
            if checked.needs_repair() {
                return fall(
                    "the model's answer couldn't be checked after one repair; showing the graph answer"
                        .into(),
                    shown,
                );
            }
            run.push(&RunEvent::AnswerReplace {
                sentences: out.clone(),
            });
            return Outcome::Model(out);
        }
        for s in &out {
            run.push(&RunEvent::Sentence(s.clone()));
        }
        shown = true;
        if !checked.needs_repair() {
            return Outcome::Model(out);
        }
        let bad: Vec<String> = checked
            .sentences
            .iter()
            .filter(|s| !s.supported)
            .map(|s| {
                format!(
                    "- {} ({})",
                    s.text,
                    s.why.as_deref().unwrap_or("no support")
                )
            })
            .collect();
        steps.push(Step {
            text: r.text,
            calls: Vec::new(),
            results: Vec::new(),
            then: Some(format!(
                "Rewrite the answer. These sentences are not supported by a cited finding:\n{}\n\
                 Cite only handles listed in the findings, or drop the claim.",
                bad.join("\n")
            )),
        });
        repaired = true;
    }
}

#[cfg(test)]
mod tests;
