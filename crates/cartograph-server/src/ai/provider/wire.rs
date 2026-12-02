//! The two wire protocols: what a `ModelRequest` becomes on the way out, and what each server-sent
//! event becomes on the way back. No I/O here.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::sse::SseEvent;
use crate::ai::client::{ModelError, ModelEvent, ModelRequest, Role};

pub const ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// The Anthropic Messages API.
    Anthropic,
    /// OpenAI chat completions, and everything that copies it (Ollama, LM Studio, vLLM,
    /// OpenRouter, xAI). `native` is OpenAI itself, which takes `reasoning_effort` and
    /// `max_completion_tokens`.
    OpenAi { native: bool },
}

impl Protocol {
    /// The request path under the base URL's own path. A base with no path gets `/v1/…`; one with
    /// a path (`…/api/v1`, `…/v1`) is taken to include the version already.
    pub fn path(self, base: &str) -> String {
        let base = base.trim_end_matches('/');
        match self {
            Self::Anthropic if base.is_empty() => "/v1/messages".into(),
            Self::Anthropic if base.ends_with("/v1") => format!("{base}/messages"),
            Self::Anthropic => format!("{base}/v1/messages"),
            Self::OpenAi { .. } if base.is_empty() => "/v1/chat/completions".into(),
            Self::OpenAi { .. } => format!("{base}/chat/completions"),
        }
    }

    /// The headers beyond `host`, `content-type` and `accept`. `key` is the secret, if any.
    pub fn auth(self, key: Option<&str>) -> Vec<(&'static str, String)> {
        match (self, key) {
            (Self::Anthropic, k) => {
                let mut v = vec![("anthropic-version", ANTHROPIC_VERSION.to_owned())];
                v.extend(k.map(|k| ("x-api-key", k.to_owned())));
                v
            }
            (Self::OpenAi { .. }, Some(k)) => vec![("authorization", format!("Bearer {k}"))],
            (Self::OpenAi { .. }, None) => vec![],
        }
    }

    pub fn body(self, req: &ModelRequest) -> Value {
        match self {
            Self::Anthropic => anthropic_body(req),
            Self::OpenAi { native } => openai_body(req, native),
        }
    }

    pub fn decoder(self) -> Decoder {
        Decoder::default_for(self)
    }
}

// ---- requests --------------------------------------------------------------------------------

fn text_block(t: &str) -> Value {
    json!({"type": "text", "text": t})
}

/// Appends a turn, merging it into the one before when the role repeats: the API wants roles to
/// alternate, and a tool round's results and the note after them are one user turn.
fn push_turn(out: &mut Vec<Value>, role: &str, mut blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last["role"] == role
        && let Some(c) = last["content"].as_array_mut()
    {
        c.append(&mut blocks);
        return;
    }
    out.push(json!({"role": role, "content": blocks}));
}

fn anthropic_body(req: &ModelRequest) -> Value {
    let mut msgs: Vec<Value> = Vec::new();
    for m in &req.messages {
        // A tool result outside a step is still data from the repo, sent as the user's turn.
        let role = if m.role == Role::Assistant {
            "assistant"
        } else {
            "user"
        };
        if !m.content.is_empty() {
            push_turn(&mut msgs, role, vec![text_block(&m.content)]);
        }
    }
    for s in &req.steps {
        let mut a = Vec::new();
        if !s.text.is_empty() {
            a.push(text_block(&s.text));
        }
        for c in &s.calls {
            a.push(json!({"type": "tool_use", "id": c.id, "name": c.name, "input": c.args}));
        }
        push_turn(&mut msgs, "assistant", a);
        let mut u: Vec<Value> = s
            .results
            .iter()
            .map(|(id, text)| json!({"type": "tool_result", "tool_use_id": id, "content": text}))
            .collect();
        if let Some(t) = s.then.as_deref().filter(|t| !t.is_empty()) {
            u.push(text_block(t));
        }
        push_turn(&mut msgs, "user", u);
    }
    let mut b = json!({
        "model": req.model,
        "max_tokens": req.max_output_tokens,
        "stream": true,
        "messages": msgs,
    });
    if !req.system.is_empty() {
        b["system"] = json!([{
            "type": "text",
            "text": req.system,
            "cache_control": {"type": "ephemeral"},
        }]);
    }
    if !req.tools.is_empty() {
        b["tools"] = req
            .tools
            .iter()
            .map(
                |t| json!({"name": t.name, "description": t.description, "input_schema": t.schema}),
            )
            .collect();
    }
    if let Some(e) = &req.effort {
        b["output_config"] = json!({"effort": e});
    }
    b
}

fn openai_body(req: &ModelRequest, native: bool) -> Value {
    let mut msgs: Vec<Value> = Vec::new();
    if !req.system.is_empty() {
        msgs.push(json!({"role": "system", "content": req.system}));
    }
    for m in &req.messages {
        let role = if m.role == Role::Assistant {
            "assistant"
        } else {
            "user"
        };
        msgs.push(json!({"role": role, "content": m.content}));
    }
    for s in &req.steps {
        let mut a = json!({"role": "assistant", "content": s.text});
        if !s.calls.is_empty() {
            a["tool_calls"] = s
                .calls
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "type": "function",
                        "function": {"name": c.name, "arguments": c.args.to_string()},
                    })
                })
                .collect();
        }
        msgs.push(a);
        for (id, text) in &s.results {
            msgs.push(json!({"role": "tool", "tool_call_id": id, "content": text}));
        }
        if let Some(t) = s.then.as_deref().filter(|t| !t.is_empty()) {
            msgs.push(json!({"role": "user", "content": t}));
        }
    }
    let mut b = json!({
        "model": req.model,
        "stream": true,
        "stream_options": {"include_usage": true},
        "messages": msgs,
    });
    b[if native {
        "max_completion_tokens"
    } else {
        "max_tokens"
    }] = json!(req.max_output_tokens);
    if !req.tools.is_empty() {
        b["tools"] = req
            .tools
            .iter()
            .map(|t| {
                json!({"type": "function", "function": {
                    "name": t.name, "description": t.description, "parameters": t.schema}})
            })
            .collect();
    }
    // Only OpenAI itself is known to take the setting; the copies may refuse an unknown field.
    if let (true, Some(e)) = (native, &req.effort) {
        b["reasoning_effort"] = json!(match e.as_str() {
            "xhigh" | "max" => "high",
            other => other,
        });
    }
    b
}

// ---- responses -------------------------------------------------------------------------------

#[derive(Default)]
struct Partial {
    id: String,
    name: String,
    args: String,
}

pub struct Decoder {
    proto: Protocol,
    calls: BTreeMap<usize, Partial>,
    prompt: u32,
    completion: u32,
    cached: u32,
    cache_write: u32,
    saw_usage: bool,
    /// The protocol's own end marker arrived.
    pub finished: bool,
}

fn u32_at(v: &Value, key: &str) -> u32 {
    v[key]
        .as_u64()
        .map_or(0, |n| n.min(u64::from(u32::MAX)) as u32)
}

impl Decoder {
    fn default_for(proto: Protocol) -> Self {
        Self {
            proto,
            calls: BTreeMap::new(),
            prompt: 0,
            completion: 0,
            cached: 0,
            cache_write: 0,
            saw_usage: false,
            finished: false,
        }
    }

    /// What one event says. A malformed one is an error: a stream we can't read is not one to
    /// guess at.
    pub fn feed(&mut self, e: &SseEvent) -> Result<Vec<ModelEvent>, ModelError> {
        if self.proto != Protocol::Anthropic && e.data.trim() == "[DONE]" {
            self.finished = true;
            return Ok(vec![]);
        }
        let v: Value = serde_json::from_str(&e.data)
            .map_err(|_| ModelError("the provider sent an event that isn't JSON".into()))?;
        if let Some(err) = v.get("error").filter(|x| !x.is_null()) {
            let msg = err["message"]
                .as_str()
                .or(err.as_str())
                .unwrap_or("an error");
            return Err(ModelError(format!("the provider reported an error: {msg}")));
        }
        match self.proto {
            Protocol::Anthropic => self.anthropic(&v),
            Protocol::OpenAi { .. } => self.openai(&v),
        }
    }

    fn anthropic(&mut self, v: &Value) -> Result<Vec<ModelEvent>, ModelError> {
        let mut out = Vec::new();
        match v["type"].as_str().unwrap_or("") {
            "message_start" => {
                let u = &v["message"]["usage"];
                let (read, write) = (
                    u32_at(u, "cache_read_input_tokens"),
                    u32_at(u, "cache_creation_input_tokens"),
                );
                self.prompt = u32_at(u, "input_tokens") + read + write;
                (self.cached, self.cache_write) = (read, write);
                self.completion = u32_at(u, "output_tokens");
                self.saw_usage = true;
            }
            "content_block_start" => {
                let b = &v["content_block"];
                if b["type"] == "tool_use" {
                    self.calls.insert(
                        index(v),
                        Partial {
                            id: b["id"].as_str().unwrap_or("").into(),
                            name: b["name"].as_str().unwrap_or("").into(),
                            args: String::new(),
                        },
                    );
                }
            }
            "content_block_delta" => {
                let d = &v["delta"];
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => {
                        if let Some(t) = d["text"].as_str().filter(|t| !t.is_empty()) {
                            out.push(ModelEvent::Text(t.into()));
                        }
                    }
                    "input_json_delta" => {
                        if let Some(p) = self.calls.get_mut(&index(v)) {
                            p.args.push_str(d["partial_json"].as_str().unwrap_or(""));
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                if let Some(p) = self.calls.remove(&index(v)) {
                    out.push(call(p)?);
                }
            }
            "message_delta" => {
                let u = &v["usage"];
                if u["output_tokens"].is_u64() {
                    self.completion = u32_at(u, "output_tokens");
                    self.saw_usage = true;
                }
            }
            "message_stop" => self.finished = true,
            _ => {}
        }
        Ok(out)
    }

    fn openai(&mut self, v: &Value) -> Result<Vec<ModelEvent>, ModelError> {
        let mut out = Vec::new();
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            self.prompt = u32_at(u, "prompt_tokens");
            self.completion = u32_at(u, "completion_tokens");
            self.cached = u32_at(&u["prompt_tokens_details"], "cached_tokens");
            self.saw_usage = true;
        }
        let Some(c) = v["choices"].get(0) else {
            return Ok(out);
        };
        let d = &c["delta"];
        if let Some(t) = d["content"].as_str().filter(|t| !t.is_empty()) {
            out.push(ModelEvent::Text(t.into()));
        }
        for (pos, tc) in d["tool_calls"].as_array().into_iter().flatten().enumerate() {
            let i = tc["index"].as_u64().map_or(pos, |n| n as usize);
            let p = self.calls.entry(i).or_default();
            if let Some(id) = tc["id"].as_str().filter(|s| !s.is_empty()) {
                p.id = id.into();
            }
            if let Some(n) = tc["function"]["name"].as_str().filter(|s| !s.is_empty()) {
                p.name = n.into();
            }
            p.args
                .push_str(tc["function"]["arguments"].as_str().unwrap_or(""));
        }
        if c["finish_reason"].is_string() {
            for (_, p) in std::mem::take(&mut self.calls) {
                out.push(call(p)?);
            }
        }
        Ok(out)
    }

    /// The end of the stream: calls the server never closed, then usage, then `Done`.
    pub fn finish(&mut self) -> Result<Vec<ModelEvent>, ModelError> {
        let mut out = Vec::new();
        for (_, p) in std::mem::take(&mut self.calls) {
            out.push(call(p)?);
        }
        if self.saw_usage {
            out.push(ModelEvent::Usage {
                prompt: self.prompt,
                completion: self.completion,
                cached: self.cached,
                cache_write: self.cache_write,
            });
        }
        out.push(ModelEvent::Done);
        Ok(out)
    }
}

fn index(v: &Value) -> usize {
    v["index"].as_u64().unwrap_or(0) as usize
}

fn call(p: Partial) -> Result<ModelEvent, ModelError> {
    let args = if p.args.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&p.args)
            .map_err(|_| ModelError("a tool call's arguments weren't JSON".into()))?
    };
    Ok(ModelEvent::ToolCall {
        id: p.id,
        name: p.name,
        args,
    })
}
