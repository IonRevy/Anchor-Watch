//! Plugins' audio filters (role `studio.audio-filter`) in a source's effects. The mixer
//! knows nothing of plugins: the app gives it a loader that, for a part's name, says
//! what its settings are and makes a running filter for so many channels. A filter is
//! made on a thread of its own (reading a model can take a moment), and until it is
//! ready the sound goes through as it came. One that fails is let go of, with the reason
//! in the log, and the sound goes through.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use crate::CHANNELS;

/// A plugin's filter, running: one channel at a time, any number of samples.
pub trait PluginAudio: Send {
    /// Works on one channel's samples, in place.
    fn process(&mut self, channel: usize, samples: &mut [f32]) -> Result<(), String>;
    /// One of its values changed, by its position.
    fn set(&mut self, setting: u32, value: f32);
}

/// One of a plugin audio part's settings: the value it takes when an effect has none, and
/// the range a value is kept within.
#[derive(Debug, Clone)]
pub struct PluginAudioValue {
    pub key: String,
    pub default: f32,
    pub min: f32,
    pub max: f32,
}

type Make = dyn Fn(usize, &[f32]) -> Result<Box<dyn PluginAudio>, String> + Send + Sync;

/// What the loader gives for a part.
pub struct PluginAudioPart {
    /// Changes when the plugin does (or is started again): its filters are made afresh.
    pub version: String,
    /// Its settings in order.
    pub settings: Vec<PluginAudioValue>,
    /// Makes a filter for so many channels, with its values in order.
    pub make: Box<Make>,
}

type Loader = dyn Fn(&str) -> Option<Arc<PluginAudioPart>> + Send + Sync;

static LOADER: Mutex<Option<Arc<Loader>>> = Mutex::new(None);
/// Counts the changes to plugins (one turned on or off, installed, its settings changed),
/// so a running effect asks the loader again.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Where plugins' audio filters come from, by part (`<plugin id>/<part id>`). None: the
/// effect does nothing (its plugin is off, or not there).
pub fn set_loader(loader: impl Fn(&str) -> Option<Arc<PluginAudioPart>> + Send + Sync + 'static) {
    *LOADER.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(loader));
    plugins_changed();
}

/// Something about plugins changed: every plugin effect asks the loader again.
pub fn plugins_changed() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

fn load(part: &str) -> Option<Arc<PluginAudioPart>> {
    let loader = LOADER.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
    loader(part)
}

/// A part's values in order: each the effect's own, else the part's default, kept within
/// its range.
pub fn values(settings: &[PluginAudioValue], given: &BTreeMap<String, f32>) -> Vec<f32> {
    settings
        .iter()
        .map(|s| {
            let v = given.get(&s.key).copied().filter(|v| v.is_finite()).unwrap_or(s.default);
            v.clamp(s.min.min(s.max), s.max.max(s.min))
        })
        .collect()
}

/// One plugin filter in a chain.
pub(crate) struct PluginUnit {
    pub(crate) part: String,
    given: BTreeMap<String, f32>,
    generation: u64,
    spec: Option<Arc<PluginAudioPart>>,
    making: Option<Receiver<Result<Box<dyn PluginAudio>, String>>>,
    running: Option<Box<dyn PluginAudio>>,
    /// The values the running filter has.
    sent: Vec<f32>,
    one: Vec<f32>,
    /// It failed: not made again until something changes.
    failed: bool,
}

impl PluginUnit {
    pub(crate) fn new(part: &str, given: &BTreeMap<String, f32>) -> Self {
        let mut unit = PluginUnit {
            part: part.to_string(),
            given: given.clone(),
            generation: u64::MAX,
            spec: None,
            making: None,
            running: None,
            sent: Vec::new(),
            one: Vec::new(),
            failed: false,
        };
        unit.refresh();
        unit
    }

    /// Asks the loader again, and makes the filter afresh if the part changed.
    fn refresh(&mut self) {
        let now = GENERATION.load(Ordering::Relaxed);
        if now == self.generation {
            return;
        }
        self.generation = now;
        let spec = load(&self.part);
        let same = match (&spec, &self.spec) {
            (Some(a), Some(b)) => a.version == b.version,
            (None, None) => true,
            _ => false,
        };
        if same && (self.running.is_some() || self.making.is_some() || self.failed) {
            // The same filter: only its starting values may have changed.
            self.spec = spec;
            self.send_values();
            return;
        }
        self.running = None;
        self.making = None;
        self.failed = false;
        self.spec = spec;
        let Some(spec) = self.spec.clone() else {
            return;
        };
        let values = values(&spec.settings, &self.given);
        // What the filter will be made with: anything that changes meanwhile is sent after.
        self.sent = values.clone();
        let (done, made) = mpsc::channel();
        let part = self.part.clone();
        std::thread::Builder::new()
            .name(format!("plugin {part}"))
            .spawn(move || {
                let _ = done.send((spec.make)(CHANNELS, &values));
            })
            .ok();
        self.making = Some(made);
    }

    /// Takes new values. False if it is another part.
    pub(crate) fn set(&mut self, part: &str, given: &BTreeMap<String, f32>) -> bool {
        if part != self.part {
            return false;
        }
        self.given = given.clone();
        self.send_values();
        true
    }

    fn send_values(&mut self) {
        let (Some(spec), Some(running)) = (&self.spec, &mut self.running) else {
            return;
        };
        let now = values(&spec.settings, &self.given);
        for (i, v) in now.iter().enumerate() {
            if self.sent.get(i) != Some(v) {
                running.set(i as u32, *v);
            }
        }
        self.sent = now;
    }

    pub(crate) fn run(&mut self, samples: &mut [f32]) {
        self.refresh();
        if let Some(made) = &self.making {
            match made.try_recv() {
                Ok(Ok(filter)) => {
                    self.making = None;
                    self.running = Some(filter);
                    // Made with the values of when it was asked for: what changed since goes now.
                    self.send_values();
                }
                Ok(Err(why)) => {
                    eprintln!("mixer: the plugin filter {} could not start: {why}", self.part);
                    self.making = None;
                    self.failed = true;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.making = None;
                    self.failed = true;
                }
            }
        }
        let Some(filter) = &mut self.running else {
            return;
        };
        for c in 0..CHANNELS {
            self.one.clear();
            self.one.extend(samples.iter().skip(c).step_by(CHANNELS));
            if let Err(why) = filter.process(c, &mut self.one) {
                eprintln!("mixer: the plugin filter {} stopped: {why}; the sound goes through as it comes", self.part);
                self.running = None;
                self.failed = true;
                return;
            }
            for (s, done) in samples.iter_mut().skip(c).step_by(CHANNELS).zip(self.one.iter()) {
                *s = *done;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::{AudioEffect, Chain};

    /// A filter that scales by its first value, as a plugin's would by its strength.
    struct Scale(f32);

    impl PluginAudio for Scale {
        fn process(&mut self, _: usize, samples: &mut [f32]) -> Result<(), String> {
            for s in samples.iter_mut() {
                *s *= self.0;
            }
            Ok(())
        }
        fn set(&mut self, setting: u32, value: f32) {
            if setting == 0 {
                self.0 = value;
            }
        }
    }

    #[test]
    fn a_plugin_filter_runs_once_made_and_takes_its_values() {
        set_loader(|part| {
            (part == "test/scale").then(|| {
                Arc::new(PluginAudioPart {
                    version: "1".into(),
                    settings: vec![PluginAudioValue { key: "amount".into(), default: 0.5, min: 0.0, max: 1.0 }],
                    make: Box::new(|channels, values| {
                        assert_eq!(channels, CHANNELS);
                        Ok(Box::new(Scale(values[0])) as Box<dyn PluginAudio>)
                    }),
                })
            })
        });
        let effect = |amount: Option<f32>| AudioEffect::Plugin {
            part: "test/scale".into(),
            settings: amount.map(|a| BTreeMap::from([("amount".to_string(), a)])).unwrap_or_default(),
        };
        let mut chain = Chain::new(&[effect(None)]);
        // Until it is made the sound goes through; then it is the default's half.
        let mut out = vec![1.0f32; 960];
        for _ in 0..200 {
            out = vec![1.0f32; 960];
            chain.process(&mut out);
            if out[0] < 1.0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!((out[0] - 0.5).abs() < 1e-6, "{}", out[0]);
        // A new value reaches the running filter without making it again.
        chain.set(&[effect(Some(0.25))]);
        let mut out = vec![1.0f32; 960];
        chain.process(&mut out);
        assert!((out[0] - 0.25).abs() < 1e-6, "{}", out[0]);
        // A part the loader does not know does nothing.
        let mut other = Chain::new(&[AudioEffect::Plugin { part: "test/nope".into(), settings: BTreeMap::new() }]);
        let mut out = vec![1.0f32; 960];
        other.process(&mut out);
        assert_eq!(out[0], 1.0);
    }
}
