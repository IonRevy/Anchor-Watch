//! Plugins' video effects. A plugin's effect is its own WGSL with the canvas's prelude
//! before it (the start of `shaders.wgsl`: `Draw`, the bindings, `V`, `vs`, `take` and
//! `luma`), and one more picture, `prev`: what the effect drew last frame. Its passes are
//! drawn in order like a built-in effect's, each into a working picture, reading the one
//! the pass before drew. Its settings are `d.p0` to `d.p2`, the part's own first, then
//! the plugin-wide ones.
//!
//! The canvas knows nothing of plugins themselves: it asks the loader the app gave it
//! for a part's shader, every time it draws one, and compiles it again when the
//! shader's version changes. A shader that does not compile does nothing (and says so
//! once in the log), rather than stopping the canvas.

use std::collections::BTreeMap;

use super::effects::{NONE, free};
use super::{Canvas, FORMAT, FULL, Pipe, Stage, Step, draw, extent, rows};
use crate::{PluginPart, PluginShader, PluginValue};

pub(super) type PluginLoader = Box<dyn Fn(&str) -> Option<PluginPart> + Send>;

/// A filter's values in order: each the effect's own, else the filter's default, kept
/// within its range; 12 at most, and how many there are.
pub(super) fn values(settings: &[PluginValue], given: &BTreeMap<String, f32>) -> ([f32; 12], usize) {
    let mut flat = [0.0f32; 12];
    let own = settings.iter().map(|s| {
        let v = given.get(&s.key).copied().filter(|v| v.is_finite()).unwrap_or(s.default);
        v.clamp(s.min.min(s.max), s.max.max(s.min))
    });
    let mut count = 0;
    for (slot, v) in own.take(12).enumerate() {
        flat[slot] = v;
        count = slot + 1;
    }
    (flat, count)
}

/// What every plugin pass is drawn with.
pub(super) struct Parts {
    /// The picture, a mask (always none) and `prev`.
    pictures: wgpu::BindGroupLayout,
    layout: wgpu::PipelineLayout,
    /// One black, see-through pixel: `prev` for an effect that keeps no history.
    black: wgpu::TextureView,
}

/// What goes before a plugin's shader: the canvas's own shaders up to their first effect,
/// then `prev`. A plugin's line numbers in an error count these lines too.
pub fn plugin_prelude() -> String {
    let all = include_str!("../shaders.wgsl");
    let end = all.find("@fragment").unwrap_or(all.len());
    format!(
        "{}\n// What the effect drew last frame (black at first), laid out as `tex` is.\n@group(1) @binding(2) var prev: texture_2d<f32>;\n\n// The plugin's own settings, in their order: plugin.v0.x is the first. (The filter's are\n// d.p0 to d.p2.)\nstruct PluginSettings {{\n    v0: vec4f,\n    v1: vec4f,\n}}\n@group(1) @binding(3) var<uniform> plugin: PluginSettings;\n\n",
        &all[..end]
    )
}

impl Canvas {
    /// Where plugins' effects come from, by part (`<plugin id>/<part id>`). None: the
    /// effect does nothing (its plugin is off, or not there).
    pub fn set_plugin_loader(&mut self, loader: impl Fn(&str) -> Option<PluginPart> + Send + 'static) {
        self.plugin_loader = Some(Box::new(loader));
    }

    fn plugin_parts(&mut self) -> &Parts {
        if self.plugin_parts.is_none() {
            let picture = |binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            };
            let own = wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(32),
                },
                count: None,
            };
            let pictures = self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("plugin pictures"),
                entries: &[picture(0), picture(1), picture(2), own],
            });
            let layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("plugin"),
                bind_group_layouts: &[Some(&self.globals_layout), Some(&pictures)],
                immediate_size: 0,
            });
            let black = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("no history"),
                size: extent((1, 1)),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            self.queue.write_texture(black.as_image_copy(), &[0, 0, 0, 0], rows(4), extent((1, 1)));
            let black = black.create_view(&Default::default());
            self.plugin_parts = Some(Parts { pictures, layout, black });
        }
        self.plugin_parts.as_ref().expect("made above")
    }

    /// A part's passes, compiled the first time it is drawn and again when its version
    /// changes. None for one that does not compile.
    fn plugin_pipes(&mut self, part: &str, shader: &PluginShader) -> Option<Vec<wgpu::RenderPipeline>> {
        if let Some((version, pipes)) = self.plugins.get(part)
            && *version == shader.version
        {
            return pipes.clone();
        }
        let layout = self.plugin_parts().layout.clone();
        let prelude = plugin_prelude();
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(part),
            source: wgpu::ShaderSource::Wgsl(format!("{prelude}{}", shader.source).into()),
        });
        let pipes: Vec<_> = shader
            .passes
            .iter()
            .map(|entry| {
                self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some("vs"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleStrip,
                        ..Default::default()
                    },
                    depth_stencil: None,
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: FORMAT,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            })
            .collect();
        let made = match pollster::block_on(scope.pop()) {
            None if !pipes.is_empty() => Some(pipes),
            None => None,
            Some(error) => {
                eprintln!(
                    "canvas: the plugin effect {part} does not compile (its line numbers count {} lines of the canvas's prelude first): {error}",
                    prelude.lines().count()
                );
                None
            }
        };
        self.plugins.insert(part.to_string(), (shader.version.clone(), made.clone()));
        made
    }

    /// The buffer that holds plugin `part`'s own settings for its shader, written with
    /// `values` (the same for every layer the part is on).
    fn plugin_settings(&mut self, part: &str, values: &[f32]) -> wgpu::Buffer {
        let buffer = self
            .plugin_buffers
            .entry(part.to_string())
            .or_insert_with(|| {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("plugin settings"),
                    size: 32,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .clone();
        let mut bytes = [0u8; 32];
        for (i, v) in values.iter().take(8).enumerate() {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
        }
        self.queue.write_buffer(&buffer, 0, &bytes);
        buffer
    }

    /// The picture plugin effect `name` of layer `key` drew last frame, `size` large: its
    /// view to read, and to draw into. Black when it is new.
    fn history(&mut self, key: u64, name: &str, size: (u32, u32)) -> (wgpu::TextureView, wgpu::TextureView) {
        let fits = self.slots[&key].history.get(name).is_some_and(|t| t.size == size);
        if !fits {
            let made = self.target(size, false);
            self.slots.get_mut(&key).expect("the layer has a picture").history.insert(name.to_string(), made);
        }
        let t = &self.slots[&key].history[name];
        (t.view.clone(), t.levels[0].0.clone())
    }

    /// Plugin effect `part`, the `n`th of layer `key`'s effects, on `stage`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn plugin(
        &mut self,
        key: u64,
        n: usize,
        part: &str,
        values: &BTreeMap<String, f32>,
        stage: &Stage,
        size: (u32, u32),
        steps: &mut Vec<Step>,
    ) -> Option<Stage> {
        let shader = match (self.plugin_loader.as_ref()?)(part)? {
            PluginPart::Shader(shader) => shader,
            PluginPart::Helper(helper) => return self.helper_effect(key, n, part, values, stage, helper, steps),
        };
        let pipes = self.plugin_pipes(part, &shader)?;
        // The part's settings in their order, then the plugin's.
        let (flat, _) = self::values(&shader.settings, values);
        let own = self.plugin_settings(part, &shader.plugin);
        let params = [
            [flat[0], flat[1], flat[2], flat[3]],
            [flat[4], flat[5], flat[6], flat[7]],
            [flat[8], flat[9], flat[10], flat[11]],
        ];
        let a = free(&[stage.work]);
        let b = free(&[stage.work, Some(a)]);
        let whole = (0, 0, stage.content.0, stage.content.1);
        // Every pass reads a picture laid out as `prev` is: a working picture `size` large.
        let mut now = if stage.size == size {
            stage.clone()
        } else {
            self.pass(key, size, a, stage.content, Pipe::Copy, stage, whole, NONE, None, steps)
        };
        let history = shader.history.then(|| self.history(key, &format!("{n}/{part}"), size));
        let prev = match &history {
            Some((read, _)) => read.clone(),
            None => self.plugin_parts().black.clone(),
        };
        for pipe in pipes {
            let to = if now.work == Some(a) { b } else { a };
            let bind = {
                let pictures = &self.plugin_parts.as_ref().expect("made above").pictures;
                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: pictures,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&now.view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&self.white),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&prev),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: own.as_entire_binding(),
                        },
                    ],
                })
            };
            now = self.pass(key, size, to, stage.content, Pipe::Copy, &now, whole, params, Some(bind), steps);
            if let Some(Step { draw: Some(d), .. }) = steps.last_mut() {
                d.custom = Some(pipe);
            }
        }
        if self.keep_history
            && let Some((_, into)) = history
        {
            steps.push(draw(&into, stage.content, Pipe::Copy, &now, FULL, whole, NONE, None));
        }
        Some(now)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{Effect, Filter, LayerSpec, Picture, PluginValue, adapters, open};

    fn canvas() -> Canvas {
        let adapter = adapters().into_iter().next().expect("a graphics card");
        let (device, queue) = open(&adapter).unwrap();
        Canvas::new(device, queue, 64, 64, Filter::Fast).unwrap()
    }

    fn drawn(c: &mut Canvas, effects: &[Effect]) -> Picture {
        let target = c.new_target();
        let layers = [LayerSpec { key: 1, effects, place: None }];
        c.render(&layers, &target.create_view(&Default::default())).unwrap();
        c.read(&target, 64, 64).unwrap()
    }

    /// The red of the pixel in the middle.
    fn red_at(p: &Picture) -> i32 {
        p.pixels[(((p.height / 2) * p.width + p.width / 2) * 4 + 2) as usize] as i32
    }

    fn effect(part: &str, settings: &[(&str, f32)]) -> Effect {
        Effect::Plugin {
            part: part.into(),
            settings: settings.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        }
    }

    const SHADERS: &str = "
@fragment
fn fs_scale(i: V) -> @location(0) vec4f {
    let c = take(i.uv);
    return vec4f(c.rgb * d.p0.x, c.a);
}

// The plugin's own first setting, not the filter's.
@fragment
fn fs_own(i: V) -> @location(0) vec4f {
    let c = take(i.uv);
    return vec4f(c.rgb * plugin.v0.x, c.a);
}

// Half this frame, half what it drew last frame.
@fragment
fn fs_blend(i: V) -> @location(0) vec4f {
    let then = textureSampleLevel(prev, smp, clamp(i.uv, d.uv_clamp.xy, d.uv_clamp.zw), 0.0);
    return vec4f(take(i.uv).rgb * 0.5 + then.rgb * 0.5, 1.0);
}
";

    fn loader(id: &str) -> Option<PluginPart> {
        let one = |passes: &[&str], history: bool, source: &str| {
            Some(PluginPart::Shader(Arc::new(PluginShader {
                version: "1".into(),
                source: source.into(),
                passes: passes.iter().map(|p| p.to_string()).collect(),
                history,
                settings: vec![PluginValue { key: "amount".into(), default: 0.5, min: 0.0, max: 1.0 }],
                plugin: vec![0.25],
            })))
        };
        match id {
            "test/scale" => one(&["fs_scale"], false, SHADERS),
            "test/twice" => one(&["fs_scale", "fs_scale"], false, SHADERS),
            "test/blend" => one(&["fs_blend"], true, SHADERS),
            "test/broken" => one(&["fs_scale"], false, "this is not WGSL"),
            "test/own" => one(&["fs_own"], false, SHADERS),
            _ => None,
        }
    }

    #[test]
    fn a_plugin_shader_runs_with_its_settings() {
        let mut c = canvas();
        c.set_plugin_loader(loader);
        c.upload(1, 32, 32, &[0, 0, 200, 255].repeat(32 * 32)).unwrap();
        // The setting's default (0.5), a value given, and one past its end (kept to 1).
        assert!((red_at(&drawn(&mut c, &[effect("test/scale", &[])])) - 100).abs() <= 2);
        assert!((red_at(&drawn(&mut c, &[effect("test/scale", &[("amount", 0.25)])])) - 50).abs() <= 2);
        assert!((red_at(&drawn(&mut c, &[effect("test/scale", &[("amount", 9.0)])])) - 200).abs() <= 2);
        // The plugin's own setting (0.25), apart from the filter's.
        assert!((red_at(&drawn(&mut c, &[effect("test/own", &[("amount", 1.0)])])) - 50).abs() <= 2);
        // Two passes: each reads what the one before drew.
        assert!((red_at(&drawn(&mut c, &[effect("test/twice", &[])])) - 50).abs() <= 2);
        // One the loader has no shader for, and one that does not compile: nothing
        // happens, and the canvas goes on drawing.
        assert!((red_at(&drawn(&mut c, &[effect("test/none", &[])])) - 200).abs() <= 2);
        assert!((red_at(&drawn(&mut c, &[effect("test/broken", &[])])) - 200).abs() <= 2);
    }

    /// The webcam denoiser in this repository compiles with this canvas's prelude, every
    /// part of it, and draws (a change to the prelude that broke it would show here).
    #[test]
    fn the_denoise_plugin_compiles_here() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Plugins/Webcam Image Denoise/plugin/video/denoise.wgsl");
        let Ok(source) = std::fs::read_to_string(path) else {
            return;
        };
        let parts: [(&str, &[&str]); 3] = [
            ("temporal", &["fs_temporal"]),
            ("temporal-chroma", &["fs_temporal", "fs_chroma", "fs_moving"]),
            ("motion-compensated", &["fs_motion", "fs_chroma", "fs_atrous_near", "fs_atrous_far"]),
        ];
        let mut c = canvas();
        let shaders: Vec<(String, Arc<PluginShader>)> = parts
            .iter()
            .map(|(id, passes)| {
                let value = |key: &str, default: f32, max: f32| PluginValue { key: key.into(), default, min: 0.0, max };
                let shader = PluginShader {
                    version: "1".into(),
                    source: source.clone(),
                    passes: passes.iter().map(|p| p.to_string()).collect(),
                    history: true,
                    settings: vec![value("strength", 80.0, 100.0), value("grain", 35.0, 100.0), value("color", 60.0, 100.0), value("moving", 30.0, 100.0), value("reach", 0.0, 1.0)],
                    plugin: vec![0.25],
                };
                (format!("denoise/{id}"), Arc::new(shader))
            })
            .collect();
        let lookup = shaders.clone();
        c.set_plugin_loader(move |id| lookup.iter().find(|(x, _)| x == id).map(|(_, s)| PluginPart::Shader(s.clone())));
        c.upload(1, 32, 32, &[40, 90, 160, 255].repeat(32 * 32)).unwrap();
        for (id, _) in &shaders {
            for _ in 0..3 {
                drawn(&mut c, &[effect(id, &[])]);
            }
            assert!(matches!(c.plugins.get(id.as_str()), Some((_, Some(_)))), "{id} did not compile");
            // A flat picture stays itself once the past frames have caught up.
            assert!((red_at(&drawn(&mut c, &[effect(id, &[])])) - 160).abs() <= 6, "{id}");
        }
    }

    #[test]
    fn prev_is_what_the_effect_drew_last_frame() {
        let mut c = canvas();
        c.set_plugin_loader(loader);
        c.upload(1, 32, 32, &[0, 0, 255, 255].repeat(32 * 32)).unwrap();
        let blend = [effect("test/blend", &[])];
        // Black at first, then closer to the picture each frame: 1/2, 3/4, 7/8.
        assert!((red_at(&drawn(&mut c, &blend)) - 128).abs() <= 3);
        assert!((red_at(&drawn(&mut c, &blend)) - 191).abs() <= 3);
        // A preview reads it but leaves it as it was.
        let snap = c.snapshot(1, &blend).unwrap().unwrap();
        assert!((red_at(&snap) - 223).abs() <= 3, "{}", red_at(&snap));
        assert!((red_at(&drawn(&mut c, &blend)) - 223).abs() <= 3);
    }
}
