//! Translation between the OpenAI chat format and other provider APIs.
//!
//! A backend URL with a provider prefix (`anthropic+https://api.anthropic.com`,
//! `gemini+https://generativelanguage.googleapis.com`) receives `POST /v1/chat/completions`
//! requests translated to its own API, and its answers, streamed or not, are translated back,
//! so OpenAI clients work unchanged. Other endpoints are not translated: such a backend is
//! skipped for them.
//!
//! What is translated: system, user, assistant and tool messages, text and images (`data:`
//! URLs, and `https:` URLs for Anthropic), tools and tool choice, `max_tokens` /
//! `max_completion_tokens`, `temperature`, `top_p`, `stop`, `stream` and
//! `stream_options.include_usage`, `response_format` JSON mode (Gemini), `user` (Anthropic).
//! Errors are returned in the OpenAI shape with the backend's status code.

use std::{
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{json, Map, Value};

use crate::usage::Usage;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    OpenAi,
    Anthropic,
    Gemini,
}

impl Provider {
    /// Splits the provider prefix off a backend URL.
    pub fn split(u: &str) -> (Provider, &str) {
        for (p, prefix) in [
            (Provider::Anthropic, "anthropic+"),
            (Provider::Gemini, "gemini+"),
            (Provider::OpenAi, "openai+"),
        ] {
            if let Some(rest) = u.strip_prefix(prefix) {
                return (p, rest);
            }
        }
        (Provider::OpenAi, u)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Provider::OpenAi => "openai",
            Provider::Anthropic => "anthropic",
            Provider::Gemini => "gemini",
        }
    }
}

/// Version of the Anthropic API that requests are written for.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Largest response body translated in one piece (non-streamed answers and errors).
pub const MAX_BUFFERED: usize = 32 * 1024 * 1024;

/// Usage read by the translator, handed to the proxy's accounting.
pub type UsageCell = Arc<Mutex<Option<Usage>>>;

#[derive(Debug, PartialEq)]
pub enum Error {
    /// The endpoint has no translation: the backend is skipped.
    Unsupported,
    /// The request can't be translated: answered with 400.
    Invalid(String),
}

/// A request ready for the provider.
#[derive(Debug)]
pub struct Outbound {
    pub path: String,
    pub body: Vec<u8>,
    pub stream: bool,
    pub include_usage: bool,
}

/// Translates an OpenAI request for `provider`.
pub fn request(
    provider: Provider,
    path: &str,
    body: &[u8],
    max_tokens: u64,
) -> Result<Outbound, Error> {
    let path = path.split('?').next().unwrap_or(path);
    if path != "/v1/chat/completions" {
        return Err(Error::Unsupported);
    }
    let req: Value = serde_json::from_slice(body)
        .map_err(|e| Error::Invalid(format!("request body is not valid JSON: {e}")))?;
    if !req.is_object() {
        return Err(Error::Invalid("request body must be a JSON object".into()));
    }
    let stream = req["stream"].as_bool().unwrap_or(false);
    let include_usage = stream && req["stream_options"]["include_usage"].as_bool() == Some(true);
    let model = req["model"]
        .as_str()
        .filter(|m| !m.is_empty())
        .ok_or_else(|| Error::Invalid("model is required".into()))?;
    let messages = req["messages"]
        .as_array()
        .filter(|m| !m.is_empty())
        .ok_or_else(|| Error::Invalid("messages must be a non-empty array".into()))?;
    let (path, out) = match provider {
        Provider::OpenAi => return Err(Error::Unsupported),
        Provider::Anthropic => (
            "/v1/messages".to_string(),
            to_anthropic(&req, model, messages, max_tokens, stream)?,
        ),
        Provider::Gemini => {
            let m = model.strip_prefix("models/").unwrap_or(model);
            if !m
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            {
                return Err(Error::Invalid(format!("invalid model name {model:?}")));
            }
            let path = if stream {
                format!("/v1beta/models/{m}:streamGenerateContent?alt=sse")
            } else {
                format!("/v1beta/models/{m}:generateContent")
            };
            (path, to_gemini(&req, messages)?)
        }
    };
    Ok(Outbound {
        path,
        body: serde_json::to_vec(&out).unwrap_or_default(),
        stream,
        include_usage,
    })
}

// ───────────────────────────── requests ─────────────────────────────

fn invalid(msg: impl Into<String>) -> Error {
    Error::Invalid(msg.into())
}

/// Text of a message content: a string, or the text parts of an array.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// `data:<mime>;base64,<data>` → (mime, data).
fn data_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let mime = meta.strip_suffix(";base64")?;
    Some((mime, data))
}

/// Content parts of a user or assistant message, in a provider-neutral form.
enum Part {
    Text(String),
    Image(String),
}

fn parts_of(content: &Value) -> Result<Vec<Part>, Error> {
    match content {
        Value::Null => Ok(Vec::new()),
        Value::String(s) => Ok(vec![Part::Text(s.clone())]),
        Value::Array(parts) => parts
            .iter()
            .map(|p| match p["type"].as_str() {
                Some("text") => Ok(Part::Text(p["text"].as_str().unwrap_or("").to_string())),
                Some("image_url") => p["image_url"]["url"]
                    .as_str()
                    .or_else(|| p["image_url"].as_str())
                    .map(|u| Part::Image(u.to_string()))
                    .ok_or_else(|| invalid("image_url part without a url")),
                other => Err(invalid(format!(
                    "content part of type {} can't be translated for this backend",
                    other.unwrap_or("(none)")
                ))),
            })
            .collect(),
        _ => Err(invalid("message content must be a string or an array")),
    }
}

fn arguments(call: &Value) -> Result<Value, Error> {
    let args = call["function"]["arguments"].as_str().unwrap_or("");
    if args.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(args).map_err(|_| invalid("tool call arguments are not valid JSON"))
}

fn stop_list(v: &Value) -> Option<Value> {
    match v {
        Value::String(s) => Some(json!([s])),
        Value::Array(a) if !a.is_empty() => Some(Value::Array(a.clone())),
        _ => None,
    }
}

/// Appends content to the last message when it has the same role, as both Anthropic and
/// Gemini expect turns to alternate.
fn push_turn(turns: &mut Vec<(String, Vec<Value>)>, role: &str, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    match turns.last_mut() {
        Some((r, b)) if r == role => b.extend(blocks),
        _ => turns.push((role.to_string(), blocks)),
    }
}

fn to_anthropic(
    req: &Value,
    model: &str,
    messages: &[Value],
    max_tokens: u64,
    stream: bool,
) -> Result<Value, Error> {
    let mut system: Vec<String> = Vec::new();
    let mut turns: Vec<(String, Vec<Value>)> = Vec::new();
    for m in messages {
        let role = m["role"].as_str().unwrap_or("");
        match role {
            "system" | "developer" => system.push(text_of(&m["content"])),
            "user" | "assistant" => {
                let mut blocks = Vec::new();
                for p in parts_of(&m["content"])? {
                    match p {
                        Part::Text(t) if t.is_empty() => {}
                        Part::Text(t) => blocks.push(json!({"type": "text", "text": t})),
                        Part::Image(u) => blocks.push(match data_url(&u) {
                            Some((mime, data)) => json!({"type": "image", "source": {"type": "base64", "media_type": mime, "data": data}}),
                            None => json!({"type": "image", "source": {"type": "url", "url": u}}),
                        }),
                    }
                }
                if role == "assistant" {
                    for call in m["tool_calls"].as_array().into_iter().flatten() {
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": call["id"].as_str().unwrap_or(""),
                            "name": call["function"]["name"].as_str().unwrap_or(""),
                            "input": arguments(call)?,
                        }));
                    }
                }
                push_turn(&mut turns, role, blocks);
            }
            "tool" => push_turn(
                &mut turns,
                "user",
                vec![json!({
                    "type": "tool_result",
                    "tool_use_id": m["tool_call_id"].as_str().unwrap_or(""),
                    "content": text_of(&m["content"]),
                })],
            ),
            other => return Err(invalid(format!("unsupported message role {other:?}"))),
        }
    }
    let max = req["max_completion_tokens"]
        .as_u64()
        .or_else(|| req["max_tokens"].as_u64())
        .unwrap_or(max_tokens);
    let mut out = Map::new();
    out.insert("model".into(), json!(model));
    out.insert("max_tokens".into(), json!(max));
    out.insert(
        "messages".into(),
        Value::Array(
            turns
                .into_iter()
                .map(|(role, content)| json!({"role": role, "content": content}))
                .collect(),
        ),
    );
    let system: Vec<String> = system.into_iter().filter(|s| !s.is_empty()).collect();
    if !system.is_empty() {
        out.insert("system".into(), json!(system.join("\n\n")));
    }
    if let Some(t) = req["temperature"].as_f64() {
        // OpenAI accepts 0 to 2, Anthropic 0 to 1.
        out.insert("temperature".into(), json!(t.clamp(0.0, 1.0)));
    }
    if let Some(p) = req["top_p"].as_f64() {
        out.insert("top_p".into(), json!(p));
    }
    if let Some(s) = stop_list(&req["stop"]) {
        out.insert("stop_sequences".into(), s);
    }
    if stream {
        out.insert("stream".into(), json!(true));
    }
    if let Some(u) = req["user"].as_str() {
        out.insert("metadata".into(), json!({"user_id": u}));
    }
    let tools: Vec<Value> = req["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["type"] == "function")
        .map(|t| {
            let f = &t["function"];
            let mut tool = json!({
                "name": f["name"],
                "input_schema": if f["parameters"].is_object() { f["parameters"].clone() } else { json!({"type": "object", "properties": {}}) },
            });
            if let Some(d) = f["description"].as_str() {
                tool["description"] = json!(d);
            }
            tool
        })
        .collect();
    if !tools.is_empty() {
        out.insert("tools".into(), Value::Array(tools));
    }
    let mut choice = match &req["tool_choice"] {
        Value::String(s) if s == "none" => Some(json!({"type": "none"})),
        Value::String(s) if s == "required" => Some(json!({"type": "any"})),
        Value::String(s) if s == "auto" => Some(json!({"type": "auto"})),
        Value::Object(o) => o
            .get("function")
            .and_then(|f| f["name"].as_str())
            .map(|n| json!({"type": "tool", "name": n})),
        _ => None,
    };
    if req["parallel_tool_calls"] == json!(false) && out.contains_key("tools") {
        let c = choice.get_or_insert_with(|| json!({"type": "auto"}));
        if c["type"] != "none" {
            c["disable_parallel_tool_use"] = json!(true);
        }
    }
    if let Some(c) = choice {
        out.insert("tool_choice".into(), c);
    }
    Ok(Value::Object(out))
}

/// Gemini accepts a subset of JSON Schema: drops the keywords it refuses.
fn gemini_schema(v: &Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(k, _)| !matches!(k.as_str(), "additionalProperties" | "$schema"))
                .map(|(k, v)| (k.clone(), gemini_schema(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(gemini_schema).collect()),
        other => other.clone(),
    }
}

fn to_gemini(req: &Value, messages: &[Value]) -> Result<Value, Error> {
    let mut system: Vec<String> = Vec::new();
    let mut turns: Vec<(String, Vec<Value>)> = Vec::new();
    // Gemini answers a function call by name, OpenAI by call id.
    let mut names: Vec<(String, String)> = Vec::new();
    for m in messages {
        let role = m["role"].as_str().unwrap_or("");
        match role {
            "system" | "developer" => system.push(text_of(&m["content"])),
            "user" | "assistant" => {
                let mut parts = Vec::new();
                for p in parts_of(&m["content"])? {
                    match p {
                        Part::Text(t) if t.is_empty() => {}
                        Part::Text(t) => parts.push(json!({"text": t})),
                        Part::Image(u) => match data_url(&u) {
                            Some((mime, data)) => parts
                                .push(json!({"inline_data": {"mime_type": mime, "data": data}})),
                            None => {
                                return Err(invalid(
                                    "images for Gemini backends must be data: URLs",
                                ))
                            }
                        },
                    }
                }
                if role == "assistant" {
                    for call in m["tool_calls"].as_array().into_iter().flatten() {
                        let name = call["function"]["name"].as_str().unwrap_or("").to_string();
                        if let Some(id) = call["id"].as_str() {
                            names.push((id.to_string(), name.clone()));
                        }
                        parts.push(
                            json!({"functionCall": {"name": name, "args": arguments(call)?}}),
                        );
                    }
                }
                push_turn(
                    &mut turns,
                    if role == "assistant" { "model" } else { "user" },
                    parts,
                );
            }
            "tool" => {
                let id = m["tool_call_id"].as_str().unwrap_or("");
                let name = names
                    .iter()
                    .rev()
                    .find(|(i, _)| i == id)
                    .map(|(_, n)| n.clone())
                    .or_else(|| m["name"].as_str().map(String::from))
                    .ok_or_else(|| {
                        invalid(format!("tool message {id:?} answers no earlier tool call"))
                    })?;
                let text = text_of(&m["content"]);
                let response = match serde_json::from_str::<Value>(&text) {
                    Ok(v @ Value::Object(_)) => v,
                    Ok(v) => json!({"content": v}),
                    Err(_) => json!({"content": text}),
                };
                push_turn(
                    &mut turns,
                    "user",
                    vec![json!({"functionResponse": {"name": name, "response": response}})],
                );
            }
            other => return Err(invalid(format!("unsupported message role {other:?}"))),
        }
    }
    let mut out = Map::new();
    out.insert(
        "contents".into(),
        Value::Array(
            turns
                .into_iter()
                .map(|(role, parts)| json!({"role": role, "parts": parts}))
                .collect(),
        ),
    );
    let system: Vec<String> = system.into_iter().filter(|s| !s.is_empty()).collect();
    if !system.is_empty() {
        out.insert(
            "systemInstruction".into(),
            json!({"parts": [{"text": system.join("\n\n")}]}),
        );
    }
    let mut gen = Map::new();
    if let Some(t) = req["temperature"].as_f64() {
        gen.insert("temperature".into(), json!(t));
    }
    if let Some(p) = req["top_p"].as_f64() {
        gen.insert("topP".into(), json!(p));
    }
    if let Some(n) = req["max_completion_tokens"]
        .as_u64()
        .or_else(|| req["max_tokens"].as_u64())
    {
        gen.insert("maxOutputTokens".into(), json!(n));
    }
    if let Some(s) = stop_list(&req["stop"]) {
        gen.insert("stopSequences".into(), s);
    }
    match req["response_format"]["type"].as_str() {
        Some("json_object") => {
            gen.insert("responseMimeType".into(), json!("application/json"));
        }
        Some("json_schema") => {
            gen.insert("responseMimeType".into(), json!("application/json"));
            let schema = &req["response_format"]["json_schema"]["schema"];
            if schema.is_object() {
                gen.insert("responseSchema".into(), gemini_schema(schema));
            }
        }
        _ => {}
    }
    if !gen.is_empty() {
        out.insert("generationConfig".into(), Value::Object(gen));
    }
    let decls: Vec<Value> = req["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["type"] == "function")
        .map(|t| {
            let f = &t["function"];
            let mut d = json!({"name": f["name"]});
            if let Some(desc) = f["description"].as_str() {
                d["description"] = json!(desc);
            }
            if f["parameters"].is_object() {
                d["parameters"] = gemini_schema(&f["parameters"]);
            }
            d
        })
        .collect();
    if !decls.is_empty() {
        out.insert("tools".into(), json!([{"functionDeclarations": decls}]));
    }
    let mode = match &req["tool_choice"] {
        Value::String(s) if s == "none" => Some(json!({"mode": "NONE"})),
        Value::String(s) if s == "required" => Some(json!({"mode": "ANY"})),
        Value::String(s) if s == "auto" => Some(json!({"mode": "AUTO"})),
        Value::Object(o) => o
            .get("function")
            .and_then(|f| f["name"].as_str())
            .map(|n| json!({"mode": "ANY", "allowedFunctionNames": [n]})),
        _ => None,
    };
    if let Some(m) = mode {
        out.insert("toolConfig".into(), json!({"functionCallingConfig": m}));
    }
    Ok(Value::Object(out))
}

// ───────────────────────────── responses ─────────────────────────────

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// An id for providers that don't give one.
fn new_id() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!("chatcmpl-{nanos:x}{:x}", N.fetch_add(1, Relaxed))
}

fn anthropic_finish(reason: &str) -> &'static str {
    match reason {
        "max_tokens" => "length",
        "tool_use" => "tool_calls",
        "refusal" => "content_filter",
        _ => "stop",
    }
}

fn gemini_finish(reason: &str, tools: bool) -> &'static str {
    match reason {
        "MAX_TOKENS" => "length",
        "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" | "IMAGE_SAFETY" => {
            "content_filter"
        }
        _ if tools => "tool_calls",
        _ => "stop",
    }
}

fn anthropic_usage(u: &Value) -> Usage {
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    Usage {
        prompt: n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens"),
        completion: n("output_tokens"),
    }
}

fn gemini_usage(u: &Value) -> Usage {
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    Usage {
        prompt: n("promptTokenCount"),
        completion: n("candidatesTokenCount") + n("thoughtsTokenCount"),
    }
}

fn usage_json(u: Usage) -> Value {
    json!({
        "prompt_tokens": u.prompt,
        "completion_tokens": u.completion,
        "total_tokens": u.prompt + u.completion,
    })
}

fn store(cell: &UsageCell, u: Usage) {
    if let Ok(mut c) = cell.lock() {
        *c = Some(u);
    }
}

/// An error answer of the provider, in the OpenAI shape.
pub fn error_body(provider: Provider, status: u16, body: &[u8]) -> Vec<u8> {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let message = v["error"]["message"]
        .as_str()
        .map(String::from)
        .unwrap_or_else(|| {
            let t = String::from_utf8_lossy(body);
            let t = t.trim();
            if t.is_empty() {
                format!("{} backend answered {status}", provider.as_str())
            } else {
                t.chars().take(1000).collect()
            }
        });
    let code = v["error"]["type"]
        .as_str()
        .or_else(|| v["error"]["status"].as_str());
    let kind = match status {
        400 | 413 | 422 => "invalid_request_error",
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        429 => "rate_limit_error",
        _ => "api_error",
    };
    serde_json::to_vec(&json!({"error": {"message": message, "type": kind, "code": code}}))
        .unwrap_or_default()
}

/// A complete (non-streamed) answer of the provider, in the OpenAI shape.
pub fn response_body(provider: Provider, model: &str, body: &[u8], usage: &UsageCell) -> Vec<u8> {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return error_body(provider, 502, b"backend answer is not valid JSON");
    };
    let mut text = String::new();
    let mut calls = Vec::new();
    let (id, model, finish, u) = match provider {
        Provider::Anthropic => {
            for b in v["content"].as_array().into_iter().flatten() {
                match b["type"].as_str() {
                    Some("text") => text.push_str(b["text"].as_str().unwrap_or("")),
                    Some("tool_use") => calls.push(json!({
                        "id": b["id"],
                        "type": "function",
                        "function": {"name": b["name"], "arguments": b["input"].to_string()},
                    })),
                    _ => {}
                }
            }
            (
                v["id"].as_str().map(String::from).unwrap_or_else(new_id),
                v["model"].as_str().unwrap_or(model).to_string(),
                anthropic_finish(v["stop_reason"].as_str().unwrap_or("")),
                anthropic_usage(&v["usage"]),
            )
        }
        _ => {
            let c = &v["candidates"][0];
            for p in c["content"]["parts"].as_array().into_iter().flatten() {
                if p["thought"] == json!(true) {
                    continue;
                }
                if let Some(t) = p["text"].as_str() {
                    text.push_str(t);
                } else if p["functionCall"].is_object() {
                    let fc = &p["functionCall"];
                    calls.push(json!({
                        "id": fc["id"].as_str().map(String::from).unwrap_or_else(|| format!("call_{}", calls.len())),
                        "type": "function",
                        "function": {"name": fc["name"], "arguments": fc["args"].to_string()},
                    }));
                }
            }
            (
                v["responseId"]
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(new_id),
                v["modelVersion"].as_str().unwrap_or(model).to_string(),
                gemini_finish(c["finishReason"].as_str().unwrap_or(""), !calls.is_empty()),
                gemini_usage(&v["usageMetadata"]),
            )
        }
    };
    store(usage, u);
    let mut message = json!({
        "role": "assistant",
        "content": if text.is_empty() && !calls.is_empty() { Value::Null } else { json!(text) },
    });
    if !calls.is_empty() {
        message["tool_calls"] = Value::Array(calls);
    }
    serde_json::to_vec(&json!({
        "id": id,
        "object": "chat.completion",
        "created": now(),
        "model": model,
        "choices": [{"index": 0, "message": message, "finish_reason": finish}],
        "usage": usage_json(u),
    }))
    .unwrap_or_default()
}

/// Translates a provider's event stream into OpenAI chunks, one piece at a time.
pub struct Stream {
    provider: Provider,
    buf: Vec<u8>,
    id: String,
    model: String,
    created: u64,
    include_usage: bool,
    usage: Usage,
    cell: UsageCell,
    started: bool,
    finish: Option<&'static str>,
    /// Anthropic content block index → OpenAI tool call index.
    blocks: Vec<(u64, usize)>,
    tools: usize,
    done: bool,
}

impl Stream {
    pub fn new(provider: Provider, model: &str, include_usage: bool, cell: UsageCell) -> Self {
        Self {
            provider,
            buf: Vec::new(),
            id: new_id(),
            model: model.to_string(),
            created: now(),
            include_usage,
            usage: Usage::default(),
            cell,
            started: false,
            finish: None,
            blocks: Vec::new(),
            tools: 0,
            done: false,
        }
    }

    fn chunk(&self, out: &mut Vec<u8>, delta: Value, finish: Option<&str>) {
        let v = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        });
        out.extend_from_slice(b"data: ");
        out.extend_from_slice(v.to_string().as_bytes());
        out.extend_from_slice(b"\n\n");
    }

    fn start(&mut self, out: &mut Vec<u8>) {
        if !self.started {
            self.started = true;
            self.chunk(out, json!({"role": "assistant", "content": ""}), None);
        }
    }

    /// Bytes from the provider in, OpenAI events out.
    pub fn push(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        if self.done {
            return out;
        }
        self.buf
            .extend(data.iter().copied().filter(|b| *b != b'\r'));
        while let Some(pos) = self.buf.windows(2).position(|w| w == b"\n\n") {
            let event: Vec<u8> = self.buf.drain(..pos + 2).collect();
            let payload: Vec<&[u8]> = event
                .split(|b| *b == b'\n')
                .filter_map(|l| l.strip_prefix(b"data:"))
                .map(|l| l.strip_prefix(b" ").unwrap_or(l))
                .collect();
            if payload.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_slice::<Value>(&payload.join(&b'\n')) else {
                continue;
            };
            match self.provider {
                Provider::Anthropic => self.anthropic(&v, &mut out),
                _ => self.gemini(&v, &mut out),
            }
            if self.done {
                break;
            }
        }
        out
    }

    /// The provider's stream ended: closes the OpenAI stream if the provider didn't.
    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        if !self.done {
            if !self.buf.is_empty() {
                let rest = std::mem::take(&mut self.buf);
                out = self.push(&[rest.as_slice(), b"\n\n"].concat());
            }
            if !self.done {
                self.close(&mut out);
            }
        }
        out
    }

    fn close(&mut self, out: &mut Vec<u8>) {
        self.start(out);
        let finish = self.finish.unwrap_or("stop");
        self.chunk(out, json!({}), Some(finish));
        if self.include_usage {
            let v = json!({
                "id": self.id,
                "object": "chat.completion.chunk",
                "created": self.created,
                "model": self.model,
                "choices": [],
                "usage": usage_json(self.usage),
            });
            out.extend_from_slice(format!("data: {v}\n\n").as_bytes());
        }
        out.extend_from_slice(b"data: [DONE]\n\n");
        store(&self.cell, self.usage);
        self.done = true;
    }

    fn error(&mut self, v: &Value, out: &mut Vec<u8>) {
        let e = json!({"error": {
            "message": v["error"]["message"].as_str().unwrap_or("backend error during the stream"),
            "type": "api_error",
            "code": v["error"]["type"].as_str().or_else(|| v["error"]["status"].as_str()),
        }});
        out.extend_from_slice(format!("data: {e}\n\ndata: [DONE]\n\n").as_bytes());
        store(&self.cell, self.usage);
        self.done = true;
    }

    fn anthropic(&mut self, v: &Value, out: &mut Vec<u8>) {
        match v["type"].as_str().unwrap_or("") {
            "message_start" => {
                let m = &v["message"];
                if let Some(id) = m["id"].as_str() {
                    self.id = id.to_string();
                }
                if let Some(model) = m["model"].as_str() {
                    self.model = model.to_string();
                }
                self.usage = anthropic_usage(&m["usage"]);
                self.start(out);
            }
            "content_block_start" => {
                self.start(out);
                let b = &v["content_block"];
                let index = v["index"].as_u64().unwrap_or(0);
                match b["type"].as_str() {
                    Some("tool_use") => {
                        let t = self.tools;
                        self.tools += 1;
                        self.blocks.push((index, t));
                        self.chunk(
                            out,
                            json!({"tool_calls": [{"index": t, "id": b["id"], "type": "function", "function": {"name": b["name"], "arguments": ""}}]}),
                            None,
                        );
                    }
                    Some("text") => {
                        if let Some(t) = b["text"].as_str().filter(|t| !t.is_empty()) {
                            self.chunk(out, json!({"content": t}), None);
                        }
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let d = &v["delta"];
                match d["type"].as_str() {
                    Some("text_delta") => self.chunk(out, json!({"content": d["text"]}), None),
                    Some("input_json_delta") => {
                        let index = v["index"].as_u64().unwrap_or(0);
                        if let Some((_, t)) = self.blocks.iter().find(|(i, _)| *i == index) {
                            self.chunk(
                                out,
                                json!({"tool_calls": [{"index": t, "function": {"arguments": d["partial_json"]}}]}),
                                None,
                            );
                        }
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(r) = v["delta"]["stop_reason"].as_str() {
                    self.finish = Some(anthropic_finish(r));
                }
                let u = &v["usage"];
                if let Some(n) = u["output_tokens"].as_u64() {
                    self.usage.completion = n;
                }
                if u["input_tokens"].is_u64() {
                    self.usage.prompt = anthropic_usage(u).prompt;
                }
            }
            "message_stop" => self.close(out),
            "error" => self.error(v, out),
            _ => {}
        }
    }

    fn gemini(&mut self, v: &Value, out: &mut Vec<u8>) {
        if v["error"].is_object() {
            return self.error(v, out);
        }
        self.start(out);
        if let Some(id) = v["responseId"].as_str() {
            self.id = id.to_string();
        }
        if let Some(m) = v["modelVersion"].as_str() {
            self.model = m.to_string();
        }
        let c = &v["candidates"][0];
        for p in c["content"]["parts"].as_array().into_iter().flatten() {
            if p["thought"] == json!(true) {
                continue;
            }
            if let Some(t) = p["text"].as_str() {
                if !t.is_empty() {
                    self.chunk(out, json!({"content": t}), None);
                }
            } else if p["functionCall"].is_object() {
                let fc = &p["functionCall"];
                let t = self.tools;
                self.tools += 1;
                let id = fc["id"]
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(|| format!("call_{t}"));
                self.chunk(
                    out,
                    json!({"tool_calls": [{"index": t, "id": id, "type": "function", "function": {"name": fc["name"], "arguments": fc["args"].to_string()}}]}),
                    None,
                );
            }
        }
        if v["usageMetadata"].is_object() {
            self.usage = gemini_usage(&v["usageMetadata"]);
        }
        if let Some(r) = c["finishReason"].as_str() {
            self.finish = Some(gemini_finish(r, self.tools > 0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell() -> UsageCell {
        Arc::new(Mutex::new(None))
    }

    fn body(out: &Outbound) -> Value {
        serde_json::from_slice(&out.body).unwrap()
    }

    #[test]
    fn provider_prefixes() {
        assert_eq!(
            Provider::split("anthropic+https://api.anthropic.com"),
            (Provider::Anthropic, "https://api.anthropic.com")
        );
        assert_eq!(Provider::split("gemini+http://x").0, Provider::Gemini);
        assert_eq!(
            Provider::split("openai+http://x"),
            (Provider::OpenAi, "http://x")
        );
        assert_eq!(Provider::split("http://x"), (Provider::OpenAi, "http://x"));
    }

    #[test]
    fn only_chat_completions_is_translated() {
        let b = br#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#;
        assert_eq!(
            request(Provider::Anthropic, "/v1/embeddings", b, 4096).unwrap_err(),
            Error::Unsupported
        );
        assert!(request(Provider::Anthropic, "/v1/chat/completions?x=1", b, 4096).is_ok());
        assert!(matches!(
            request(Provider::Anthropic, "/v1/chat/completions", b"nope", 4096),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            request(
                Provider::Gemini,
                "/v1/chat/completions",
                br#"{"model":"../x","messages":[{"role":"user","content":"a"}]}"#,
                4096
            ),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn anthropic_request() {
        let req = br#"{
            "model": "claude-sonnet-4-5",
            "messages": [
                {"role": "system", "content": "Be brief."},
                {"role": "user", "content": [{"type": "text", "text": "What is in this image?"},
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}]},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "look", "arguments": "{\"x\":1}"}}]},
                {"role": "tool", "tool_call_id": "call_1", "content": "a cat"},
                {"role": "user", "content": "Thanks"}
            ],
            "temperature": 1.5, "stop": "END", "stream": true,
            "stream_options": {"include_usage": true},
            "tools": [{"type": "function", "function": {"name": "look", "description": "Look", "parameters": {"type": "object"}}}],
            "tool_choice": "required", "parallel_tool_calls": false
        }"#;
        let out = request(Provider::Anthropic, "/v1/chat/completions", req, 4096).unwrap();
        assert_eq!(out.path, "/v1/messages");
        assert!(out.stream && out.include_usage);
        let b = body(&out);
        assert_eq!(b["system"], "Be brief.");
        assert_eq!(b["max_tokens"], 4096);
        assert_eq!(b["temperature"], 1.0);
        assert_eq!(b["stop_sequences"], json!(["END"]));
        assert_eq!(b["stream"], true);
        assert_eq!(
            b["tool_choice"],
            json!({"type": "any", "disable_parallel_tool_use": true})
        );
        assert_eq!(b["tools"][0]["input_schema"], json!({"type": "object"}));
        let m = b["messages"].as_array().unwrap();
        // The tool result and the next user message are one user turn.
        assert_eq!(m.len(), 3);
        assert_eq!(m[0]["content"][1]["source"]["media_type"], "image/png");
        assert_eq!(m[1]["content"][0]["type"], "tool_use");
        assert_eq!(m[1]["content"][0]["input"], json!({"x": 1}));
        assert_eq!(m[2]["role"], "user");
        assert_eq!(m[2]["content"][0]["tool_use_id"], "call_1");
        assert_eq!(m[2]["content"][1]["text"], "Thanks");
    }

    #[test]
    fn gemini_request() {
        let req = br#"{
            "model": "gemini-2.5-flash",
            "messages": [
                {"role": "developer", "content": "Be brief."},
                {"role": "user", "content": "Weather in Paris?"},
                {"role": "assistant", "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "weather", "arguments": "{\"city\":\"Paris\"}"}}]},
                {"role": "tool", "tool_call_id": "c1", "content": "{\"temp\": 12}"}
            ],
            "max_tokens": 100, "response_format": {"type": "json_object"},
            "tools": [{"type": "function", "function": {"name": "weather", "parameters": {"type": "object", "additionalProperties": false, "properties": {"city": {"type": "string"}}}}}],
            "tool_choice": {"type": "function", "function": {"name": "weather"}}
        }"#;
        let out = request(Provider::Gemini, "/v1/chat/completions", req, 4096).unwrap();
        assert_eq!(out.path, "/v1beta/models/gemini-2.5-flash:generateContent");
        let b = body(&out);
        assert_eq!(b["systemInstruction"]["parts"][0]["text"], "Be brief.");
        assert_eq!(b["generationConfig"]["maxOutputTokens"], 100);
        assert_eq!(
            b["generationConfig"]["responseMimeType"],
            "application/json"
        );
        let c = b["contents"].as_array().unwrap();
        assert_eq!(c[1]["role"], "model");
        assert_eq!(c[1]["parts"][0]["functionCall"]["args"]["city"], "Paris");
        assert_eq!(c[2]["parts"][0]["functionResponse"]["name"], "weather");
        assert_eq!(c[2]["parts"][0]["functionResponse"]["response"]["temp"], 12);
        let decl = &b["tools"][0]["functionDeclarations"][0];
        assert!(decl["parameters"].get("additionalProperties").is_none());
        assert_eq!(
            b["toolConfig"]["functionCallingConfig"]["allowedFunctionNames"],
            json!(["weather"])
        );
        let s = request(
            Provider::Gemini,
            "/v1/chat/completions",
            br#"{"model":"models/gemini-2.5-pro","stream":true,"messages":[{"role":"user","content":"a"}]}"#,
            4096,
        )
        .unwrap();
        assert_eq!(
            s.path,
            "/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse"
        );
    }

    #[test]
    fn anthropic_response() {
        let c = cell();
        let out = response_body(
            Provider::Anthropic,
            "claude",
            br#"{"id":"msg_1","type":"message","model":"claude-sonnet-4-5","content":[{"type":"text","text":"Let me check."},{"type":"tool_use","id":"tu_1","name":"look","input":{"x":1}}],"stop_reason":"tool_use","usage":{"input_tokens":10,"cache_read_input_tokens":5,"output_tokens":7}}"#,
            &c,
        );
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["object"], "chat.completion");
        assert_eq!(v["id"], "msg_1");
        assert_eq!(v["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(v["choices"][0]["message"]["content"], "Let me check.");
        let call = &v["choices"][0]["message"]["tool_calls"][0];
        assert_eq!(call["function"]["arguments"], "{\"x\":1}");
        assert_eq!(v["usage"]["prompt_tokens"], 15);
        assert_eq!(
            c.lock().unwrap().unwrap(),
            Usage {
                prompt: 15,
                completion: 7
            }
        );
    }

    #[test]
    fn gemini_response() {
        let c = cell();
        let out = response_body(
            Provider::Gemini,
            "gemini-2.5-flash",
            br#"{"candidates":[{"content":{"role":"model","parts":[{"text":"thinking","thought":true},{"text":"Hello"}]},"finishReason":"MAX_TOKENS"}],"usageMetadata":{"promptTokenCount":4,"candidatesTokenCount":2,"thoughtsTokenCount":3}}"#,
            &c,
        );
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["choices"][0]["message"]["content"], "Hello");
        assert_eq!(v["choices"][0]["finish_reason"], "length");
        assert_eq!(v["model"], "gemini-2.5-flash");
        assert_eq!(v["usage"]["completion_tokens"], 5);
    }

    #[test]
    fn errors_take_the_openai_shape() {
        let a = error_body(
            Provider::Anthropic,
            400,
            br#"{"type":"error","error":{"type":"invalid_request_error","message":"max_tokens: too large"}}"#,
        );
        let v: Value = serde_json::from_slice(&a).unwrap();
        assert_eq!(v["error"]["message"], "max_tokens: too large");
        assert_eq!(v["error"]["type"], "invalid_request_error");
        let g = error_body(
            Provider::Gemini,
            403,
            br#"{"error":{"code":403,"message":"API key not valid","status":"PERMISSION_DENIED"}}"#,
        );
        let v: Value = serde_json::from_slice(&g).unwrap();
        assert_eq!(v["error"]["code"], "PERMISSION_DENIED");
        assert_eq!(v["error"]["type"], "permission_error");
        let v: Value = serde_json::from_slice(&error_body(Provider::Gemini, 500, b"")).unwrap();
        assert_eq!(v["error"]["message"], "gemini backend answered 500");
    }

    fn events(out: &[u8]) -> Vec<Value> {
        String::from_utf8_lossy(out)
            .split("\n\n")
            .filter_map(|e| e.strip_prefix("data: "))
            .filter(|d| *d != "[DONE]")
            .map(|d| serde_json::from_str(d).unwrap())
            .collect()
    }

    #[test]
    fn anthropic_stream() {
        let c = cell();
        let mut s = Stream::new(Provider::Anthropic, "claude", true, c.clone());
        let input = "event: message_start\r\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_9\",\"model\":\"claude-x\",\"usage\":{\"input_tokens\":12,\"output_tokens\":1}}}\r\n\r\n\
event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: ping\ndata: {\"type\":\"ping\"}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hel\"}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"lo\"}}\n\n\
event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"look\",\"input\":{}}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"x\\\":\"}}\n\n\
event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":20}}\n\n\
event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
        // Fed in small pieces, as the network would.
        let mut out = Vec::new();
        for piece in input.as_bytes().chunks(7) {
            out.extend(s.push(piece));
        }
        out.extend(s.finish());
        assert!(out.ends_with(b"data: [DONE]\n\n"));
        let ev = events(&out);
        assert_eq!(ev[0]["choices"][0]["delta"]["role"], "assistant");
        assert_eq!(ev[0]["id"], "msg_9");
        let text: String = ev
            .iter()
            .filter_map(|e| e["choices"][0]["delta"]["content"].as_str())
            .collect();
        assert_eq!(text, "Hello");
        let tool = ev
            .iter()
            .find(|e| e["choices"][0]["delta"]["tool_calls"][0]["id"] == "tu_1")
            .unwrap();
        assert_eq!(tool["choices"][0]["delta"]["tool_calls"][0]["index"], 0);
        let finish = ev
            .iter()
            .find_map(|e| e["choices"][0]["finish_reason"].as_str())
            .unwrap();
        assert_eq!(finish, "tool_calls");
        let last = ev.last().unwrap();
        assert_eq!(last["choices"], json!([]));
        assert_eq!(last["usage"]["total_tokens"], 32);
        assert_eq!(c.lock().unwrap().unwrap().completion, 20);
    }

    #[test]
    fn gemini_stream_without_usage_chunk() {
        let c = cell();
        let mut s = Stream::new(Provider::Gemini, "gemini-2.5-flash", false, c.clone());
        let mut out = s.push(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hi\"}],\"role\":\"model\"}}],\"usageMetadata\":{\"promptTokenCount\":3}}\r\n\r\ndata: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\" there\"}],\"role\":\"model\"},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":3,\"candidatesTokenCount\":2}}");
        out.extend(s.finish());
        let ev = events(&out);
        let text: String = ev
            .iter()
            .filter_map(|e| e["choices"][0]["delta"]["content"].as_str())
            .collect();
        assert_eq!(text, "Hi there");
        assert_eq!(ev.last().unwrap()["choices"][0]["finish_reason"], "stop");
        assert!(ev.iter().all(|e| e.get("usage").is_none()));
        assert_eq!(
            c.lock().unwrap().unwrap(),
            Usage {
                prompt: 3,
                completion: 2
            }
        );
    }

    #[test]
    fn stream_errors_are_forwarded() {
        let mut s = Stream::new(Provider::Anthropic, "claude", false, cell());
        let out = s.push(b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n");
        let ev = events(&out);
        assert_eq!(ev[0]["error"]["message"], "Overloaded");
        assert!(out.ends_with(b"data: [DONE]\n\n"));
        assert!(s.finish().is_empty());
    }
}
