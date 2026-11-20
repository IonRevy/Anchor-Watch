//! Plugins' automation parts (role `studio.automation`): WebAssembly modules that are
//! told what happens on the stream and may ask for a chat message to be sent or for
//! something in the Studio to change. This is the place they plug into; nothing here
//! knows any one plugin.
//!
//! What a module asks for is only asked. The app decides, for every plugin alike:
//!
//! * each kind of ask needs the permission the plugin declared (`stream_events` to be
//!   told anything, `chat_send`, `studio_control`);
//! * chat goes through the same limits as the chat box (`aw_services::limits`), and a
//!   message that a chat would take for a command of its own (`/ban`, `.timeout`) is
//!   never sent;
//! * a module is never told the app's own messages, so it cannot answer itself;
//! * Studio changes are capped a second, and are carried out by the page, which owns
//!   the scenes (`studio-act`; `studioState.svelte.ts` listens).
//!
//! Modules start with the first event after their plugin is on, never at launch, and
//! a module that fails is left stopped until its plugin changes.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use aw_services::Service;
use aw_services::event::{StreamEvent, now_ms};
use aw_services::hub::Hub;
use aw_wasm::automation::{Automation, AutomationModule};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

/// Studio changes all automations together may ask for in one second.
const MOST_ACTS: usize = 10;
/// A module may ask to be woken this far ahead at most.
const FURTHEST_WAKE: u64 = 24 * 3600 * 1000;

/// A change in the Studio, as a module asks for it and as the page carries it out. The
/// numbers are the Studio's own ids, which a module gets from a `studio` field of its
/// plugin's list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum StudioAction {
    Layer { scene: u64, layer: u64, set: Shown },
    Effect { scene: u64, layer: u64, effect: u64, set: Switched },
    Scene { scene: u64 },
    Audio { source: u64, set: Sounding },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shown {
    Show,
    Hide,
    Toggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Switched {
    On,
    Off,
    Toggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sounding {
    Mute,
    Unmute,
    Toggle,
}

/// One thing a module asks for.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum Ask {
    Chat { service: Service, text: String },
    Studio(StudioAction),
    /// Call `aw_automation_wake` at this time (milliseconds since 1970).
    Wake(u64),
}

/// What a plugin's automations are given and allowed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Allowed {
    pub stream_events: bool,
    pub chat_send: bool,
    pub studio_control: bool,
}

/// An automation part of a plugin that is on, as the registry describes it.
pub struct Spec {
    /// `<plugin>/<part>`.
    pub key: String,
    /// The plugin's fingerprint with its settings' version: a new one starts it afresh.
    pub version: String,
    pub allowed: Allowed,
    /// Its settings and lists, as the JSON its module is configured with.
    pub config: String,
    /// Reads its module's bytes.
    pub module: Box<dyn Fn() -> anyhow::Result<Vec<u8>> + Send>,
}

/// What to do with what a module asked for: `Ok` to do it, `Err` with why not.
pub fn judge(text: &str, allowed: Allowed) -> Result<Ask, String> {
    let ask: Ask = serde_json::from_str(text).map_err(|e| format!("it asked for something the app does not know: {e}"))?;
    match &ask {
        Ask::Chat { text, .. } => {
            if !allowed.chat_send {
                return Err("it may not send chat messages (no chat_send permission)".into());
            }
            // What a chat would take for a command of its own is never sent for a
            // plugin, whoever wrote the words.
            if text.trim_start().starts_with(['/', '.']) {
                return Err("it asked to send a chat command".into());
            }
        }
        Ask::Studio(_) => {
            if !allowed.studio_control {
                return Err("it may not change the Studio (no studio_control permission)".into());
            }
        }
        Ask::Wake(_) => {}
    }
    Ok(ask)
}

struct Running {
    version: String,
    allowed: Allowed,
    /// None: it failed, and stays stopped until its version changes.
    module: Option<Automation>,
    wake: Option<u64>,
}

/// The page is told to change the Studio with this, and says how it went with
/// `studio_act_done`.
#[derive(Serialize, Clone)]
struct Act<'a> {
    n: u64,
    /// The part that asked, `<plugin>/<part>`.
    by: &'a str,
    action: &'a StudioAction,
}

static ACTS: AtomicU64 = AtomicU64::new(0);

/// How a Studio change the page was asked for went. A change that could not be made (a
/// source that was deleted since it was picked) is the part's problem to show.
#[tauri::command]
pub fn studio_act_done(by: String, problem: Option<String>) {
    match problem {
        Some(why) => crate::plugins::part_problem(&by, &why),
        None => crate::plugins::part_fine(&by),
    }
}

/// Starts the thread that hands stream events to automations. It waits on the event
/// bus and does nothing else until an event comes.
pub fn start(app: AppHandle, hub: Arc<Hub>) {
    let events = hub.subscribe();
    std::thread::Builder::new()
        .name("automations".into())
        .spawn(move || {
            let mut running: HashMap<String, Running> = HashMap::new();
            let mut seen = u64::MAX;
            let mut recent: Vec<Instant> = Vec::new();
            loop {
                // Until the next event, or the soonest time a module asked to be woken.
                let now = now_ms();
                let wait = running.values().filter_map(|r| r.wake).min().map(|at| Duration::from_millis(at.saturating_sub(now)));
                let event = match wait {
                    Some(wait) => match events.recv_timeout(wait) {
                        Ok(e) => Some(e),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => return,
                    },
                    None => match events.recv() {
                        Ok(e) => Some(e),
                        Err(_) => return,
                    },
                };
                // Plugins turned on or off, or their settings changed, since last time.
                let version = crate::plugins::version();
                if version != seen {
                    seen = version;
                    sync(&mut running);
                }
                let now = now_ms();
                // A module is never told the app's own messages.
                let json = event.as_ref().filter(|e| !e.own).and_then(|e: &StreamEvent| serde_json::to_string(e).ok());
                for (key, r) in running.iter_mut() {
                    let Some(module) = r.module.as_mut() else {
                        continue;
                    };
                    let mut asks = Vec::new();
                    let mut failed = None;
                    if r.wake.is_some_and(|at| at <= now) {
                        r.wake = None;
                        match module.wake(now) {
                            Ok(out) => asks.extend(out),
                            Err(e) => failed = Some(e),
                        }
                    }
                    if failed.is_none()
                        && r.allowed.stream_events
                        && let Some(json) = &json
                    {
                        match module.event(json, now) {
                            Ok(out) => asks.extend(out),
                            Err(e) => failed = Some(e),
                        }
                    }
                    if let Some(e) = failed {
                        crate::plugins::part_problem(key, &format!("It stopped: {e:#}."));
                        r.module = None;
                        r.wake = None;
                        continue;
                    }
                    for text in asks {
                        match judge(&text, r.allowed) {
                            Ok(Ask::Wake(at)) => r.wake = Some(at.clamp(now, now + FURTHEST_WAKE)),
                            Ok(Ask::Chat { service, text }) => {
                                // Sending waits on the service: not on this thread.
                                let (hub, key) = (hub.clone(), key.clone());
                                std::thread::spawn(move || {
                                    if let Err(e) = hub.send_chat(service, &text) {
                                        crate::plugins::part_problem(&key, &format!("{e:#}"));
                                    }
                                });
                            }
                            Ok(Ask::Studio(action)) => {
                                let at = Instant::now();
                                recent.retain(|t| at.duration_since(*t) < Duration::from_secs(1));
                                if recent.len() >= MOST_ACTS {
                                    crate::plugins::part_problem(key, "It asked for more Studio changes in a second than the app makes.");
                                    continue;
                                }
                                recent.push(at);
                                let n = ACTS.fetch_add(1, Ordering::Relaxed);
                                let _ = app.emit("studio-act", Act { n, by: key, action: &action });
                            }
                            Err(why) => crate::plugins::part_problem(key, &format!("Not done: {why}.")),
                        }
                    }
                }
            }
        })
        .expect("a thread for automations");
}

/// Makes what runs match the automation parts of the plugins that are on: new ones
/// start, changed ones start afresh, the rest stop.
fn sync(running: &mut HashMap<String, Running>) {
    let specs = crate::plugins::automations();
    running.retain(|key, r| specs.iter().any(|s| s.key == *key && s.version == r.version));
    for spec in specs {
        if running.contains_key(&spec.key) {
            continue;
        }
        let key = spec.key.clone();
        let log_key = key.clone();
        let started = (spec.module)().and_then(|bytes| {
            let module = AutomationModule::load(&bytes)?;
            let mut instance = module.start(Arc::new(move |line| println!("plugin {log_key}: {line}")))?;
            let asks = instance.configure(&spec.config)?;
            Ok((instance, asks))
        });
        let (module, wake) = match started {
            Ok((instance, asks)) => {
                crate::plugins::part_fine(&key);
                // Being configured can only ask to be woken.
                let wake = asks.iter().find_map(|a| match judge(a, Allowed::default()) {
                    Ok(Ask::Wake(at)) => Some(at),
                    _ => None,
                });
                (Some(instance), wake)
            }
            Err(e) => {
                crate::plugins::part_problem(&key, &format!("It could not start: {e:#}."));
                (None, None)
            }
        };
        running.insert(key, Running { version: spec.version, allowed: spec.allowed, module, wake });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Allowed = Allowed { stream_events: true, chat_send: true, studio_control: true };

    #[test]
    fn asks_are_read() {
        assert_eq!(
            judge(r#"{"chat":{"service":"twitch","text":"hi"}}"#, ALL),
            Ok(Ask::Chat { service: Service::Twitch, text: "hi".into() })
        );
        assert_eq!(
            judge(r#"{"studio":{"kind":"layer","scene":1,"layer":4,"set":"show"}}"#, ALL),
            Ok(Ask::Studio(StudioAction::Layer { scene: 1, layer: 4, set: Shown::Show }))
        );
        assert_eq!(
            judge(r#"{"studio":{"kind":"effect","scene":1,"layer":4,"effect":2,"set":"toggle"}}"#, ALL),
            Ok(Ask::Studio(StudioAction::Effect { scene: 1, layer: 4, effect: 2, set: Switched::Toggle }))
        );
        assert_eq!(judge(r#"{"studio":{"kind":"scene","scene":3}}"#, ALL), Ok(Ask::Studio(StudioAction::Scene { scene: 3 })));
        assert_eq!(
            judge(r#"{"studio":{"kind":"audio","source":5,"set":"mute"}}"#, ALL),
            Ok(Ask::Studio(StudioAction::Audio { source: 5, set: Sounding::Mute }))
        );
        assert_eq!(judge(r#"{"wake":6000}"#, ALL), Ok(Ask::Wake(6000)));
        // What the page gets is the same shape a module sent.
        let action = StudioAction::Layer { scene: 1, layer: 4, set: Shown::Hide };
        assert_eq!(serde_json::to_string(&action).unwrap(), r#"{"kind":"layer","scene":1,"layer":4,"set":"hide"}"#);
    }

    #[test]
    fn what_is_not_allowed_or_not_known_is_refused() {
        let none = Allowed::default();
        assert!(judge(r#"{"chat":{"service":"twitch","text":"hi"}}"#, none).unwrap_err().contains("chat_send"));
        assert!(judge(r#"{"studio":{"kind":"scene","scene":3}}"#, none).unwrap_err().contains("studio_control"));
        // Asking to be woken needs no permission.
        assert!(judge(r#"{"wake":1}"#, none).is_ok());
        for bad in [
            "",
            "not json",
            r#"{"chat":{"service":"mixer","text":"hi"}}"#,
            r#"{"chat":{"service":"twitch"}}"#,
            r#"{"studio":{"kind":"layer","scene":1,"layer":4,"set":"explode"}}"#,
            r#"{"studio":{"kind":"layer","scene":-1,"layer":4,"set":"show"}}"#,
            r#"{"studio":{"kind":"file","path":"C:\\x"}}"#,
            r#"{"studio":{"kind":"scene","scene":3,"extra":1}}"#,
            r#"{"run":"calc.exe"}"#,
            r#"{"wake":-5}"#,
            r#"{"chat":{"service":"twitch","text":"a"},"wake":1}"#,
        ] {
            assert!(judge(bad, ALL).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_chat_command_is_never_sent_for_a_plugin() {
        for text in ["/ban someone", "  /mods", ".timeout x", "\t.clear"] {
            let ask = format!(r#"{{"chat":{{"service":"twitch","text":{}}}}}"#, serde_json::to_string(text).unwrap());
            assert!(judge(&ask, ALL).unwrap_err().contains("command"), "{text:?}");
        }
        assert!(judge(r#"{"chat":{"service":"twitch","text":"use /hype or 1.5x"}}"#, ALL).is_ok());
    }
}
