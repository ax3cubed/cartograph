//! `cartograph ask` (AI-18): the Ask agent run in this process, with no server and no HTTP. The
//! events are the ones the app's stream carries, so the answer and the stored turn are the same.
//! A key comes from the environment or the key store, never a flag. Repo and model text have
//! control characters stripped before it reaches the terminal.

use std::path::Path;

use cartograph_api::types::{RunRequest, Sentence};
use cartograph_core::{ExitCode, Report};
use cartograph_server::ask::{history, runs};
use cartograph_server::mcp::Tools;
use serde_json::{Value, json};

use crate::data_dir;
use crate::output::{Out, sanitize, write_stdout};

pub struct Opts {
    pub question: Option<String>,
    pub at: Option<String>,
    pub history: bool,
    pub forget: bool,
    pub yes: bool,
    pub model: Option<String>,
    pub ultra: bool,
    pub no_model: bool,
    pub thread: Option<String>,
}

fn fail(what: &str, why: String, action: &str, exit_code: ExitCode) -> Report {
    Report {
        what: what.into(),
        why,
        action: action.into(),
        exit_code,
    }
}

pub fn run(out: &Out, dir: &Path, o: Opts) -> Result<(), Report> {
    let data = data_dir()?;
    let ws = Tools::new(data.clone(), dir.to_owned())
        .workspace_id()
        .ok_or_else(|| {
            fail(
                "no index for this folder",
                "Ask reads an index and there is none here".into(),
                "run `cartograph init` here first",
                ExitCode::Error,
            )
        })?;
    if o.forget {
        out.confirm("Delete all Ask history for this workspace?", o.yes)?;
        history::forget(&data, &ws).map_err(|e| {
            fail(
                "the history wasn't deleted",
                e.to_string(),
                "run `cartograph doctor`",
                ExitCode::Error,
            )
        })?;
        out.print("deleted the Ask history", json!({ "forgotten": true }));
        return Ok(());
    }
    if o.history {
        return list(out, &data, &ws);
    }
    let Some(question) = o.question else {
        return Err(fail(
            "no question",
            "ask needs a question, --history or --forget".into(),
            "run `cartograph ask \"what calls the billing service?\"`",
            ExitCode::Usage,
        ));
    };
    let req = RunRequest {
        question,
        at: o.at,
        thread_id: o.thread,
        mentions: vec![],
        ultra: o.ultra && !o.no_model,
    };
    let mut r = Render::default();
    let model = if o.no_model {
        None
    } else {
        runs::local_model(&data, o.model.as_deref())
    };
    runs::run_local(&data, &ws, req, model, |name, d| {
        let lines = r.event(name, d);
        if !out.json && !out.quiet {
            for line in lines {
                write_stdout(&line);
            }
        }
    })
    .map_err(|e| fail(&e.what, e.why, &e.action, ExitCode::Error))?;
    if let Some(p) = &r.problem {
        return Err(fail(&p[0], p[1].clone(), &p[2], ExitCode::Error));
    }
    if r.status == "stopped" {
        return Err(fail(
            "stopped",
            "the run was interrupted; the turn is saved without an answer".into(),
            "see it with `cartograph ask --history`",
            ExitCode::Error,
        ));
    }
    if out.json {
        out.print("", r.json());
    } else if !out.quiet {
        for line in r.footnotes() {
            write_stdout(&line);
        }
    }
    Ok(())
}

fn list(out: &Out, data: &Path, ws: &str) -> Result<(), Report> {
    let (threads, more) = history::list(data, ws, 0, history::PAGE).map_err(|e| {
        fail(
            "can't read the history",
            e.to_string(),
            "run `cartograph doctor`",
            ExitCode::Error,
        )
    })?;
    let mut human = String::new();
    for t in &threads {
        human.push_str(&format!("{}  {}  {}\n", t.id, t.created_at, t.title));
        for turn in &t.turns {
            human.push_str(&format!(
                "  {}  ({} checked)\n",
                turn.question,
                turn.answer.len()
            ));
        }
    }
    if threads.is_empty() {
        human.push_str("no questions asked yet");
    }
    out.print(
        human.trim_end(),
        json!({ "threads": threads, "more": more }),
    );
    Ok(())
}

/// The run's events folded into what is printed: pure, so the output can be snapshotted.
#[derive(Default)]
pub struct Render {
    sentences: Vec<Sentence>,
    /// Handles in the order they were first cited; a footnote's number is its position + 1.
    order: Vec<String>,
    handles: Vec<Value>,
    notices: Vec<String>,
    /// Sentences the checker took out of the answer.
    removed: u64,
    thread: String,
    turn: String,
    model: Option<String>,
    pub status: String,
    problem: Option<[String; 3]>,
}

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_owned()
}

impl Render {
    fn number(&mut self, h: &str) -> usize {
        match self.order.iter().position(|x| x == h) {
            Some(i) => i + 1,
            None => {
                self.order.push(h.to_owned());
                self.order.len()
            }
        }
    }

    fn sentence(&mut self, s: &Sentence) -> String {
        let marks: String = s
            .cites
            .iter()
            .map(|c| format!("[{}]", self.number(c)))
            .collect();
        format!("{}{marks}", sanitize(&s.text))
    }

    /// One event in; the lines to print now out.
    pub fn event(&mut self, name: &str, data: &str) -> Vec<String> {
        let v: Value = serde_json::from_str(data).unwrap_or_default();
        let mut lines = Vec::new();
        match name {
            "run.started" => {
                self.thread = text(&v, "thread_id");
                self.turn = text(&v, "turn_id");
                self.model = v["model"].as_str().map(str::to_owned);
            }
            "answer" | "answer.replace" => {
                let all: Vec<Sentence> =
                    serde_json::from_value(v["sentences"].clone()).unwrap_or_default();
                if name == "answer.replace" {
                    lines.push("-- answer replaced --".into());
                }
                for s in &all {
                    lines.push(self.sentence(s));
                }
                self.sentences = all;
            }
            "sentence" => {
                if let Ok(s) = serde_json::from_value::<Sentence>(v) {
                    lines.push(self.sentence(&s));
                    self.sentences.push(s);
                }
            }
            "notice" => {
                let t = sanitize(&text(&v, "text")).into_owned();
                eprintln!("note: {t}");
                self.notices.push(t);
            }
            "error" => {
                self.problem = Some([text(&v, "what"), text(&v, "why"), text(&v, "action")]);
            }
            "done" => {
                self.status = text(&v, "status");
                self.removed = v["stats"]["removed"].as_u64().unwrap_or(0);
                self.handles = v["stats"]["handles"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
            }
            _ => {}
        }
        lines
    }

    fn handle(&self, h: &str) -> Option<&Value> {
        self.handles.iter().find(|x| x["handle"] == h)
    }

    /// The numbered footnotes, then the thread to continue with `--thread`.
    pub fn footnotes(&self) -> Vec<String> {
        let mut lines = vec![];
        for (i, h) in self.order.iter().enumerate() {
            let label = self
                .handle(h)
                .and_then(|x| x["label"].as_str())
                .unwrap_or(h.as_str());
            lines.push(format!("[{}] {}", i + 1, sanitize(label)));
        }
        if !lines.is_empty() {
            lines.insert(0, String::new());
        }
        if self.removed > 0 {
            let n = self.removed;
            lines.push(format!(
                "{n} {} removed. No checked source stood behind {}.",
                if n == 1 {
                    "sentence was"
                } else {
                    "sentences were"
                },
                if n == 1 { "it" } else { "them" }
            ));
        }
        lines.push(format!("thread {}", sanitize(&self.thread)));
        lines
    }

    pub fn json(&self) -> Value {
        let citations: Vec<Value> = self
            .order
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let x = self.handle(h).cloned().unwrap_or_default();
                json!({"n": i + 1, "handle": h, "kind": x["kind"], "id": x["id"], "label": x["label"]})
            })
            .collect();
        json!({
            "thread_id": self.thread,
            "turn_id": self.turn,
            "status": self.status,
            "model": self.model,
            "answer": self.sentences,
            "citations": citations,
            "notices": self.notices,
            "removed": self.removed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn events(text: &str, label: &str) -> Vec<(&'static str, String)> {
        vec![
            (
                "run.started",
                json!({"run_id":"r1","thread_id":"th-r1","turn_id":"r1-t1","model":null})
                    .to_string(),
            ),
            (
                "answer",
                json!({"sentences":[
                    {"p":0,"text":text,"cites":["e1","e2"]},
                    {"p":1,"text":"No citation here.","cites":[]},
                ],"nodes":[],"links":[]})
                .to_string(),
            ),
            (
                "done",
                json!({"status":"done","stats":{"removed":1,"handles":[
                    {"handle":"e1","kind":"node","id":"n1","label":label},
                    {"handle":"e2","kind":"node","id":"n2","label":"src/b.ts"},
                ]}})
                .to_string(),
            ),
        ]
    }

    fn render(text: &str, label: &str) -> (Vec<String>, Render) {
        let mut r = Render::default();
        let mut lines = vec![];
        for (n, d) in events(text, label) {
            lines.extend(r.event(n, &d));
        }
        lines.extend(r.footnotes());
        (lines, r)
    }

    #[test]
    fn terminal_output_numbers_citations_in_order_of_first_use() {
        let (lines, _) = render("The billing service calls it.", "src/a.ts");
        insta::assert_snapshot!(lines.join("\n"));
    }

    #[test]
    fn json_output_carries_the_final_answer_and_citations() {
        let (_, r) = render("The billing service calls it.", "src/a.ts");
        let mut obj = json!({"schema": crate::output::SCHEMA});
        obj.as_object_mut()
            .unwrap()
            .extend(r.json().as_object().cloned().unwrap());
        insta::assert_snapshot!(serde_json::to_string_pretty(&obj).unwrap());
    }

    proptest! {
        /// No repo or model string, whatever escapes it holds, puts a control character on the
        /// terminal.
        #[test]
        fn no_control_character_reaches_the_terminal(
            t in "(\\PC|\u{1b}\\[[0-9;]{0,6}[A-Za-z]|\u{1b}\\][^\u{7}]{0,8}\u{7}|[\u{0}-\u{1f}\u{7f}-\u{9f}]){0,40}",
            l in "(\\PC|\u{1b}\\[[0-9;]{0,6}[A-Za-z]|[\u{0}-\u{1f}\u{7f}-\u{9f}]){0,40}",
        ) {
            let (lines, _) = render(&t, &l);
            for line in lines {
                prop_assert!(!line.chars().any(char::is_control), "{line:?}");
            }
        }
    }
}
