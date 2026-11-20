//! An automation part's module (Plugins/PLUGIN-FORMAT.md, "The automation part"): told
//! what happens on the stream, it answers with what it would like done. It has no
//! network, no files and no clock of its own; what it asks for is only ever asked, and
//! the app decides.
//!
//! What a module exports:
//!
//! * `aw_api() -> i32`: the format's version.
//! * `aw_automation_buffer(len: i32) -> i32`: where the app may write `len` bytes for
//!   the next call (0 if it has no room).
//! * `aw_automation_configure(len: i32)`: its settings and lists, as JSON in the buffer.
//! * `aw_automation_event(len: i32, now_ms: f64)`: one stream event, as JSON.
//! * `aw_automation_wake(now_ms: f64)`: the time it asked to be woken at has come.
//! * `aw_automation_output(i: i32) -> i32` and `aw_automation_output_len(i: i32) -> i32`:
//!   after any of the three calls, what it asks for: output `i`'s place in its memory
//!   and its length, 0 for no such output. Each is one JSON object.
//!
//! `now_ms` is milliseconds since 1970. Like every module here it may import nothing
//! but `aw.log`, and a call that takes too long is stopped.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use wasmtime::{Linker, Memory, Module, Store, StoreLimitsBuilder, TypedFunc};

use crate::{API, Host, engine, ticks};

/// An automation's memory, at most: it holds rules and a few timers, not a model.
pub const MOST_MEMORY: usize = 32 * 1024 * 1024;
/// How long it has to start.
pub const START_TIME: Duration = Duration::from_secs(5);
/// How long any call after that may take.
pub const CALL_TIME: Duration = Duration::from_secs(1);
/// What the app writes for one call, at most.
pub const MOST_INPUT: usize = 256 * 1024;
/// What it may ask for after one call: this many things, each this long at most.
pub const MOST_OUTPUTS: usize = 16;
pub const MOST_OUTPUT: usize = 4096;

const EXPORTS: [&str; 8] = [
    "memory",
    "aw_api",
    "aw_automation_buffer",
    "aw_automation_configure",
    "aw_automation_event",
    "aw_automation_wake",
    "aw_automation_output",
    "aw_automation_output_len",
];

/// An automation module, compiled.
#[derive(Clone)]
pub struct AutomationModule {
    module: Module,
}

impl AutomationModule {
    /// Compiles `bytes`. The module must import nothing but `aw.log` and export the
    /// automation functions.
    pub fn load(bytes: &[u8]) -> Result<Self> {
        let module = Module::new(engine(), bytes).map_err(|e| anyhow!("the module does not compile: {e:#}"))?;
        for import in module.imports() {
            if (import.module(), import.name()) != ("aw", "log") {
                bail!("it imports {}.{}, and only aw.log is offered", import.module(), import.name());
            }
        }
        for name in EXPORTS {
            if module.get_export(name).is_none() {
                bail!("it does not export {name}");
            }
        }
        Ok(Self { module })
    }

    /// Starts an instance. `log` gets its `aw.log` lines.
    pub fn start(&self, log: Arc<dyn Fn(&str) + Send + Sync>) -> Result<Automation> {
        let engine = engine();
        let limits = StoreLimitsBuilder::new().memory_size(MOST_MEMORY).memories(1).tables(4).table_elements(1 << 16).instances(1).build();
        let mut store = Store::new(engine, Host { limits, log });
        store.limiter(|h| &mut h.limits);
        store.set_epoch_deadline(ticks(START_TIME));
        let mut linker = Linker::new(engine);
        crate::link_log(&mut linker)?;
        let instance = linker.instantiate(&mut store, &self.module).map_err(|e| anyhow!("it could not start: {e:#}"))?;
        let memory = instance.get_memory(&mut store, "memory").context("it has no memory")?;
        let api: TypedFunc<(), i32> = instance.get_typed_func(&mut store, "aw_api")?;
        let found = api.call(&mut store, ())? as u32;
        if found != API {
            bail!("it is made for version {found} of the plugin format");
        }
        Ok(Automation {
            buffer: instance.get_typed_func(&mut store, "aw_automation_buffer")?,
            configure: instance.get_typed_func(&mut store, "aw_automation_configure")?,
            event: instance.get_typed_func(&mut store, "aw_automation_event")?,
            wake: instance.get_typed_func(&mut store, "aw_automation_wake")?,
            output: instance.get_typed_func(&mut store, "aw_automation_output")?,
            output_len: instance.get_typed_func(&mut store, "aw_automation_output_len")?,
            memory,
            store,
        })
    }
}

/// A running automation. An error from any call means the instance is no longer to be
/// trusted: the caller drops it.
pub struct Automation {
    store: Store<Host>,
    memory: Memory,
    buffer: TypedFunc<i32, i32>,
    configure: TypedFunc<i32, ()>,
    event: TypedFunc<(i32, f64), ()>,
    wake: TypedFunc<f64, ()>,
    output: TypedFunc<i32, i32>,
    output_len: TypedFunc<i32, i32>,
}

impl Automation {
    /// Its settings and lists, as JSON. Gives back what it asks for.
    pub fn configure(&mut self, json: &str) -> Result<Vec<String>> {
        let len = self.write(json)?;
        self.store.set_epoch_deadline(ticks(CALL_TIME));
        self.configure.call(&mut self.store, len).map_err(|e| anyhow!("{e:#}"))?;
        self.outputs()
    }

    /// One stream event, as JSON.
    pub fn event(&mut self, json: &str, now_ms: u64) -> Result<Vec<String>> {
        let len = self.write(json)?;
        self.store.set_epoch_deadline(ticks(CALL_TIME));
        self.event.call(&mut self.store, (len, now_ms as f64)).map_err(|e| anyhow!("{e:#}"))?;
        self.outputs()
    }

    /// The time it asked to be woken at has come.
    pub fn wake(&mut self, now_ms: u64) -> Result<Vec<String>> {
        self.store.set_epoch_deadline(ticks(CALL_TIME));
        self.wake.call(&mut self.store, now_ms as f64).map_err(|e| anyhow!("{e:#}"))?;
        self.outputs()
    }

    /// Writes `text` where the module says the next call's input goes.
    fn write(&mut self, text: &str) -> Result<i32> {
        if text.len() > MOST_INPUT {
            bail!("that is more than an automation is given at once");
        }
        self.store.set_epoch_deadline(ticks(CALL_TIME));
        let at = self.buffer.call(&mut self.store, text.len() as i32).map_err(|e| anyhow!("{e:#}"))? as u32 as usize;
        if at == 0 {
            bail!("it has no room for {} bytes", text.len());
        }
        let data = self.memory.data_mut(&mut self.store);
        let room = data.get_mut(at..at.saturating_add(text.len())).context("its buffer is outside its memory")?;
        room.copy_from_slice(text.as_bytes());
        Ok(text.len() as i32)
    }

    fn outputs(&mut self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for i in 0..MOST_OUTPUTS as i32 {
            self.store.set_epoch_deadline(ticks(CALL_TIME));
            let len = self.output_len.call(&mut self.store, i).map_err(|e| anyhow!("{e:#}"))? as u32 as usize;
            if len == 0 {
                break;
            }
            if len > MOST_OUTPUT {
                bail!("it asked for something {len} bytes long");
            }
            let at = self.output.call(&mut self.store, i).map_err(|e| anyhow!("{e:#}"))? as u32 as usize;
            let bytes = self.memory.data(&self.store).get(at..at.saturating_add(len)).context("its output is outside its memory")?;
            out.push(String::from_utf8(bytes.to_vec()).map_err(|_| anyhow!("its output is not text"))?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Chat Bot plugin in this repository, if it is built: its module loads, takes a
    /// list of commands, answers a chat message and puts back what it changed.
    #[test]
    fn the_chat_bot_module_runs_here() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Plugins/Chat Bot/plugin/automation/chat-bot.wasm");
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let module = AutomationModule::load(&bytes).unwrap();
        let mut bot = module.start(Arc::new(|_| {})).unwrap();
        let config = r#"{"settings": {"prefix": 0, "twitch": 1, "youtube": 1, "kick": 1}, "lists": {"commands": [
            {"on": 1, "kind": 0, "trigger": "hype", "who": 0, "cooldown": 0, "user_cooldown": 0, "action": 1,
             "layer": {"scene": 1, "layer": 4, "name": "Confetti"}, "revert": 5, "reply": "{user} started the hype!"}]}}"#;
        assert!(bot.configure(config).unwrap().is_empty());
        let chat = r#"{"service": "twitch", "own": false, "time": 1, "event": {"kind": "chat", "id": "m1",
            "author": {"id": "7", "name": "Ada", "color": null, "roles": {"broadcaster": false, "moderator": false, "vip": false, "subscriber": false}, "badges": []},
            "fragments": [{"kind": "text", "text": "!hype"}], "text": "!hype"}}"#;
        let out = bot.event(chat, 1_000).unwrap();
        assert_eq!(
            out,
            vec![
                r#"{"studio":{"kind":"layer","scene":1,"layer":4,"set":"show"}}"#,
                r#"{"chat":{"service":"twitch","text":"Ada started the hype!"}}"#,
                r#"{"wake":6000}"#,
            ]
        );
        assert_eq!(bot.wake(6_000).unwrap(), vec![r#"{"studio":{"kind":"layer","scene":1,"layer":4,"set":"hide"}}"#]);
        // Something that is not an event, and a great many events, leave it standing.
        assert!(bot.event("{", 7_000).unwrap().is_empty());
        for i in 0..2_000u64 {
            bot.event(chat, 10_000 + i).unwrap();
        }
        // More than it is ever given at once is refused before it is written.
        assert!(bot.configure(&" ".repeat(MOST_INPUT + 1)).is_err());
    }

    #[test]
    fn a_module_without_the_automation_functions_is_refused() {
        // (module (memory (export "memory") 1))
        let bytes: &[u8] = &[0, 97, 115, 109, 1, 0, 0, 0, 5, 3, 1, 0, 1, 7, 10, 1, 6, 109, 101, 109, 111, 114, 121, 2, 0];
        let e = AutomationModule::load(bytes).err().expect("refused").to_string();
        assert!(e.contains("aw_api"), "{e}");
    }
}
