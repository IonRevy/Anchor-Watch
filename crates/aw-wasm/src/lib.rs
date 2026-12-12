//! Plugins' WebAssembly modules in the back end (Plugins/PLUGIN-FORMAT.md, "WebAssembly
//! rules" and "The suppressor part"): a suppressor part run as a filter on a Studio audio
//! source. The page runs the same module in its own engine for the voice microphone.
//!
//! A module is compiled once by Cranelift, ahead of time, and its compiled form can be
//! kept on disk, so the next start takes no compiling. Each filter is an instance of its
//! own (its own memory, at most 256 MB), with one suppressor in it for each channel. A
//! module may import nothing but `aw.log`; a trap, or running out of memory, is an error
//! for the caller, never a crash. Nor may it take as long as it likes: a call that runs
//! past its time ([`CALL_TIME`], or [`START_TIME`] while it starts) is stopped the same
//! way, so a module that never comes back does not take the audio thread with it.

pub mod automation;

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use wasmtime::{Config, Engine, Instance, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, TypedFunc};

/// The version of the plugin format the modules are written for (`aw_api`).
pub const API: u32 = 1;
/// A module's memory, at most.
pub const MOST_MEMORY: usize = 256 * 1024 * 1024;
/// How long a module has to start and to make its suppressors (a model is read and warmed
/// then).
pub const START_TIME: Duration = Duration::from_secs(30);
/// How long any call after that may take: a block of sound, a value, letting go.
pub const CALL_TIME: Duration = Duration::from_secs(2);
/// How often the engine's clock moves on; a call's time is counted in these.
const TICK: Duration = Duration::from_millis(50);

fn ticks(time: Duration) -> u64 {
    (time.as_millis() / TICK.as_millis()) as u64 + 1
}

/// The one engine every module is compiled with and run on.
fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let mut config = Config::new();
        // Plain WebAssembly with SIMD, as the format allows. Threads are not built in.
        config.wasm_simd(true);
        // Every call has a deadline on the engine's clock, which the thread below moves.
        config.epoch_interruption(true);
        let engine = Engine::new(&config).expect("wasmtime's engine with its usual settings");
        let clock = engine.clone();
        std::thread::Builder::new()
            .name("plugin module clock".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(TICK);
                    clock.increment_epoch();
                }
            })
            .expect("a thread for the modules' clock");
        engine
    })
}

/// What an instance has of its host.
struct Host {
    limits: StoreLimits,
    log: Arc<dyn Fn(&str) + Send + Sync>,
}

/// Gives a module its one import, `aw.log(ptr, len)`: a line of text for the app's log.
/// A line is cut at 2,000 bytes, so a module cannot fill the log with one call.
fn link_log(linker: &mut Linker<Host>) -> Result<()> {
    linker.func_wrap("aw", "log", |mut caller: wasmtime::Caller<'_, Host>, ptr: i32, len: i32| {
        let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
            return;
        };
        let (start, len) = (ptr as u32 as usize, (len as u32 as usize).min(2000));
        let text = memory
            .data(&caller)
            .get(start..start.saturating_add(len))
            .map(|b| String::from_utf8_lossy(b).into_owned());
        if let Some(text) = text {
            (caller.data().log)(&text);
        }
    })?;
    Ok(())
}

/// A suppressor module, compiled.
/// Where a compiled module is kept between runs: see [`AudioModule::load`] for what the
/// one who keeps it must make sure of.
pub struct Kept<'a> {
    /// What was kept, if anything, exactly as `write` got it.
    pub read: &'a dyn Fn() -> Option<Vec<u8>>,
    pub write: &'a dyn Fn(&[u8]),
}

#[derive(Clone)]
pub struct AudioModule {
    module: Module,
}

impl AudioModule {
    /// Compiles `bytes`, or takes what was compiled before from `kept` (given to it after
    /// compiling). The module must import nothing but `aw.log` and export the suppressor
    /// functions.
    ///
    /// # Safety of what is kept
    ///
    /// A compiled module is machine code: what `kept.read` gives is run as it is. The
    /// caller must give back only bytes `kept.write` was handed, unchanged, and must be
    /// able to tell (a keyed check, not a plain file that anything could have written).
    pub fn load(bytes: &[u8], kept: Option<&Kept>) -> Result<AudioModule> {
        let engine = engine();
        // SAFETY: the bytes are ones this function handed to `kept.write`, by the
        // caller's promise; wasmtime checks that they were made by the same version with
        // the same settings, and ones that were not are compiled again and written over.
        let cache = kept;
        let kept = cache.and_then(|c| (c.read)()).and_then(|b| unsafe { Module::deserialize(engine, b) }.ok());
        let fresh = kept.is_none();
        let module = match kept {
            Some(m) => m,
            None => Module::new(engine, bytes).map_err(|e| anyhow!("the module does not compile: {e:#}"))?,
        };
        if let Some(c) = cache
            && fresh
            && let Ok(compiled) = module.serialize()
        {
            (c.write)(&compiled);
        }
        for import in module.imports() {
            if (import.module(), import.name()) != ("aw", "log") {
                bail!("it imports {}.{}, and only aw.log is offered", import.module(), import.name());
            }
        }
        for name in ["memory", "aw_api", "aw_suppressor_new", "aw_suppressor_buffer", "aw_suppressor_process", "aw_suppressor_set", "aw_suppressor_free"] {
            if module.get_export(name).is_none() {
                bail!("it does not export {name}");
            }
        }
        Ok(AudioModule { module })
    }

    /// A filter for `channels` channels in blocks of up to `block` samples, with the
    /// part's values and the plugin's own (each in order). `log` gets its `aw.log` lines.
    pub fn filter(&self, channels: usize, block: usize, values: &[f32], own: &[f32], log: Arc<dyn Fn(&str) + Send + Sync>) -> Result<AudioFilter> {
        let engine = engine();
        // One memory of at most 256 MB, so several memories cannot add up to more.
        let limits = StoreLimitsBuilder::new().memory_size(MOST_MEMORY).memories(1).tables(4).table_elements(1 << 20).instances(1).build();
        let mut store = Store::new(engine, Host { limits, log });
        store.limiter(|h| &mut h.limits);
        // Starting, and every call until the filter is handed over, share one deadline.
        store.set_epoch_deadline(ticks(START_TIME));
        let mut linker = Linker::new(engine);
        link_log(&mut linker)?;
        let instance: Instance = linker.instantiate(&mut store, &self.module).map_err(|e| anyhow!("it could not start: {e:#}"))?;
        let memory = instance.get_memory(&mut store, "memory").context("it has no memory")?;
        let api: TypedFunc<(), i32> = instance.get_typed_func(&mut store, "aw_api")?;
        let found = api.call(&mut store, ())? as u32;
        if found != API {
            bail!("it is made for version {found} of the plugin format");
        }
        let new: TypedFunc<i32, i32> = instance.get_typed_func(&mut store, "aw_suppressor_new")?;
        let buffer: TypedFunc<i32, i32> = instance.get_typed_func(&mut store, "aw_suppressor_buffer")?;
        let mut filter = AudioFilter {
            process: instance.get_typed_func(&mut store, "aw_suppressor_process")?,
            set: instance.get_typed_func(&mut store, "aw_suppressor_set")?,
            free: instance.get_typed_func(&mut store, "aw_suppressor_free")?,
            memory,
            handles: Vec::new(),
            buffers: Vec::new(),
            block,
            store,
        };
        if let Ok(own_set) = instance.get_typed_func::<(i32, f32), ()>(&mut filter.store, "aw_plugin_set") {
            for (i, v) in own.iter().enumerate() {
                own_set.call(&mut filter.store, (i as i32, *v))?;
            }
        }
        for _ in 0..channels {
            let h = new.call(&mut filter.store, block as i32)?;
            if h == 0 {
                bail!("it could not start a suppressor");
            }
            let at = buffer.call(&mut filter.store, h)?;
            filter.handles.push(h);
            filter.buffers.push(at as u32 as usize);
        }
        // `set` gives each call its own shorter time, so these go through the start's.
        for (i, v) in values.iter().enumerate() {
            for h in filter.handles.clone() {
                filter.set.call(&mut filter.store, (h, i as i32, *v))?;
            }
        }
        Ok(filter)
    }
}

/// A running filter: one instance, one suppressor for each channel.
pub struct AudioFilter {
    store: Store<Host>,
    memory: Memory,
    process: TypedFunc<(i32, i32), ()>,
    set: TypedFunc<(i32, i32, f32), ()>,
    free: TypedFunc<i32, ()>,
    handles: Vec<i32>,
    /// Where each suppressor's buffer is in the instance's memory.
    buffers: Vec<usize>,
    block: usize,
}

impl AudioFilter {
    /// Works on one channel's samples, in place, a block at a time.
    pub fn process(&mut self, channel: usize, samples: &mut [f32]) -> Result<()> {
        let (Some(&h), Some(&at)) = (self.handles.get(channel), self.buffers.get(channel)) else {
            bail!("there is no channel {channel}");
        };
        for chunk in samples.chunks_mut(self.block) {
            let bytes = chunk.len() * 4;
            {
                let data = self.memory.data_mut(&mut self.store);
                let room = data.get_mut(at..at + bytes).context("its buffer is outside its memory")?;
                for (out, s) in room.chunks_exact_mut(4).zip(chunk.iter()) {
                    out.copy_from_slice(&s.to_le_bytes());
                }
            }
            self.store.set_epoch_deadline(ticks(CALL_TIME));
            self.process.call(&mut self.store, (h, chunk.len() as i32)).map_err(|e| anyhow!("{e:#}"))?;
            let data = self.memory.data(&self.store);
            let back = data.get(at..at + bytes).context("its buffer is outside its memory")?;
            for (s, b) in chunk.iter_mut().zip(back.chunks_exact(4)) {
                let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                *s = if v.is_finite() { v } else { 0.0 };
            }
        }
        Ok(())
    }

    /// One of its values changed, by position: every channel's suppressor takes it.
    pub fn set(&mut self, setting: u32, value: f32) -> Result<()> {
        for h in self.handles.clone() {
            self.store.set_epoch_deadline(ticks(CALL_TIME));
            self.set.call(&mut self.store, (h, setting as i32, value))?;
        }
        Ok(())
    }
}

impl Drop for AudioFilter {
    fn drop(&mut self) {
        for h in std::mem::take(&mut self.handles) {
            self.store.set_epoch_deadline(ticks(CALL_TIME));
            let _ = self.free.call(&mut self.store, h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The DeepFilterNet plugin in this repository, if it is here: it loads, runs on two
    /// channels, takes values, and turns noise down.
    #[test]
    fn the_deepfilternet_module_runs_here() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Plugins/Deep Filter Net/plugin/audio/deepfilternet.wasm");
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let cache = std::env::temp_dir().join(format!("aw-wasm-test-{}.cwasm", std::process::id()));
        let _ = std::fs::remove_file(&cache);
        let read = || std::fs::read(&cache).ok();
        let write = |b: &[u8]| std::fs::write(&cache, b).unwrap();
        let kept = Kept { read: &read, write: &write };
        let module = AudioModule::load(&bytes, Some(&kept)).unwrap();
        assert!(cache.is_file(), "the compiled module is kept");
        // Read back from the cache, as the next start would.
        let module_again = AudioModule::load(&bytes, Some(&kept)).unwrap();
        let lines = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let kept = lines.clone();
        let mut filter = module.filter(2, 480, &[100.0, 0.0], &[], Arc::new(move |l| kept.lock().unwrap().push(l.to_string()))).unwrap();
        // White noise in, quieter out, on both channels; a value change is taken.
        let mut seed = 0x1234_5678u32;
        let mut noise = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32 - 0.5) * 0.1
        };
        let mut before = 0.0f64;
        let mut after = 0.0f64;
        for packet in 0..200 {
            for c in 0..2 {
                let mut samples: Vec<f32> = (0..480).map(|_| noise()).collect();
                let energy: f64 = samples.iter().map(|s| (*s as f64).powi(2)).sum();
                filter.process(c, &mut samples).unwrap();
                if packet >= 100 {
                    before += energy;
                    after += samples.iter().map(|s| (*s as f64).powi(2)).sum::<f64>();
                }
            }
        }
        let db = 10.0 * (after / before).log10();
        assert!(db < -20.0, "noise only went down {db:.1} dB");
        filter.set(0, 0.0).unwrap();
        drop(filter);
        let _ = module_again;
        let _ = std::fs::remove_file(&cache);
    }

    /// A module with every export a suppressor needs, whose `aw_suppressor_process` is
    /// `process` (a function body: locals, then code).
    fn module_with(process: &[u8]) -> Vec<u8> {
        fn section(id: u8, body: &[u8]) -> Vec<u8> {
            let mut s = vec![id, body.len() as u8];
            s.extend_from_slice(body);
            s
        }
        let mut m = vec![0, 97, 115, 109, 1, 0, 0, 0];
        // () -> i32, (i32) -> i32, (i32, i32), (i32, i32, f32), (i32)
        m.extend(section(1, &[5, 0x60, 0, 1, 0x7f, 0x60, 1, 0x7f, 1, 0x7f, 0x60, 2, 0x7f, 0x7f, 0, 0x60, 3, 0x7f, 0x7f, 0x7d, 0, 0x60, 1, 0x7f, 0]));
        m.extend(section(3, &[6, 0, 1, 1, 2, 3, 4]));
        m.extend(section(5, &[1, 0, 1]));
        let mut exports = vec![7u8];
        let mut export = |name: &str, kind: u8, index: u8| {
            exports.push(name.len() as u8);
            exports.extend_from_slice(name.as_bytes());
            exports.extend_from_slice(&[kind, index]);
        };
        export("memory", 2, 0);
        for (i, name) in ["aw_api", "aw_suppressor_new", "aw_suppressor_buffer", "aw_suppressor_process", "aw_suppressor_set", "aw_suppressor_free"].iter().enumerate() {
            export(name, 0, i as u8);
        }
        m.extend(section(7, &exports));
        // aw_api and new give 1, buffer gives 0, set and free do nothing.
        let bodies: [&[u8]; 6] = [&[0, 0x41, 1, 0x0b], &[0, 0x41, 1, 0x0b], &[0, 0x41, 0, 0x0b], process, &[0, 0x0b], &[0, 0x0b]];
        let mut code = vec![6u8];
        for b in bodies {
            code.push(b.len() as u8);
            code.extend_from_slice(b);
        }
        m.extend(section(10, &code));
        m
    }

    #[test]
    fn a_module_that_never_comes_back_is_stopped() {
        // Comes back at once: the made-up module itself is sound.
        let module = AudioModule::load(&module_with(&[0, 0x0b]), None).unwrap();
        let mut filter = module.filter(1, 480, &[], &[], Arc::new(|_| {})).unwrap();
        filter.process(0, &mut [0.5; 480]).unwrap();
        // (loop (br 0))
        let module = AudioModule::load(&module_with(&[0, 0x03, 0x40, 0x0c, 0, 0x0b, 0x0b]), None).unwrap();
        let mut filter = module.filter(1, 480, &[], &[], Arc::new(|_| {})).unwrap();
        let began = std::time::Instant::now();
        assert!(filter.process(0, &mut [0.5; 480]).is_err());
        let took = began.elapsed();
        assert!(took >= CALL_TIME && took < CALL_TIME + Duration::from_secs(2), "stopped after {took:?}");
    }

    #[test]
    fn a_module_that_imports_more_is_refused() {
        // (module (import "env" "x" (func)) (memory (export "memory") 1))
        let bytes: &[u8] = &[
            0, 97, 115, 109, 1, 0, 0, 0, 1, 4, 1, 96, 0, 0, 2, 9, 1, 3, 101, 110, 118, 1, 120, 0, 0, 5, 3, 1, 0, 1, 7, 10, 1, 6, 109, 101, 109, 111,
            114, 121, 2, 0,
        ];
        let e = AudioModule::load(bytes, None).err().expect("refused").to_string();
        assert!(e.contains("env.x"), "{e}");
    }
}
