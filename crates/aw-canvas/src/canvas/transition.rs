//! A scene on its way to another: what is drawn over the canvas meanwhile.
//!
//! The canvas is drawn as ever (one scene, bottom first), and then up to three things go
//! over all of it, each as strong as it is asked for: another scene (a fade from the one
//! to the other), a color (a fade through black, say), and a picture (a cover that hides
//! the change under it). Who asks decides which scene is underneath when, and how strong
//! each thing is from one picture to the next: here they are only drawn, in the same
//! send to the graphics card as the scene itself.

use std::num::NonZeroU64;

use anyhow::Result;

use super::{Canvas, FORMAT, Target};
use crate::LayerSpec;

/// What goes over a scene, in this order. Strengths are 0 (not there) to 1 (all that is
/// seen).
#[derive(Default)]
pub struct Over<'a> {
    /// Another scene.
    pub scene: Option<(&'a [LayerSpec<'a>], f32)>,
    /// A color (red, green, blue from 0 to 1).
    pub color: Option<([f32; 3], f32)>,
    /// A picture.
    pub picture: Option<Cover>,
}

/// A layer's picture over the whole canvas: as large as it has to be to cover it, its
/// shape kept, in the middle.
pub struct Cover {
    pub key: u64,
    pub strength: f32,
    /// The picture has see-through parts of its own. A video's pictures say nothing of
    /// that worth believing.
    pub alpha: bool,
}

/// The numbers one of these draws is given (`Over` in the shader).
const NUMBERS: u64 = 3 * 4 * 4;

pub(super) struct Parts {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    /// Room for three draws, `stride` apart.
    uniforms: wgpu::Buffer,
    stride: u64,
    /// The other scene is drawn here first.
    scratch: Option<Target>,
}

impl Parts {
    fn new(device: &wgpu::Device) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("canvas transition"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: NonZeroU64::new(NUMBERS),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("canvas transition"),
            source: wgpu::ShaderSource::Wgsl(include_str!("transition.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("canvas transition"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        // Over what is there, by its own alpha; the canvas stays whole.
        let over = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("canvas transition"),
            layout: Some(&pipeline_layout),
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
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: FORMAT,
                    blend: Some(over),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let stride =
            NUMBERS.next_multiple_of(device.limits().min_uniform_buffer_offset_alignment as u64);
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("canvas transition"),
            size: stride * 3,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            pipeline,
            layout,
            uniforms,
            stride,
            scratch: None,
        }
    }
}

/// The part of a picture (`content` of a texture `size` large) that covers a canvas of
/// `canvas` with its shape kept, as the shader's `rect`: how much of the texture, and
/// from where.
fn covering(content: (u32, u32), size: (u32, u32), canvas: (u32, u32)) -> [f32; 4] {
    let (cw, ch) = (content.0.max(1) as f32, content.1.max(1) as f32);
    let (tw, th) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let (w, h) = (canvas.0.max(1) as f32, canvas.1.max(1) as f32);
    let scale = (w / cw).max(h / ch);
    // What of the picture is seen, in its own pixels.
    let (sw, sh) = (w / scale, h / scale);
    [sw / tw, sh / th, (cw - sw) / 2.0 / tw, (ch - sh) / 2.0 / th]
}

impl Canvas {
    /// Draws `base` into `target` as [`Canvas::render`] does, with `over` on top of it.
    pub fn render_over(
        &mut self,
        base: &[LayerSpec],
        over: &Over,
        target: &wgpu::TextureView,
    ) -> Result<()> {
        if self.transition.is_none() {
            self.transition = Some(Parts::new(&self.device));
        }
        let size = self.size;
        self.begin_program();
        let mut steps = self.layers(base, target, size)?;
        // Each draw: the texture it reads, and its numbers.
        let mut draws: Vec<(wgpu::TextureView, [f32; 12])> = Vec::new();
        if let Some((scene, strength)) = over.scene {
            if self
                .transition
                .as_ref()
                .is_some_and(|p| p.scratch.is_none())
            {
                let made = self.target(size, false);
                self.transition.as_mut().expect("made above").scratch = Some(made);
            }
            let scratch = self
                .transition
                .as_ref()
                .and_then(|p| p.scratch.as_ref())
                .expect("made above");
            let (into, read) = (scratch.levels[0].0.clone(), scratch.view.clone());
            steps.extend(self.layers(scene, &into, size)?);
            let s = strength.clamp(0.0, 1.0);
            draws.push((
                read,
                [
                    1.0, 1.0, 0.0, 0.0, // all of it
                    0.0, 0.0, 0.0, s, //
                    0.0, 1.0, 0.0, 0.0,
                ],
            ));
        }
        if let Some((rgb, strength)) = over.color {
            draws.push((
                self.white.clone(),
                [
                    1.0,
                    1.0,
                    0.0,
                    0.0,
                    rgb[0],
                    rgb[1],
                    rgb[2],
                    strength.clamp(0.0, 1.0),
                    1.0,
                    0.0,
                    0.0,
                    0.0,
                ],
            ));
        }
        if let Some(cover) = &over.picture
            && let Some(slot) = self.slots.get(&cover.key)
        {
            let rect = covering(slot.content, slot.size, size);
            draws.push((
                slot.view.clone(),
                [
                    rect[0],
                    rect[1],
                    rect[2],
                    rect[3],
                    0.0,
                    0.0,
                    0.0,
                    cover.strength.clamp(0.0, 1.0),
                    0.0,
                    if cover.alpha { 0.0 } else { 1.0 },
                    0.0,
                    0.0,
                ],
            ));
        }
        let parts = self.transition.as_ref().expect("made above");
        let stride = parts.stride as usize;
        let mut bytes = vec![0u8; stride * 3];
        for (i, (_, numbers)) in draws.iter().enumerate() {
            for (j, value) in numbers.iter().enumerate() {
                let at = i * stride + j * 4;
                bytes[at..at + 4].copy_from_slice(&value.to_ne_bytes());
            }
        }
        self.queue.write_buffer(&parts.uniforms, 0, &bytes);
        let binds: Vec<wgpu::BindGroup> = draws
            .iter()
            .map(|(view, _)| {
                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &parts.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &parts.uniforms,
                                offset: 0,
                                size: NonZeroU64::new(NUMBERS),
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(view),
                        },
                    ],
                })
            })
            .collect();
        let pipeline = parts.pipeline.clone();
        let target = target.clone();
        self.submit_then(&steps, |encoder| {
            for (i, bind) in binds.iter().enumerate() {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, bind, &[(i * stride) as u32]);
                pass.draw(0..4, 0..1);
            }
        });
        self.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Filter, Picture, adapters, open};

    fn canvas(width: u32, height: u32) -> Canvas {
        let adapter = adapters().into_iter().next().expect("a graphics card");
        let (device, queue) = open(&adapter).unwrap();
        Canvas::new(device, queue, width, height, Filter::Fast).unwrap()
    }

    fn solid(c: &mut Canvas, key: u64, size: (u32, u32), bgra: [u8; 4]) {
        let pixels: Vec<u8> = (0..size.0 * size.1).flat_map(|_| bgra).collect();
        c.upload(key, size.0, size.1, &pixels).unwrap();
    }

    fn drawn(c: &mut Canvas, base: &[LayerSpec], over: &Over) -> Picture {
        let target = c.new_target();
        c.render_over(base, over, &target.create_view(&Default::default()))
            .unwrap();
        c.read(&target, c.size().0, c.size().1).unwrap()
    }

    fn pixel(p: &Picture, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * p.width + x) * 4) as usize;
        p.pixels[at..at + 4].try_into().unwrap()
    }

    fn near(a: [u8; 4], b: [u8; 4]) -> bool {
        a.iter()
            .zip(b)
            .all(|(x, y)| (*x as i32 - y as i32).abs() <= 3)
    }

    fn layer(key: u64) -> [LayerSpec<'static>; 1] {
        [LayerSpec {
            key,
            effects: &[],
            place: None,
        }]
    }

    #[test]
    fn one_scene_fades_into_another() {
        let mut c = canvas(320, 180);
        solid(&mut c, 1, (320, 180), [0, 0, 255, 255]);
        solid(&mut c, 2, (320, 180), [0, 255, 0, 255]);
        let (red, green) = (layer(1), layer(2));
        for (strength, want) in [
            (0.0, [0, 0, 255, 255]),
            (0.5, [0, 128, 128, 255]),
            (1.0, [0, 255, 0, 255]),
        ] {
            let over = Over {
                scene: Some((&green, strength)),
                ..Default::default()
            };
            let found = pixel(&drawn(&mut c, &red, &over), 160, 90);
            assert!(near(found, want), "{strength}: {found:?}");
        }
        // Nothing over it: the scene as it is.
        let found = pixel(&drawn(&mut c, &red, &Over::default()), 160, 90);
        assert!(near(found, [0, 0, 255, 255]), "{found:?}");
    }

    #[test]
    fn a_color_and_a_picture_go_over_the_scene() {
        let mut c = canvas(320, 180);
        solid(&mut c, 1, (320, 180), [0, 0, 255, 255]);
        let red = layer(1);
        let over = Over {
            color: Some(([0.0, 0.0, 1.0], 0.5)),
            ..Default::default()
        };
        let found = pixel(&drawn(&mut c, &red, &over), 160, 90);
        assert!(near(found, [128, 0, 128, 255]), "{found:?}");

        // A picture taller than the canvas, white on the left and see-through on the
        // right: it covers the canvas, and its own alpha is kept if it has one.
        let cover: Vec<u8> = (0..200 * 200)
            .flat_map(|i| {
                if i % 200 < 100 {
                    [255u8; 4]
                } else {
                    [0, 0, 0, 0]
                }
            })
            .collect();
        c.upload(9, 200, 200, &cover).unwrap();
        let with = |alpha, strength| Over {
            picture: Some(Cover {
                key: 9,
                strength,
                alpha,
            }),
            ..Default::default()
        };
        let p = drawn(&mut c, &red, &with(true, 1.0));
        assert!(near(pixel(&p, 40, 90), [255, 255, 255, 255]));
        assert!(near(pixel(&p, 280, 90), [0, 0, 255, 255]));
        let p = drawn(&mut c, &red, &with(true, 0.5));
        assert!(near(pixel(&p, 40, 90), [128, 128, 255, 255]));
        // Taken as having none: its right half is black.
        let p = drawn(&mut c, &red, &with(false, 1.0));
        assert!(near(pixel(&p, 280, 90), [0, 0, 0, 255]));
        // A picture that is not there covers nothing.
        let gone = Over {
            picture: Some(Cover {
                key: 77,
                strength: 1.0,
                alpha: true,
            }),
            ..Default::default()
        };
        assert!(near(
            pixel(&drawn(&mut c, &red, &gone), 40, 90),
            [0, 0, 255, 255]
        ));
    }

    #[test]
    fn a_picture_covers_the_canvas_with_its_shape_kept() {
        // Square picture, wide canvas: all of its width, the middle of its height.
        let r = covering((200, 200), (200, 200), (320, 180));
        assert!((r[0] - 1.0).abs() < 1e-5 && (r[2]).abs() < 1e-5);
        assert!((r[1] - 0.5625).abs() < 1e-5 && (r[3] - 0.21875).abs() < 1e-5);
        // The picture fills only part of its texture.
        let r = covering((320, 180), (640, 360), (320, 180));
        assert_eq!(r, [0.5, 0.5, 0.0, 0.0]);
    }
}
