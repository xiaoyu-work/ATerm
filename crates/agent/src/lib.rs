//! The agent behind ATerm's `@`.
//!
//! It runs as an ordinary program in the terminal that called it, so its words
//! scroll, wrap and copy like any other output. ATerm only draws the card
//! around them and the buttons that answer it.

mod model;
mod prompt;
mod safety;
mod screen;
mod tools;

use std::{error::Error, path::PathBuf, time::Duration};

use aterm_term::{
    Paths,
    config::{Ai, Config},
};
use serde::{Deserialize, Serialize};

pub use model::list as models;
use model::{Model, Turn};
use screen::Screen;
use tools::Tools;

/// What the terminal hands over with a question.
#[derive(Serialize, Deserialize)]
pub struct Question {
    pub shown: String,
    pub question: String,
    pub cwd: Option<PathBuf>,
    pub blocks: Vec<Command>,
    pub tail: String,
    /// Whether the window found itself on Yu OS; the shell may see it differently.
    pub on_yuos: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Command {
    pub command: String,
    pub output: String,
    pub code: Option<i32>,
    pub cwd: Option<PathBuf>,
}

pub struct Provider {
    pub name: &'static str,
    pub url: &'static str,
    pub model: &'static str,
    pub needs_key: bool,
}

const fn provider_at(name: &'static str, url: &'static str, model: &'static str, needs_key: bool) -> Provider {
    Provider { name, url, model, needs_key }
}

/// Everything that speaks OpenAI's chat format.
pub const PROVIDERS: [Provider; 9] = [
    provider_at("openai", "https://api.openai.com/v1", "gpt-4.1", true),
    provider_at("anthropic", "https://api.anthropic.com/v1", "claude-sonnet-4-20250514", true),
    provider_at("gemini", "https://generativelanguage.googleapis.com/v1beta/openai", "gemini-2.5-flash", true),
    provider_at("deepseek", "https://api.deepseek.com/v1", "deepseek-chat", true),
    provider_at("kimi", "https://api.moonshot.ai/v1", "moonshot-v1-128k", true),
    provider_at("minimax", "https://api.minimax.io/v1", "MiniMax-Text-01", true),
    provider_at("azure", "https://<resource>.openai.azure.com/openai/deployments/<deployment>", "gpt-4.1", true),
    provider_at("ollama", "http://localhost:11434/v1", "llama3.2", false),
    provider_at("custom", "https://", "", true),
];

impl Provider {
    pub fn label(&self) -> &'static str {
        match self.name {
            "openai" => "OpenAI",
            "anthropic" => "Claude",
            "gemini" => "Gemini",
            "deepseek" => "DeepSeek",
            "kimi" => "Kimi",
            "minimax" => "MiniMax",
            "azure" => "Azure",
            "ollama" => "Ollama",
            _ => "OpenAI API",
        }
    }
}

pub fn provider(name: &str) -> &'static Provider {
    PROVIDERS.iter().find(|provider| provider.name == name).unwrap_or(&PROVIDERS[0])
}

/// Yu OS answers for every App itself; nothing needs setting up there.
pub fn on_yuos() -> bool {
    #[cfg(target_os = "linux")]
    {
        let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        let is_yuos = release.lines().any(|line| matches!(line, "ID=yuos" | "ID=\"yuos\""));
        is_yuos && (aterm_term::shell::which("yu").is_some() || std::path::Path::new("/usr/local/bin/yu").exists())
    }
    #[cfg(not(target_os = "linux"))]
    false
}

/// Whether the chosen provider has what it needs.
pub fn ready(ai: &Ai) -> bool {
    let known = provider(&ai.provider);
    let key = !known.needs_key || ai.keys.get(&ai.provider).is_some_and(|key| !key.is_empty());
    let own_address = !matches!(known.name, "azure" | "custom") || !ai.base_url.is_empty();
    key && own_address
}

/// What a terminal's conversation keeps between questions.
#[derive(Default, Serialize, Deserialize)]
struct Session {
    turns: Vec<Turn>,
    allowed: Vec<String>,
    planning: bool,
}

const MOST_ROUNDS: usize = 100;

pub fn run(paths: &Paths, id: &str) -> Result<(), Box<dyn Error>> {
    let dir = PathBuf::from(std::env::var_os("ATERM_DIR").ok_or("this only works inside ATerm")?);
    let request = dir.join(format!("{id}.json"));
    let question: Question = serde_json::from_slice(&std::fs::read(&request)?)?;
    std::fs::remove_file(&request)?;
    let config = Config::load(paths)?;

    let saved = dir.join("session.json");
    let mut session: Session =
        std::fs::read(&saved).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
    let cwd = question.cwd.clone().or_else(|| std::env::current_dir().ok()).unwrap_or_default();
    let mut screen = Screen::begin(&question.shown)?;
    let mut model = Model::new(&config.ai, question.on_yuos);
    let mut tools = Tools::new(cwd.clone(), paths.config.clone(), std::mem::take(&mut session.allowed), session.planning);

    session.turns.push(Turn::User(prompt::question(&question)));
    let mut repeated = 0;
    let mut last = String::new();
    for _ in 0..MOST_ROUNDS {
        shorten(&mut model, &mut session.turns, &mut screen);
        let system = prompt::system(&cwd, &paths.config, tools.planning);
        let reply = answer(&mut model, &system, &session.turns, &mut screen);
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => {
                screen.problem(&error);
                break;
            }
        };
        screen.finish_text();
        let done = reply.calls.is_empty();
        let signature = format!("{:?}", reply.calls.iter().map(|call| (&call.name, call.input.to_string())).collect::<Vec<_>>());
        repeated = if !done && signature == last { repeated + 1 } else { 0 };
        last = signature;
        let mut results = Vec::with_capacity(reply.calls.len());
        for call in &reply.calls {
            results.push(tools.run(call, &mut screen));
        }
        session.turns.push(Turn::Assistant { text: reply.text, calls: reply.calls, results, state: reply.state });
        (session.allowed, session.planning) = (tools.allowed.clone(), tools.planning);
        aterm_term::config::write_private(&saved, &serde_json::to_vec(&session)?)?;
        if done {
            break;
        }
        if repeated >= 3 {
            screen.problem(screen::tr("The model keeps repeating the same step, so it was stopped.", "模型一直在重复同一步，已停下。"));
            break;
        }
    }
    screen.end();
    Ok(())
}

/// Ask once, and again when the connection gave out before anything arrived.
fn answer(model: &mut Model, system: &str, turns: &[Turn], screen: &mut Screen) -> Result<model::Reply, String> {
    let mut wait = Duration::from_secs(1);
    let mut tries = 0;
    loop {
        screen.think();
        let mut heard = false;
        let result = model.chat(system, turns, &tools::definitions(), &mut |text| {
            heard = true;
            screen.text(text);
        });
        screen.rest();
        match result {
            Ok(reply) => return Ok(reply),
            Err(error) if error.passing && !heard && tries < 3 => {
                std::thread::sleep(wait);
                wait *= 2;
                tries += 1;
            }
            Err(error) => return Err(error.message),
        }
    }
}

/// Replace old turns by a summary once they crowd out the new ones.
fn shorten(model: &mut Model, turns: &mut Vec<Turn>, screen: &mut Screen) {
    let size: usize = turns.iter().map(Turn::size).sum();
    if size < model.room() || turns.len() < 4 {
        return;
    }
    // Keep the newest question and everything after it, unless that is the bulk.
    let newest = turns.iter().rposition(|turn| matches!(turn, Turn::User(_))).unwrap_or(0);
    let from = if newest >= 2 { newest } else { turns.len() - 2 };
    let old: Vec<Turn> = turns.drain(..from).collect();
    let text: String = old.iter().map(Turn::plain).collect::<Vec<_>>().join("\n\n");
    let text = tools::clip(&text, model.room());
    screen.think();
    let summary = model.chat(prompt::SUMMARY, &[Turn::User(text)], &[], &mut |_| {});
    screen.rest();
    let summary = match summary {
        Ok(reply) if !reply.text.trim().is_empty() => reply.text,
        // Losing old turns is better than losing the conversation.
        _ => old.iter().rev().filter_map(|turn| if let Turn::User(text) = turn { Some(text.as_str()) } else { None }).take(5).collect::<Vec<_>>().join("\n"),
    };
    turns.insert(0, Turn::User(format!("<earlier_conversation>\n{summary}\n</earlier_conversation>")));
}
