//! `/claude` and `/gpt` in chat: the user's own API key, from their own PC.
//!
//! A message starting with `/claude ` or `/gpt ` is posted as usual; then this PC asks
//! that service and posts the answer as a reply to it (an `Llm` message). Only that
//! message is sent: nothing else of the chat goes to the service.
//!
//! A reply to an answer carries the conversation on: this PC then sends the thread, which
//! is the chain of replies from the first question down to this one (each message is a
//! reply to the one before), and nothing outside it. Whoever replies asks with their own
//! key; without one, a reply to an answer is an ordinary message.
//!
//! Keys are kept in Windows Credential Manager, never in a file.
//!
//! Claude: the Messages API (`claude-opus-5-5` unless changed), with server-side refusal
//! fallbacks on. GPT: OpenAI's Chat Completions API, with the model the user sets.

use std::sync::Arc;
use std::time::Duration;

use aw_social::chat::Body;
use aw_transport::web::{Server, Web};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::settings::{LLM_CLAUDE_MODEL, LLM_GPT_MODEL, Settings};
use crate::social::Social;

pub const DEFAULT_CLAUDE_MODEL: &str = "claude-opus-5-5";
pub const DEFAULT_GPT_MODEL: &str = "gpt-5";
/// The most messages of a thread that go along with a reply (the nearest ones).
const THREAD: usize = 40;
const TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Gpt,
}

impl Provider {
    fn target(self) -> &'static str {
        match self {
            Provider::Claude => "AnchorWatch/llm/claude",
            Provider::Gpt => "AnchorWatch/llm/gpt",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Provider::Claude => "Claude",
            Provider::Gpt => "GPT",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Gpt => "gpt",
        }
    }
}

/// `/claude what time is it` → (Claude, "what time is it").
pub fn command_in(text: &str) -> Option<(Provider, String)> {
    let t = text.trim_start();
    for (prefix, p) in [("/claude", Provider::Claude), ("/gpt", Provider::Gpt)] {
        if let Some(rest) = t.strip_prefix(prefix)
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            let prompt = rest.trim().to_string();
            if !prompt.is_empty() && read_key(p).is_some() {
                return Some((p, prompt));
            }
        }
    }
    None
}

// ---- keys in Credential Manager --------------------------------------------------------

pub fn read_key(p: Provider) -> Option<String> {
    crate::secrets::read(p.target())
}

fn write_key(p: Provider, key: Option<&str>) -> Result<(), String> {
    match key.map(str::trim).filter(|k| !k.is_empty()) {
        None => {
            crate::secrets::delete(p.target());
            Ok(())
        }
        Some(k) => crate::secrets::write(p.target(), k)
            .map_err(|e| format!("Could not save the key: {e}")),
    }
}

/// Removes both keys (a reset).
pub fn forget_keys() {
    for p in [Provider::Claude, Provider::Gpt] {
        let _ = write_key(p, None);
    }
}

// ---- asking ------------------------------------------------------------------------

/// One turn of a conversation with the service.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    /// The service's own earlier answer; otherwise something a member wrote.
    pub answer: bool,
    pub text: String,
}

/// What a message asks of a service, if anything: `/claude` or `/gpt` at its start, or
/// a reply to one of their answers (asked of the same service). Only with a key for it.
pub fn asked(social: &Social, room: &str, text: &str, reply_to: Option<&str>) -> Option<(Provider, String)> {
    if let Some(found) = command_in(text) {
        return Some(found);
    }
    let prompt = text.trim();
    if prompt.is_empty() || prompt.starts_with('/') {
        return None;
    }
    let chat = social.chat.lock().unwrap();
    let Body::Llm { provider, .. } = &chat.get(room, reply_to?)?.body else {
        return None;
    };
    let provider = [Provider::Claude, Provider::Gpt].into_iter().find(|p| p.label() == provider)?;
    read_key(provider).map(|_| (provider, prompt.to_string()))
}

/// The thread a message continues: the chain of replies above it, oldest first, from
/// `reply_to` (what the message replies to) back to the first question. Each member's
/// words carry their name; a `/claude` or `/gpt` at a message's start is left out.
fn thread(social: &Social, room: &str, reply_to: Option<&str>) -> Vec<Turn> {
    let names = social.names();
    let chat = social.chat.lock().unwrap();
    let mut turns = Vec::new();
    let mut at = reply_to.map(str::to_string);
    while let Some(id) = at.take() {
        if turns.len() >= THREAD {
            break;
        }
        let Some(m) = chat.get(room, &id) else { break };
        let who = names.get(&m.author).cloned().unwrap_or_else(|| "Someone".into());
        match &m.body {
            Body::Llm { text, .. } => turns.push(Turn { answer: true, text: text.clone() }),
            Body::Text { text } | Body::Files { text, .. } => turns.push(Turn { answer: false, text: format!("{who}: {}", said(text)) }),
            _ => break,
        }
        at = m.reply_to.clone();
    }
    turns.reverse();
    turns
}

/// A message's words without the command at its start.
fn said(text: &str) -> &str {
    let t = text.trim();
    ["/claude", "/gpt"]
        .iter()
        .find_map(|c| t.strip_prefix(c).filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace)))
        .map_or(t, str::trim)
}

/// The turns as a service takes them: a member's first, then answers and members in
/// turn (neighbours of one kind are joined), ending with the question.
fn conversation(mut turns: Vec<Turn>, me: &str, prompt: &str) -> Vec<Turn> {
    turns.push(Turn { answer: false, text: if turns.is_empty() { prompt.to_string() } else { format!("{me}: {prompt}") } });
    let mut out: Vec<Turn> = Vec::new();
    for turn in turns.into_iter().skip_while(|t| t.answer) {
        match out.last_mut() {
            Some(last) if last.answer == turn.answer => {
                last.text.push_str("\n\n");
                last.text.push_str(&turn.text);
            }
            _ => out.push(turn),
        }
    }
    out
}

/// What the service is told about its job: the same for both services.
fn instructions(me: &str, command: &str) -> String {
    format!(
        "You are answering in a chat in Anchor Watch, a desktop app friends use to talk and watch each other's streams. {me} asked you with /{command}, or by replying to an answer of yours. You are sent only that message and, for a reply, the earlier messages of the same thread; where a thread has more than one person in it, each message starts with its writer's name. Answer {me} briefly and conversationally, in plain text (no Markdown headings)."
    )
}

fn turns_json(turns: &[Turn]) -> Vec<Value> {
    turns.iter().map(|t| json!({ "role": if t.answer { "assistant" } else { "user" }, "content": t.text })).collect()
}

fn ask_claude(
    web: &Web,
    key: &str,
    model: &str,
    system: &str,
    turns: &[Turn],
) -> Result<String, String> {
    let server = Server::parse("https://api.anthropic.com").map_err(|e| e.to_string())?;
    let body = json!({
        "model": model,
        "max_tokens": 16000,
        "system": system,
        "output_config": { "effort": "low" },
        // Refusals by a safety classifier are retried on a fallback model.
        "fallbacks": "default",
        "messages": turns_json(turns),
    });
    let answer = web
        .send(
            &server,
            "POST",
            "/v1/messages",
            &[
                ("Content-Type", "application/json"),
                ("x-api-key", key),
                ("anthropic-version", "2026-10-21"),
                ("anthropic-beta", "server-side-fallback-2026-07-01"),
            ],
            &serde_json::to_vec(&body).unwrap(),
            TIMEOUT,
        )
        .map_err(|e| format!("Could not reach Claude: {e:#}"))?;
    let v: Value = serde_json::from_slice(&answer.body)
        .map_err(|_| "Claude sent an answer that could not be read.".to_string())?;
    if answer.status != 200 {
        let msg = v["error"]["message"].as_str().unwrap_or("unknown error");
        return Err(format!("Claude said: {msg}"));
    }
    if v["stop_reason"] == "refusal" {
        return Err("Claude declined to answer that.".into());
    }
    let text: String = v["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if text.trim().is_empty() {
        return Err("Claude gave no answer.".into());
    }
    Ok(text)
}

fn ask_gpt(
    web: &Web,
    key: &str,
    model: &str,
    system: &str,
    turns: &[Turn],
) -> Result<String, String> {
    let server = Server::parse("https://api.openai.com").map_err(|e| e.to_string())?;
    let mut messages = vec![json!({ "role": "system", "content": system })];
    messages.extend(turns_json(turns));
    let body = json!({
        "model": model,
        "messages": messages,
    });
    let auth = format!("Bearer {key}");
    let answer = web
        .send(
            &server,
            "POST",
            "/v1/chat/completions",
            &[
                ("Content-Type", "application/json"),
                ("Authorization", &auth),
            ],
            &serde_json::to_vec(&body).unwrap(),
            TIMEOUT,
        )
        .map_err(|e| format!("Could not reach OpenAI: {e:#}"))?;
    let v: Value = serde_json::from_slice(&answer.body)
        .map_err(|_| "OpenAI sent an answer that could not be read.".to_string())?;
    if answer.status != 200 {
        let msg = v["error"]["message"].as_str().unwrap_or("unknown error");
        return Err(format!("OpenAI said: {msg}"));
    }
    v["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_string)
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| "GPT gave no answer.".into())
}

/// Asks the provider in the background and posts its answer as a reply to `message`.
pub fn answer(
    app: &AppHandle,
    social: Arc<Social>,
    room: String,
    message: String,
    provider: Provider,
    prompt: String,
    reply_to: Option<String>,
) {
    let app = app.clone();
    std::thread::spawn(move || {
        let _ = app.emit(
            "llm",
            json!({ "room": room, "message": message, "thinking": provider.label() }),
        );
        let result = (|| {
            let key = read_key(provider).ok_or("No key is set for that service.")?;
            let settings = app.state::<Settings>();
            let web = Web::new().map_err(|e| e.to_string())?;
            let me = social
                .names()
                .get(social.me.id())
                .cloned()
                .unwrap_or_default();
            let system = instructions(&me, provider.key());
            let user = conversation(thread(&social, &room, reply_to.as_deref()), &me, &prompt);
            match provider {
                Provider::Claude => {
                    let model = settings
                        .get::<String>(LLM_CLAUDE_MODEL)
                        .filter(|m| !m.is_empty())
                        .unwrap_or_else(|| DEFAULT_CLAUDE_MODEL.into());
                    ask_claude(&web, &key, &model, &system, &user)
                }
                Provider::Gpt => {
                    let model = settings
                        .get::<String>(LLM_GPT_MODEL)
                        .filter(|m| !m.is_empty())
                        .unwrap_or_else(|| DEFAULT_GPT_MODEL.into());
                    ask_gpt(&web, &key, &model, &system, &user)
                }
            }
        })();
        let text = match result {
            Ok(t) => t,
            Err(e) => {
                let _ = app.emit(
                    "llm",
                    json!({ "room": room, "message": message, "error": e }),
                );
                return;
            }
        };
        let text: String = text.chars().take(aw_social::chat::MAX_TEXT * 4).collect();
        if let Err(e) = social.post(
            &room,
            Body::Llm {
                provider: provider.label().into(),
                text,
            },
            Some(message.clone()),
        ) {
            let _ = app.emit(
                "llm",
                json!({ "room": room, "message": message, "error": e.to_string() }),
            );
        } else {
            let _ = app.emit(
                "llm",
                json!({ "room": room, "message": message, "done": true }),
            );
        }
    });
}

// ---- commands ------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmSettings {
    claude: bool,
    gpt: bool,
    claude_model: String,
    gpt_model: String,
}

#[tauri::command]
pub fn llm_settings(settings: State<'_, Settings>) -> LlmSettings {
    LlmSettings {
        claude: read_key(Provider::Claude).is_some(),
        gpt: read_key(Provider::Gpt).is_some(),
        claude_model: settings
            .get(LLM_CLAUDE_MODEL)
            .unwrap_or_else(|| DEFAULT_CLAUDE_MODEL.into()),
        gpt_model: settings
            .get(LLM_GPT_MODEL)
            .unwrap_or_else(|| DEFAULT_GPT_MODEL.into()),
    }
}

#[tauri::command]
pub fn set_llm_key(provider: Provider, key: Option<String>) -> Result<(), String> {
    write_key(provider, key.as_deref())
}

#[tauri::command]
pub fn set_llm_model(settings: State<'_, Settings>, provider: Provider, model: String) {
    let key = match provider {
        Provider::Claude => LLM_CLAUDE_MODEL,
        Provider::Gpt => LLM_GPT_MODEL,
    };
    settings.set(key, model.trim());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the question goes out; a reply sends its thread, in turns the services take.
    #[test]
    fn a_question_goes_alone_and_a_reply_takes_its_thread() {
        let alone = conversation(Vec::new(), "Chris", "what time is it?");
        assert_eq!(alone, vec![Turn { answer: false, text: "what time is it?".into() }]);
        let turn = |answer, text: &str| Turn { answer, text: text.into() };
        let thread = vec![turn(true, "stray"), turn(false, "Chris: hi"), turn(false, "Ana: and me"), turn(true, "Hello both")];
        let sent = conversation(thread, "Chris", "thanks");
        assert_eq!(sent, vec![turn(false, "Chris: hi\n\nAna: and me"), turn(true, "Hello both"), turn(false, "Chris: thanks")]);
        assert_eq!(said("/claude  what now"), "what now");
        assert_eq!(said("/gptx stays"), "/gptx stays");
        assert!(!instructions("Chris", "claude").contains("<chat>"));
    }
}
