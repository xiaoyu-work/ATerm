//! Talks to a model: Yu OS's own through its SDK, or any server that speaks
//! OpenAI's chat format.

use std::{
    io::{BufRead, BufReader},
    time::Duration,
};

use aterm_term::config::Ai;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub input: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Outcome {
    pub text: String,
    pub failed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Turn {
    User(String),
    Assistant {
        text: String,
        calls: Vec<Call>,
        results: Vec<Outcome>,
        /// What the provider wants back untouched.
        state: Option<String>,
    },
}

impl Turn {
    pub fn size(&self) -> usize {
        self.plain().len()
    }

    /// The turn as text, for a model that only gets to read about it.
    pub fn plain(&self) -> String {
        match self {
            Self::User(text) => format!("User: {text}"),
            Self::Assistant { text, calls, results, .. } => {
                let mut out = format!("Assistant: {text}");
                for (call, result) in calls.iter().zip(results) {
                    out.push_str(&format!("\n[called {} {}]\n{}", call.name, call.input, crate::tools::clip(&result.text, 4000)));
                }
                out
            }
        }
    }
}

pub struct Reply {
    pub text: String,
    pub calls: Vec<Call>,
    pub state: Option<String>,
}

pub struct Failure {
    pub message: String,
    /// Worth trying again.
    pub passing: bool,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self { message, passing: false }
    }
}

pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

/// What the chosen provider offers.
pub fn list(ai: &Ai) -> Result<Vec<String>, String> {
    let Model::Server { url, key, azure: None, agent, .. } = Model::new(ai, false) else {
        return Ok(Vec::new());
    };
    let mut request = agent.get(&format!("{url}/models"));
    if !key.is_empty() {
        // Anthropic lists its models only through its own header.
        request = request.header("authorization", format!("Bearer {key}")).header("x-api-key", &key).header("anthropic-version", "2023-06-01");
    }
    let mut response = request.call().map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(response.status().to_string());
    }
    let body: Value = response.body_mut().read_json().map_err(|error| error.to_string())?;
    let mut names: Vec<String> = body["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|model| Some(model["id"].as_str()?.trim_start_matches("models/").to_owned()))
        .collect();
    names.sort();
    Ok(names)
}

pub enum Model {
    #[cfg(target_os = "linux")]
    YuOs,
    Server { url: String, key: String, model: String, azure: Option<String>, agent: ureq::Agent },
}

impl Model {
    pub fn new(ai: &Ai, on_yuos: bool) -> Self {
        #[cfg(target_os = "linux")]
        if on_yuos {
            return Self::YuOs;
        }
        let _ = on_yuos;
        let known = crate::provider(&ai.provider);
        let pick = |own: &str, usual: &str| if own.is_empty() { usual.to_owned() } else { own.to_owned() };
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(180)))
            .http_status_as_error(false)
            .build();
        Self::Server {
            url: pick(&ai.base_url, known.url).trim_end_matches('/').to_owned(),
            key: ai.keys.get(&ai.provider).cloned().unwrap_or_default(),
            model: pick(&ai.model, known.model),
            azure: (known.name == "azure").then(|| ai.api_version.clone()),
            agent: config.into(),
        }
    }

    /// How much conversation fits before it needs a summary, in bytes.
    pub fn room(&self) -> usize {
        match self {
            #[cfg(target_os = "linux")]
            Self::YuOs => 90_000,
            Self::Server { .. } => 300_000,
        }
    }

    pub fn chat(
        &mut self,
        system: &str,
        turns: &[Turn],
        tools: &[Tool],
        hear: &mut dyn FnMut(&str),
    ) -> Result<Reply, Failure> {
        match self {
            #[cfg(target_os = "linux")]
            Self::YuOs => yuos(system, turns, tools, hear),
            Self::Server { url, key, model, azure, agent } => {
                let mut messages = vec![json!({"role": "system", "content": system})];
                for turn in turns {
                    match turn {
                        Turn::User(text) => messages.push(json!({"role": "user", "content": text})),
                        Turn::Assistant { text, calls, results, .. } => {
                            let mut message = json!({"role": "assistant", "content": text});
                            if !calls.is_empty() {
                                message["tool_calls"] = calls.iter().map(|call| json!({
                                    "id": call.id, "type": "function",
                                    "function": {"name": call.name, "arguments": call.input.to_string()},
                                })).collect();
                            }
                            messages.push(message);
                            for (call, result) in calls.iter().zip(results) {
                                messages.push(json!({"role": "tool", "tool_call_id": call.id, "content": result.text}));
                            }
                        }
                    }
                }
                let mut body = json!({"model": model, "messages": messages, "stream": true});
                if !tools.is_empty() {
                    body["tools"] = tools.iter().map(|tool| json!({
                        "type": "function",
                        "function": {"name": tool.name, "description": tool.description, "parameters": tool.parameters},
                    })).collect();
                }
                let address = match azure {
                    Some(version) => format!("{url}/chat/completions?api-version={version}"),
                    None => format!("{url}/chat/completions"),
                };
                let mut request = agent.post(&address).header("accept", "text/event-stream");
                if azure.is_some() {
                    request = request.header("api-key", key.as_str());
                } else if !key.is_empty() {
                    request = request.header("authorization", format!("Bearer {key}"));
                }
                let response = request.send_json(&body).map_err(|error| Failure { message: error.to_string(), passing: true })?;
                stream(response, hear)
            }
        }
    }
}

/// Read a streamed reply, piecing tool calls together as they come.
fn stream(mut response: ureq::http::Response<ureq::Body>, hear: &mut dyn FnMut(&str)) -> Result<Reply, Failure> {
    let status = response.status().as_u16();
    if status >= 400 {
        let body = response.body_mut().read_to_string().unwrap_or_default();
        let told = serde_json::from_str::<Value>(&body).ok().and_then(|body| {
            let body = if body.is_array() { body[0].clone() } else { body };
            body["error"]["message"].as_str().or(body["error"].as_str()).map(str::to_owned)
        });
        let message = format!("{status} · {}", told.unwrap_or_else(|| crate::tools::clip(&body, 400)));
        return Err(Failure { message, passing: status == 429 || status >= 500 });
    }
    let mut reply = Reply { text: String::new(), calls: Vec::new(), state: None };
    let mut arguments: Vec<String> = Vec::new();
    for line in BufReader::new(response.body_mut().as_reader()).lines() {
        let line = line.map_err(|error| Failure { message: error.to_string(), passing: true })?;
        let Some(data) = line.strip_prefix("data:").map(str::trim) else { continue };
        if data == "[DONE]" {
            break;
        }
        let chunk: Value = serde_json::from_str(data).map_err(|error| error.to_string())?;
        if let Some(message) = chunk["error"]["message"].as_str() {
            return Err(message.to_owned().into());
        }
        let delta = &chunk["choices"][0]["delta"];
        if let Some(text) = delta["content"].as_str().filter(|text| !text.is_empty()) {
            reply.text.push_str(text);
            hear(text);
        }
        for call in delta["tool_calls"].as_array().into_iter().flatten() {
            let index = call["index"].as_u64().map_or(reply.calls.len(), |index| index as usize);
            while reply.calls.len() <= index {
                let id = format!("call_{}", reply.calls.len());
                reply.calls.push(Call { id, name: String::new(), input: Value::Null });
                arguments.push(String::new());
            }
            if let Some(id) = call["id"].as_str().filter(|id| !id.is_empty()) {
                reply.calls[index].id = id.to_owned();
            }
            if let Some(name) = call["function"]["name"].as_str() {
                reply.calls[index].name.push_str(name);
            }
            arguments[index].push_str(call["function"]["arguments"].as_str().unwrap_or_default());
        }
    }
    for (call, text) in reply.calls.iter_mut().zip(arguments) {
        // Broken arguments go back to the model as an error from the tool.
        call.input = if text.trim().is_empty() { json!({}) } else { serde_json::from_str(&text).unwrap_or(Value::Null) };
    }
    reply.calls.retain(|call| !call.name.is_empty());
    Ok(reply)
}

#[cfg(target_os = "linux")]
fn yuos(system: &str, turns: &[Turn], tools: &[Tool], hear: &mut dyn FnMut(&str)) -> Result<Reply, Failure> {
    use yuos_sdk::{
        ai::{self, AiError, ChatOpts},
        generated::{AiAppTool, AiChatToolCall, AiChatToolResult, AiToolTurn},
    };
    const MOST_TURNS: usize = 16;

    // One request carries one prompt and the tool turns that followed it.
    let newest = turns.iter().rposition(|turn| matches!(turn, Turn::User(_))).unwrap_or(0);
    let from = turns.len().saturating_sub(MOST_TURNS).max(newest + 1).min(turns.len());
    let mut prompt = String::new();
    if from > 1 {
        let earlier: Vec<String> = turns[..newest].iter().chain(&turns[(newest + 1).min(from)..from]).map(Turn::plain).collect();
        if !earlier.is_empty() {
            prompt = format!("<conversation_so_far>\n{}\n</conversation_so_far>\n\n", crate::tools::clip(&earlier.join("\n\n"), 90_000));
        }
    }
    if let Some(Turn::User(text)) = turns.get(newest) {
        prompt.push_str(&crate::tools::clip(text, 30_000));
    }
    let tool_turns: Vec<AiToolTurn> = turns[from..]
        .iter()
        .filter_map(|turn| match turn {
            Turn::Assistant { text, calls, results, state } if !calls.is_empty() => Some(AiToolTurn {
                text: Some(text.clone()).filter(|text| !text.is_empty()),
                calls: calls
                    .iter()
                    .map(|call| AiChatToolCall { id: call.id.clone(), name: call.name.clone(), input: call.input.clone() })
                    .collect(),
                results: calls
                    .iter()
                    .zip(results)
                    .map(|(call, result)| AiChatToolResult {
                        id: call.id.clone(),
                        content: result.text.clone(),
                        is_error: result.failed.then_some(true),
                    })
                    .collect(),
                provider_state: state.clone(),
            }),
            _ => None,
        })
        .collect();
    let functions = tools
        .iter()
        .map(|tool| AiAppTool {
            name: tool.name.into(),
            description: tool.description.into(),
            parameters: tool.parameters.clone(),
        })
        .collect::<Vec<_>>();
    let mut options = ChatOpts::default().origin("external-content").system(system);
    if !functions.is_empty() {
        options = options.functions(functions);
    }
    if !tool_turns.is_empty() {
        options = options.tool_turns(tool_turns);
    }
    let reply = ai::chat_stream(&prompt, options, |text| hear(text)).map_err(|error| Failure {
        passing: matches!(error, AiError::Unavailable(_)),
        message: error.to_string(),
    })?;
    let calls = reply.output.tool_calls.into_iter().map(|call| Call { id: call.id, name: call.name, input: call.input });
    Ok(Reply { text: reply.output.text, calls: calls.collect(), state: reply.output.provider_state })
}
