//! The three wire protocols: what a `ModelRequest` becomes on the way out, and what each server-sent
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
    /// The Gemini API's own `streamGenerateContent` (v1beta), with the key in `x-goog-api-key`.
    Google,
}

/// What a Gemini call id starts with when the server sent none: such an id is ours, so it is not
/// sent back. Ids are unique in the process, so two rounds of a run never share one.
const MINTED: &str = "gemini-call-";

fn mint() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    format!("{MINTED}{}", N.fetch_add(1, Ordering::Relaxed))
}

/// A model name as it may appear in a path segment: `models/` taken off, and only letters, digits,
/// `.`, `-` and `_`, so a name can never add a segment, a query or a host.
fn model_segment(model: &str) -> Option<&str> {
    let m = model.strip_prefix("models/").unwrap_or(model);
    (!m.is_empty()
        && m.len() <= 128
        && m.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')))
    .then_some(m)
}

impl Protocol {
    /// The request path under the base URL's own path. A base with no path gets `/v1/…` (Gemini:
    /// `/v1beta/…`); one with a path (`…/api/v1`, `…/v1beta`) is taken to include the version
    /// already. Gemini names the model in the path, so a model name that isn't a plain name is
    /// refused.
    pub fn path(self, base: &str, model: &str) -> Result<String, ModelError> {
        let base = base.trim_end_matches('/');
        Ok(match self {
            Self::Google => {
                let m = model_segment(model).ok_or_else(|| {
                    ModelError(
                        "the model name can't be sent: use letters, digits, `.`, `-` or `_`".into(),
                    )
                })?;
                let base = if base.is_empty() { "/v1beta" } else { base };
                format!("{base}/models/{m}:streamGenerateContent?alt=sse")
            }
            Self::Anthropic if base.is_empty() => "/v1/messages".into(),
            Self::Anthropic if base.ends_with("/v1") => format!("{base}/messages"),
            Self::Anthropic => format!("{base}/v1/messages"),
            Self::OpenAi { .. } if base.is_empty() => "/v1/chat/completions".into(),
            Self::OpenAi { .. } => format!("{base}/chat/completions"),
        })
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
            // The header, never the `key=` query parameter: a URL ends up in logs.
            (Self::Google, Some(k)) => vec![("x-goog-api-key", k.to_owned())],
            (Self::Google, None) => vec![],
        }
    }

    pub fn body(self, req: &ModelRequest) -> Value {
        match self {
            Self::Anthropic => anthropic_body(req),
            Self::OpenAi { native } => openai_body(req, native),
            Self::Google => google_body(req),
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

/// Appends a Gemini turn, merging it into the one before when the role repeats (`contents`
/// alternates `user` and `model`).
fn push_parts(out: &mut Vec<Value>, role: &str, mut parts: Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last["role"] == role
        && let Some(p) = last["parts"].as_array_mut()
    {
        p.append(&mut parts);
        return;
    }
    out.push(json!({"role": role, "parts": parts}));
}

fn google_body(req: &ModelRequest) -> Value {
    let mut contents: Vec<Value> = Vec::new();
    for m in &req.messages {
        let role = if m.role == Role::Assistant {
            "model"
        } else {
            "user"
        };
        if !m.content.is_empty() {
            push_parts(&mut contents, role, vec![json!({"text": m.content})]);
        }
    }
    for s in &req.steps {
        let mut a = Vec::new();
        if !s.text.is_empty() {
            a.push(json!({"text": s.text}));
        }
        for c in &s.calls {
            let mut fc = json!({"name": c.name, "args": c.args});
            if !c.id.starts_with(MINTED) {
                fc["id"] = json!(c.id);
            }
            let mut part = json!({"functionCall": fc});
            // The thought signature goes back on the part it came on, unchanged.
            if let Some(sig) = &c.signature {
                part["thoughtSignature"] = json!(sig);
            }
            a.push(part);
        }
        push_parts(&mut contents, "model", a);
        let mut u: Vec<Value> = s
            .results
            .iter()
            .map(|(id, text)| {
                let name = s
                    .calls
                    .iter()
                    .find(|c| &c.id == id)
                    .map_or("", |c| c.name.as_str());
                let mut fr = json!({"name": name, "response": {"result": text}});
                if !id.starts_with(MINTED) {
                    fr["id"] = json!(id);
                }
                json!({"functionResponse": fr})
            })
            .collect();
        if let Some(t) = s.then.as_deref().filter(|t| !t.is_empty()) {
            u.push(json!({"text": t}));
        }
        push_parts(&mut contents, "user", u);
    }
    let mut generation = json!({"maxOutputTokens": req.max_output_tokens});
    if let Some(e) = &req.effort {
        // Gemini 3 takes a level; an older model refuses it with a 400 that names thinking, and
        // the loop sends the call again without it.
        generation["thinkingConfig"] = json!({"thinkingLevel": match e.as_str() {
            "xhigh" | "max" => "high",
            other => other,
        }});
    }
    let mut b = json!({"contents": contents, "generationConfig": generation});
    if !req.system.is_empty() {
        b["systemInstruction"] = json!({"parts": [{"text": req.system}]});
    }
    if !req.tools.is_empty() {
        let decls: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "parametersJsonSchema": t.schema,
                })
            })
            .collect();
        b["tools"] = json!([{"functionDeclarations": decls}]);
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
            Protocol::Google => self.google(&v),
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

    /// One `GenerateContentResponse`. Each event is a whole object and a function call arrives
    /// whole in one part, so nothing is joined across events. Usage is cumulative, so the last one
    /// wins. There is no end marker: the stream ends when the body does.
    fn google(&mut self, v: &Value) -> Result<Vec<ModelEvent>, ModelError> {
        let mut out = Vec::new();
        if let Some(r) = v["promptFeedback"]["blockReason"].as_str() {
            return Err(ModelError(format!(
                "the provider blocked the question: {r}"
            )));
        }
        if let Some(u) = v.get("usageMetadata").filter(|u| u.is_object()) {
            self.prompt = u32_at(u, "promptTokenCount") + u32_at(u, "toolUsePromptTokenCount");
            self.completion = u32_at(u, "candidatesTokenCount") + u32_at(u, "thoughtsTokenCount");
            self.cached = u32_at(u, "cachedContentTokenCount");
            self.saw_usage = true;
        }
        let Some(c) = v["candidates"].get(0) else {
            return Ok(out);
        };
        for p in c["content"]["parts"].as_array().into_iter().flatten() {
            // A thought summary is the model's reasoning, not the answer.
            if p["thought"] == true {
                continue;
            }
            if let Some(t) = p["text"].as_str().filter(|t| !t.is_empty()) {
                out.push(ModelEvent::Text(t.into()));
            }
            let fc = &p["functionCall"];
            if fc.is_object() {
                let id = fc["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map_or_else(mint, str::to_owned);
                let args = match &fc["args"] {
                    Value::Null => json!({}),
                    a @ Value::Object(_) => a.clone(),
                    _ => {
                        return Err(ModelError(
                            "a tool call's arguments weren't an object".into(),
                        ));
                    }
                };
                out.push(ModelEvent::ToolCall {
                    id,
                    name: fc["name"].as_str().unwrap_or("").into(),
                    args,
                    signature: p["thoughtSignature"].as_str().map(str::to_owned),
                });
            }
        }
        match c["finishReason"].as_str() {
            None | Some("STOP" | "MAX_TOKENS" | "FINISH_REASON_UNSPECIFIED") => {}
            Some(r) => {
                return Err(ModelError(format!("the provider stopped the answer: {r}")));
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
        signature: None,
    })
}
