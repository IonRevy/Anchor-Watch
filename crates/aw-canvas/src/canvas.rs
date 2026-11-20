//! The canvas itself, the same on every system: wgpu textures in, a wgpu texture out.
//!
//! A frame is worked out as a list of steps first (each one draw into one texture), then
//! sent to the graphics card in one go: every step's numbers go into one buffer, and
//! each step is a pass of its own that reads its numbers from its place in that buffer.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use crate::{
    Effect, Filter, LayerSpec, MaskImage, Picture, SHRUNK, SMALL, SNAPSHOT, fit_inside, fit_place,
    quad, size_after,
};

mod effects;
mod helper;
mod plugin;
mod transition;
pub use plugin::plugin_prelude;
pub use transition::{Cover, Over};

/// Every picture the canvas draws into, and the canvas.
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

/// The graphics cards wgpu can draw on with this system's back end (Direct3D 12 on
/// Windows, Metal on a Mac, Vulkan on Linux).
pub fn adapters() -> Vec<wgpu::Adapter> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::PRIMARY;
    // wgpu's own checks stay on; the driver's debug layer (slow, and only there on a
    // developer's PC) stays off.
    desc.flags = wgpu::InstanceFlags::empty();
    let instance = wgpu::Instance::new(desc);
    pollster::block_on(instance.enumerate_adapters(wgpu::Backends::PRIMARY))
}

/// A device to draw the canvas with, on `adapter`.
pub fn open(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue)> {
    let limits = wgpu::Limits {
        max_texture_dimension_2d: adapter.limits().max_texture_dimension_2d,
        ..wgpu::Limits::default()
    };
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("canvas"),
        required_limits: limits,
        // Memory is taken as it is needed, not in large blocks ahead: a game may be
        // using the same card.
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    }))
    .map_err(|e| anyhow!("the graphics card gave no device to draw the canvas with: {e}"))
}

/// The numbers one draw is given (`Draw` in the shaders).
#[derive(Clone, Copy, Default)]
struct Constants {
    pos_x: [f32; 4],
    pos_y: [f32; 4],
    uv_rect: [f32; 4],
    uv_clamp: [f32; 4],
    texel: [f32; 4],
    p0: [f32; 4],
    p1: [f32; 4],
    p2: [f32; 4],
}

const CONSTANTS_SIZE: u64 = 8 * 4 * 4;

impl Constants {
    fn write(&self, out: &mut Vec<u8>) {
        for row in [
            self.pos_x,
            self.pos_y,
            self.uv_rect,
            self.uv_clamp,
            self.texel,
            self.p0,
            self.p1,
            self.p2,
        ] {
            for value in row {
                out.extend_from_slice(&value.to_ne_bytes());
            }
        }
    }
}

/// The whole target: corner (0, 0) is top left.
const FULL: ([f32; 4], [f32; 4]) = ([2.0, 0.0, -1.0, 0.0], [0.0, -2.0, 1.0, 0.0]);

/// Which shader a draw goes through.
#[derive(Clone, Copy)]
enum Pipe {
    Copy,
    /// Copy, over what is there, by its own alpha.
    Over,
    Color,
    Sharpen,
    Mask,
    Key,
    Checker,
    Blur,
    Pixelate,
    Gray,
    Vignette,
    Levels,
    Crt,
    Film,
    Glitch,
    Ascii,
    Dot,
    Lut,
    Shadow,
    Outline,
    Area,
    Clear,
}

/// Every [`Pipe`]'s shader, in its order, and whether it is drawn over what is there.
const PIPES: [(&str, bool); 22] = [
    ("fs_copy", false),
    ("fs_copy", true),
    ("fs_color", false),
    ("fs_sharpen", false),
    ("fs_mask", false),
    ("fs_key", false),
    ("fs_checker", false),
    ("fs_blur", false),
    ("fs_pixelate", false),
    ("fs_gray", false),
    ("fs_vignette", false),
    ("fs_levels", false),
    ("fs_crt", false),
    ("fs_film", false),
    ("fs_glitch", false),
    ("fs_ascii", false),
    ("fs_dot", false),
    ("fs_lut", false),
    ("fs_shadow", false),
    ("fs_outline", false),
    ("fs_area", false),
    ("fs_clear", false),
];

/// One pass: `target` cleared to black, or one draw into its top left `area`.
struct Step {
    target: wgpu::TextureView,
    draw: Option<Draw>,
}

struct Draw {
    area: (u32, u32),
    pipe: Pipe,
    /// A plugin's pass, drawn in `pipe`'s place.
    custom: Option<wgpu::RenderPipeline>,
    /// The picture read (and the mask picture).
    bind: wgpu::BindGroup,
    constants: Constants,
}

/// A picture that can be drawn into and read from, with smaller copies of itself if
/// asked for.
struct Target {
    texture: wgpu::Texture,
    /// All of it, to read from.
    view: wgpu::TextureView,
    bind: wgpu::BindGroup,
    /// Each size on its own, largest first: to draw into, and to make the next from.
    levels: Vec<(wgpu::TextureView, wgpu::BindGroup)>,
    size: (u32, u32),
}

/// One layer's picture, and two pictures its effects are worked out in, turn and turn
/// about.
struct Slot {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind: wgpu::BindGroup,
    size: (u32, u32),
    /// The part of the texture that holds the picture.
    content: (u32, u32),
    work: [Option<Target>; 3],
    /// How many times the picture has changed.
    changes: u64,
    /// A copy of the picture with smaller copies of itself, and the change it was made
    /// at: for layers that draw the picture much smaller than it is. It is made once
    /// for a picture, however many layers show it, and not again until it changes.
    shrunk: Option<(Target, u64)>,
    /// What each plugin effect with history drew last frame, by its place in the list
    /// and its part (`plugin::history`).
    history: HashMap<String, Target>,
}

/// A picture on its way through the effects.
#[derive(Clone)]
struct Stage {
    view: wgpu::TextureView,
    bind: wgpu::BindGroup,
    /// How large its texture is, and how much of it holds the picture.
    size: (u32, u32),
    content: (u32, u32),
    /// It has no alpha of its own.
    opaque: bool,
    /// Its colors are already multiplied by its alpha (what Direct2D and Core Graphics
    /// draw): they are divided by it again as it is read.
    premultiplied: bool,
    /// Which of the slot's working pictures it is in; None: the slot's own picture.
    work: Option<usize>,
    /// How many pixels round the picture hold what effects drew outside it (a shadow).
    pad: u32,
}

type MaskLoader = Box<dyn Fn(&str) -> Option<MaskImage> + Send>;
type ImageLoader = Box<dyn Fn(&str) -> Option<Picture> + Send>;

pub struct Canvas {
    device: wgpu::Device,
    queue: wgpu::Queue,
    size: (u32, u32),
    filter: Filter,
    /// Made when first drawn with: compiling them all would hold up the start.
    pipes: [Option<wgpu::RenderPipeline>; PIPES.len()],
    module: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    /// Color tables by id; None for one that could not be loaded.
    images: HashMap<String, Option<(wgpu::TextureView, f32)>>,
    image_loader: Option<ImageLoader>,
    /// When the canvas was made: what moving effects count their time from.
    started: std::time::Instant,
    globals_layout: wgpu::BindGroupLayout,
    pictures_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// One white pixel: the mask of a draw that has none.
    white: wgpu::TextureView,
    /// Every step's numbers, `stride` apart, with room for `room` steps.
    uniforms: wgpu::Buffer,
    globals: wgpu::BindGroup,
    room: u64,
    stride: u64,
    /// What a scene on its way to another is drawn with, made when the first one is.
    transition: Option<transition::Parts>,
    slots: HashMap<u64, Slot>,
    /// Mask pictures by id; None for one that could not be loaded.
    masks: HashMap<String, Option<wgpu::TextureView>>,
    mask_loader: Option<MaskLoader>,
    snap: Option<Target>,
    small: Option<Target>,
    /// What wgpu last refused, if anything, since it was last looked at.
    refused: Arc<Mutex<Option<String>>>,
    /// Where plugins' effects come from, by part.
    plugin_loader: Option<plugin::PluginLoader>,
    /// What every plugin pass is drawn with, made when the first is.
    plugin_parts: Option<plugin::Parts>,
    /// Each plugin effect's passes, by part, with the version they were compiled from;
    /// None for one that did not compile.
    plugins: HashMap<String, (String, Option<Vec<wgpu::RenderPipeline>>)>,
    /// Each plugin effect's buffer for the plugin's own settings, by part.
    plugin_buffers: HashMap<String, wgpu::Buffer>,
    /// This draw is the program's (`render`): plugin effects keep what they drew for the
    /// next frame. A preview's draw reads it without changing it.
    keep_history: bool,
    /// Helper effects' sessions, and what the next submission owes them.
    helpers: helper::Helpers,
    /// The layers whose own picture has see-through parts that count. Any other
    /// picture (a screen, a camera) is taken to have none, whatever its alpha holds.
    see_through: std::collections::HashSet<u64>,
}

impl Canvas {
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        width: u32,
        height: u32,
        filter: Filter,
    ) -> Result<Self> {
        let size = (width.max(2), height.max(2));
        // A draw wgpu refuses is reported by the next `render`, not by a panic.
        let refused = Arc::new(Mutex::new(None));
        let note = refused.clone();
        device.on_uncaptured_error(Arc::new(move |error| {
            *note.lock().unwrap_or_else(|e| e.into_inner()) = Some(error.to_string());
        }));

        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("canvas draw"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: NonZeroU64::new(CONSTANTS_SIZE),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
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
        let pictures_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("canvas pictures"),
            entries: &[picture(0), picture(1)],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("canvas"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("canvas"),
            bind_group_layouts: &[Some(&globals_layout), Some(&pictures_layout)],
            immediate_size: 0,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("canvas"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: if filter == Filter::Sharp { 8 } else { 1 },
            ..Default::default()
        });
        let white = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("no mask"),
            size: extent((1, 1)),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(white.as_image_copy(), &[255], rows(1), extent((1, 1)));
        let white = white.create_view(&Default::default());

        let stride = CONSTANTS_SIZE
            .next_multiple_of(device.limits().min_uniform_buffer_offset_alignment as u64);
        let room = 64;
        let (uniforms, globals) = uniforms(&device, &globals_layout, &sampler, stride, room);
        let made = Self {
            device,
            queue,
            size,
            filter,
            pipes: std::array::from_fn(|_| None),
            module,
            layout,
            images: HashMap::new(),
            image_loader: None,
            started: std::time::Instant::now(),
            globals_layout,
            pictures_layout,
            sampler,
            white,
            uniforms,
            globals,
            room,
            stride,
            transition: None,
            slots: HashMap::new(),
            masks: HashMap::new(),
            mask_loader: None,
            snap: None,
            small: None,
            refused,
            plugin_loader: None,
            plugin_parts: None,
            plugins: HashMap::new(),
            plugin_buffers: HashMap::new(),
            keep_history: false,
            helpers: Default::default(),
            see_through: Default::default(),
        };
        made.check()?;
        Ok(made)
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Where mask pictures come from, by id.
    pub fn set_mask_loader(&mut self, loader: impl Fn(&str) -> Option<MaskImage> + Send + 'static) {
        self.mask_loader = Some(Box::new(loader));
    }

    /// Where color tables (LUTs) come from, by id: `n` squares of `n` by `n` side by
    /// side (one for each step of blue, red across and green down), BGRA.
    pub fn set_image_loader(&mut self, loader: impl Fn(&str) -> Option<Picture> + Send + 'static) {
        self.image_loader = Some(Box::new(loader));
    }

    /// Whether any of `effects` looks different from one moment to the next, so that the
    /// canvas is to be drawn again though no picture changed.
    pub fn animated(effects: &[Effect]) -> bool {
        effects.iter().any(Effect::animated)
    }

    /// A picture the size of the canvas that [`Canvas::render`] can draw into and
    /// [`Canvas::read`] can read, for a system that has none of its own to give.
    pub fn new_target(&self) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("canvas"),
            size: extent(self.size),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    /// Layer `key`'s picture is `texture` from now on (BGRA or RGBA, eight bits each):
    /// whatever is in it when the canvas is drawn. Its top left `content` holds the
    /// picture.
    pub fn set_picture(&mut self, key: u64, texture: wgpu::Texture, content: (u32, u32)) {
        let size = (texture.width(), texture.height());
        let view = texture.create_view(&Default::default());
        let bind = self.bind(&view, &self.white);
        // Working pictures of the same size are kept, and so is what plugin effects drew.
        let (work, shrunk, changes, history) = match self.slots.remove(&key) {
            Some(old) if old.size == size => (old.work, old.shrunk, old.changes + 1, old.history),
            Some(old) => ([None, None, None], None, old.changes + 1, HashMap::new()),
            None => ([None, None, None], None, 0, HashMap::new()),
        };
        self.slots.insert(
            key,
            Slot {
                texture,
                view,
                bind,
                size,
                content: (content.0.clamp(1, size.0), content.1.clamp(1, size.1)),
                work,
                changes,
                shrunk,
                history,
            },
        );
    }

    /// Says that the picture in layer `key`'s texture has changed (the canvas cannot see
    /// that for itself), and how much of the texture holds it, from its top left corner.
    pub fn changed(&mut self, key: u64, content: (u32, u32)) {
        if let Some(slot) = self.slots.get_mut(&key) {
            slot.changes += 1;
            slot.content = (
                content.0.clamp(1, slot.size.0),
                content.1.clamp(1, slot.size.1),
            );
        }
    }

    /// Layer `key`'s picture from memory: `bgra` is blue, green, red, alpha for each
    /// pixel, rows packed.
    pub fn upload(&mut self, key: u64, width: u32, height: u32, bgra: &[u8]) -> Result<()> {
        if width == 0 || height == 0 || bgra.len() != (width * height * 4) as usize {
            bail!(
                "a picture of {width} x {height} is not {} bytes",
                bgra.len()
            );
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("picture"),
            size: extent((width, height)),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.queue.write_texture(
            texture.as_image_copy(),
            bgra,
            rows(width * 4),
            extent((width, height)),
        );
        self.set_picture(key, texture, (width, height));
        self.check()
    }

    /// The texture layer `key`'s picture is in, and its size.
    pub fn picture(&self, key: u64) -> Option<(&wgpu::Texture, (u32, u32))> {
        self.slots.get(&key).map(|s| (&s.texture, s.size))
    }

    /// Whether layer `key`'s own picture is see-through where its alpha says so. A
    /// capture's alpha means nothing and is ignored; a picture made to be laid over
    /// others (a plugin's source, before its helper has drawn) says yes here.
    pub fn set_see_through(&mut self, key: u64, on: bool) {
        if on {
            self.see_through.insert(key);
        } else {
            self.see_through.remove(&key);
        }
    }

    /// Lets go of a layer's picture.
    pub fn forget(&mut self, key: u64) {
        self.see_through.remove(&key);
        self.slots.remove(&key);
        self.forget_helpers(key);
    }

    /// Whether layer `key` has a picture.
    pub fn has(&self, key: u64) -> bool {
        self.slots.contains_key(&key)
    }

    /// The size of layer `key`'s picture once `effects` are applied; None if it has
    /// none.
    pub fn size_of(&self, key: u64, effects: &[Effect]) -> Option<(u32, u32)> {
        self.slots.get(&key).map(|s| size_after(s.content, effects))
    }

    /// Draws the layers into `target` (the size of the canvas, [`FORMAT`]), the first at
    /// the bottom, on black. A layer with no picture is left out.
    pub fn render(&mut self, layers: &[LayerSpec], target: &wgpu::TextureView) -> Result<()> {
        self.begin_program();
        let steps = self.layers(layers, target, self.size)?;
        self.submit(&steps);
        self.check()
    }

    /// Draws other layers than the canvas shows (a scene that is not on the program) as
    /// the canvas would show them, small enough to fit [`SMALL`].
    pub fn render_small(&mut self, layers: &[LayerSpec]) -> Result<Picture> {
        self.keep_history = false;
        let (w, h) = fit_inside(self.size, SMALL);
        let size = ((w & !1).max(2), (h & !1).max(2));
        if self.small.as_ref().is_none_or(|t| t.size != size) {
            self.small = Some(self.target(size, false));
        }
        let small = self.small.as_ref().expect("made above");
        let (view, texture) = (small.levels[0].0.clone(), small.texture.clone());
        let steps = self.layers(layers, &view, size)?;
        self.submit(&steps);
        self.read(&texture, size.0, size.1)
    }

    /// Layer `key`'s picture with `effects` applied, small enough to fit [`SNAPSHOT`],
    /// grey squares where it is see-through. None if it has no picture.
    pub fn snapshot(&mut self, key: u64, effects: &[Effect]) -> Result<Option<Picture>> {
        self.keep_history = false;
        let mut steps = Vec::new();
        let Some(stage) = self.apply(key, effects, &mut steps)? else {
            return Ok(None);
        };
        let (w, h) = fit_inside(stage.content, SNAPSHOT);
        let size = ((w & !1).max(2), (h & !1).max(2));
        if self.snap.is_none() {
            self.snap = Some(self.target(SNAPSHOT, false));
        }
        let snap = self.snap.as_ref().expect("made above");
        let (view, texture) = (snap.levels[0].0.clone(), snap.texture.clone());
        let whole = (0, 0, stage.content.0, stage.content.1);
        steps.push(draw(
            &view,
            size,
            Pipe::Checker,
            &stage,
            FULL,
            whole,
            [[0.0; 4]; 3],
            None,
        ));
        steps.push(draw(
            &view,
            size,
            Pipe::Over,
            &stage,
            FULL,
            whole,
            [[0.0; 4]; 3],
            None,
        ));
        self.submit(&steps);
        self.read(&texture, size.0, size.1).map(Some)
    }

    /// The top left `width` x `height` of a [`FORMAT`] texture, read back into memory.
    /// Waits for the graphics card.
    pub fn read(&self, texture: &wgpu::Texture, width: u32, height: u32) -> Result<Picture> {
        let (width, height) = (width.min(texture.width()), height.min(texture.height()));
        if width == 0 || height == 0 {
            bail!("the picture is empty");
        }
        // A row of the copy starts on a multiple of this.
        let row = width * 4;
        let padded = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("read back"),
            size: padded as u64 * height as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: rows(padded),
            },
            extent((width, height)),
        );
        let sent = self.queue.submit([encoder.finish()]);
        let (done, answer) = mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            let _ = done.send(result);
        });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(sent),
                timeout: Some(Duration::from_secs(5)),
            })
            .map_err(|e| anyhow!("the graphics card did not finish the picture: {e}"))?;
        answer
            .recv_timeout(Duration::from_secs(5))
            .context("the picture never came back from the graphics card")?
            .map_err(|e| anyhow!("could not read the picture back from the graphics card: {e}"))?;
        let mut pixels = Vec::with_capacity((row * height) as usize);
        {
            let data = buffer.get_mapped_range(..).map_err(|e| {
                anyhow!("could not read the picture back from the graphics card: {e}")
            })?;
            for y in 0..height as usize {
                let start = y * padded as usize;
                pixels.extend_from_slice(&data[start..start + row as usize]);
            }
        }
        buffer.unmap();
        self.check()?;
        Ok(Picture {
            width,
            height,
            pixels,
        })
    }

    /// What wgpu refused since this was last asked, as an error.
    fn check(&self) -> Result<()> {
        match self
            .refused
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            Some(error) => Err(anyhow!("the canvas could not be drawn: {error}")),
            None => Ok(()),
        }
    }

    fn bind(&self, picture: &wgpu::TextureView, mask: &wgpu::TextureView) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pictures_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(picture),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(mask),
                },
            ],
        })
    }

    /// `mips`: with every smaller size down to one pixel.
    fn target(&self, size: (u32, u32), mips: bool) -> Target {
        let count = if mips {
            size.0.max(size.1).ilog2() + 1
        } else {
            1
        };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("canvas working picture"),
            size: extent(size),
            mip_level_count: count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let bind = self.bind(&view, &self.white);
        let levels = (0..count)
            .map(|level| {
                let one = texture.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                });
                let bind = self.bind(&one, &self.white);
                (one, bind)
            })
            .collect();
        Target {
            texture,
            view,
            bind,
            levels,
            size,
        }
    }

    /// The steps that draw `layers` onto the top left `area` of `target`, placed as on
    /// the canvas.
    fn layers(
        &mut self,
        layers: &[LayerSpec],
        target: &wgpu::TextureView,
        area: (u32, u32),
    ) -> Result<Vec<Step>> {
        let mut steps = vec![Step {
            target: target.clone(),
            draw: None,
        }];
        // Each layer's effects are worked out and the result drawn before the next
        // layer's: two layers showing one source share its working pictures.
        for layer in layers {
            let Some(mut stage) = self.apply(layer.key, layer.effects, &mut steps)? else {
                continue;
            };
            // The place is the picture's own: what effects drew round it spills over.
            let body = (
                stage.content.0.saturating_sub(2 * stage.pad).max(1),
                stage.content.1.saturating_sub(2 * stage.pad).max(1),
            );
            let mut place = layer.place.unwrap_or_else(|| fit_place(body, self.size));
            place.w *= stage.content.0 as f32 / body.0 as f32;
            place.h *= stage.content.1 as f32 / body.1 as f32;
            // Drawn much smaller than it is: smaller copies of it are made to draw from.
            let drawn = (
                place.w * area.0 as f32 / stage.content.0.max(1) as f32,
                place.h * area.1 as f32 / stage.content.1.max(1) as f32,
            );
            if self.filter != Filter::Fast && drawn.0.abs().min(drawn.1.abs()) < SHRUNK {
                stage = self.shrink(layer.key, stage, &mut steps);
            }
            let (x, y) = quad(&place, self.size);
            steps.push(draw(
                target,
                area,
                Pipe::Over,
                &stage,
                ([x[0], x[1], x[2], 0.0], [y[0], y[1], y[2], 0.0]),
                (0, 0, stage.content.0, stage.content.1),
                [[0.0; 4]; 3],
                None,
            ));
        }
        Ok(steps)
    }

    /// The working picture `index` of layer `key`, made if it is not there or not `size`.
    fn work(&mut self, key: u64, index: usize, size: (u32, u32)) -> &Target {
        let fits = self
            .slots
            .get(&key)
            .and_then(|s| s.work[index].as_ref())
            .is_some_and(|t| t.size == size);
        if !fits {
            let made = self.target(size, self.filter != Filter::Fast);
            self.slots
                .get_mut(&key)
                .expect("the layer has a picture")
                .work[index] = Some(made);
        }
        self.slots[&key].work[index].as_ref().expect("made above")
    }

    /// Gives `stage`'s picture with smaller copies of itself, each half the one before.
    fn shrink(&mut self, key: u64, stage: Stage, steps: &mut Vec<Step>) -> Stage {
        let Some(index) = stage.work else {
            return self.shrunk(key, stage, steps);
        };
        // The result of an effect: the working picture it is in has room for them.
        let work = self.work(key, index, stage.size);
        halve(work, steps);
        Stage {
            view: work.view.clone(),
            bind: work.bind.clone(),
            size: stage.size,
            content: stage.content,
            opaque: false,
            premultiplied: false,
            work: Some(index),
            pad: stage.pad,
        }
    }

    /// Layer `key`'s own picture (`stage`) with smaller copies of itself. Its texture has
    /// room for none, so it is copied into one that has; that copy is made again only
    /// when the picture has changed.
    fn shrunk(&mut self, key: u64, stage: Stage, steps: &mut Vec<Step>) -> Stage {
        let slot = &self.slots[&key];
        let changes = slot.changes;
        let fresh = slot
            .shrunk
            .as_ref()
            .is_some_and(|(t, at)| t.size == stage.size && *at == changes);
        if !fresh {
            let kept = self.slots.get_mut(&key).and_then(|s| s.shrunk.take());
            let target = match kept {
                Some((target, _)) if target.size == stage.size => target,
                _ => self.target(stage.size, true),
            };
            steps.push(draw(
                &target.levels[0].0,
                stage.content,
                Pipe::Copy,
                &stage,
                FULL,
                (0, 0, stage.content.0, stage.content.1),
                [[0.0; 4]; 3],
                None,
            ));
            halve(&target, steps);
            self.slots
                .get_mut(&key)
                .expect("the layer has a picture")
                .shrunk = Some((target, changes));
        }
        let (target, _) = self.slots[&key].shrunk.as_ref().expect("made above");
        Stage {
            view: target.view.clone(),
            bind: target.bind.clone(),
            size: stage.size,
            content: stage.content,
            opaque: false,
            premultiplied: false,
            work: None,
            pad: 0,
        }
    }

    /// Makes `pipe`'s pipeline if it is not there yet.
    fn pipeline(&mut self, pipe: Pipe) {
        if self.pipes[pipe as usize].is_some() {
            return;
        }
        let (entry, over) = PIPES[pipe as usize];
        // What is drawn goes over what is there, by its own alpha.
        let blend = over.then_some(wgpu::BlendState {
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
        });
        let made = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&self.layout),
                vertex: wgpu::VertexState {
                    module: &self.module,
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
                    module: &self.module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: FORMAT,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
        self.pipes[pipe as usize] = Some(made);
    }

    /// Sends the steps to the graphics card.
    fn submit(&mut self, steps: &[Step]) {
        self.submit_then(steps, |_| {});
    }

    /// Sends the steps, and whatever `more` adds after them, in one go.
    fn submit_then(&mut self, steps: &[Step], more: impl FnOnce(&mut wgpu::CommandEncoder)) {
        let count = steps.len() as u64;
        if count > self.room {
            self.room = count.next_power_of_two();
            (self.uniforms, self.globals) = uniforms(
                &self.device,
                &self.globals_layout,
                &self.sampler,
                self.stride,
                self.room,
            );
        }
        // Within the hour: a float's seconds stay fine enough for noise to move by.
        let time = (self.started.elapsed().as_secs_f64() % 3600.0) as f32;
        for step in steps {
            if let Some(draw) = &step.draw
                && draw.custom.is_none()
            {
                self.pipeline(draw.pipe);
            }
        }
        let mut numbers = Vec::with_capacity((count * self.stride) as usize);
        for (i, step) in steps.iter().enumerate() {
            numbers.resize(i * self.stride as usize, 0);
            if let Some(draw) = &step.draw {
                let mut constants = draw.constants;
                constants.texel[3] = time;
                constants.write(&mut numbers);
            }
        }
        numbers.resize((count * self.stride) as usize, 0);
        self.queue.write_buffer(&self.uniforms, 0, &numbers);

        let mut encoder = self.device.create_command_encoder(&Default::default());
        for (i, step) in steps.iter().enumerate() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &step.target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if step.draw.is_some() {
                            wgpu::LoadOp::Load
                        } else {
                            wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if let Some(draw) = &step.draw {
                pass.set_viewport(0.0, 0.0, draw.area.0 as f32, draw.area.1 as f32, 0.0, 1.0);
                let pipeline = match &draw.custom {
                    Some(custom) => custom,
                    None => self.pipes[draw.pipe as usize].as_ref().expect("made above"),
                };
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &self.globals, &[(i as u64 * self.stride) as u32]);
                pass.set_bind_group(1, &draw.bind, &[]);
                pass.draw(0..4, 0..1);
            }
        }
        more(&mut encoder);
        self.helpers_before_submit();
        self.queue.submit([encoder.finish()]);
        self.helpers_after_submit();
        // Lets wgpu let go of what earlier frames have finished with.
        let _ = self.device.poll(wgpu::PollType::Poll);
    }

    /// A mask picture as a texture, loaded the first time it is asked for.
    fn mask(&mut self, id: &str) -> Option<wgpu::TextureView> {
        if let Some(known) = self.masks.get(id) {
            return known.clone();
        }
        let made = self
            .mask_loader
            .as_ref()
            .and_then(|load| load(id))
            .filter(|m| {
                m.width > 0 && m.height > 0 && m.pixels.len() == (m.width * m.height) as usize
            })
            .map(|m| {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("mask"),
                    size: extent((m.width, m.height)),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                self.queue.write_texture(
                    texture.as_image_copy(),
                    &m.pixels,
                    rows(m.width),
                    extent((m.width, m.height)),
                );
                texture.create_view(&Default::default())
            });
        self.masks.insert(id.to_string(), made.clone());
        made
    }
}

/// One step: the part `from` (x, y, width, height) of `stage`'s picture, through `pipe`,
/// onto the top left `area` of `target` (or, for the canvas, wherever `position` puts
/// it). `bind`: the picture with a mask picture, for a draw that has one.
#[allow(clippy::too_many_arguments)]
fn draw(
    target: &wgpu::TextureView,
    area: (u32, u32),
    pipe: Pipe,
    stage: &Stage,
    position: ([f32; 4], [f32; 4]),
    from: (u32, u32, u32, u32),
    params: [[f32; 4]; 3],
    bind: Option<wgpu::BindGroup>,
) -> Step {
    let (tw, th) = (stage.size.0.max(1) as f32, stage.size.1.max(1) as f32);
    let (x, y, w, h) = (from.0 as f32, from.1 as f32, from.2 as f32, from.3 as f32);
    let (cw, ch) = (stage.content.0 as f32, stage.content.1 as f32);
    Step {
        target: target.clone(),
        draw: Some(Draw {
            area,
            pipe,
            custom: None,
            bind: bind.unwrap_or_else(|| stage.bind.clone()),
            constants: Constants {
                pos_x: position.0,
                pos_y: position.1,
                uv_rect: [x / tw, y / th, w / tw, h / th],
                // Half a pixel inside the picture: nothing beside it is blended in.
                uv_clamp: [0.5 / tw, 0.5 / th, (cw - 0.5) / tw, (ch - 0.5) / th],
                texel: [
                    1.0 / tw,
                    1.0 / th,
                    if stage.opaque {
                        1.0
                    } else if stage.premultiplied {
                        2.0
                    } else {
                        0.0
                    },
                    0.0,
                ],
                p0: params[0],
                p1: params[1],
                p2: params[2],
            },
        }),
    }
}

/// The steps that make each smaller size of `target` from the size above it.
fn halve(target: &Target, steps: &mut Vec<Step>) {
    for level in 1..target.levels.len() {
        let above = Stage {
            view: target.levels[level - 1].0.clone(),
            bind: target.levels[level - 1].1.clone(),
            size: (1, 1),
            content: (1, 1),
            opaque: false,
            premultiplied: false,
            work: None,
            pad: 0,
        };
        let area = (
            (target.size.0 >> level).max(1),
            (target.size.1 >> level).max(1),
        );
        let mut step = draw(
            &target.levels[level].0,
            area,
            Pipe::Copy,
            &above,
            FULL,
            (0, 0, 1, 1),
            [[0.0; 4]; 3],
            None,
        );
        // All of the size above, not half a pixel inside it.
        if let Some(d) = &mut step.draw {
            d.constants.uv_clamp = [0.0, 0.0, 1.0, 1.0];
        }
        steps.push(step);
    }
}

fn extent(size: (u32, u32)) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: size.0,
        height: size.1,
        depth_or_array_layers: 1,
    }
}

/// Rows `bytes` apart, from the start.
fn rows(bytes: u32) -> wgpu::TexelCopyBufferLayout {
    wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(bytes),
        rows_per_image: None,
    }
}

/// The buffer every step's numbers go into, with room for `room` steps, and what binds
/// one step's worth of it with the sampler.
fn uniforms(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    stride: u64,
    room: u64,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("canvas draws"),
        size: stride * room,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("canvas draw"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: NonZeroU64::new(CONSTANTS_SIZE),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    (buffer, group)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MaskShape, Place};

    fn canvas(width: u32, height: u32, filter: Filter) -> Canvas {
        let adapter = adapters().into_iter().next().expect("a graphics card");
        let (device, queue) = open(&adapter).unwrap();
        Canvas::new(device, queue, width, height, filter).unwrap()
    }

    fn solid(c: &mut Canvas, key: u64, size: (u32, u32), bgra: [u8; 4]) {
        let pixels: Vec<u8> = (0..size.0 * size.1).flat_map(|_| bgra).collect();
        c.upload(key, size.0, size.1, &pixels).unwrap();
    }

    /// Draws the layers and reads the canvas back.
    fn drawn(c: &mut Canvas, layers: &[LayerSpec]) -> Picture {
        let target = c.new_target();
        c.render(layers, &target.create_view(&Default::default()))
            .unwrap();
        c.read(&target, c.size().0, c.size().1).unwrap()
    }

    /// The pixel at (x, y), as blue, green, red, alpha.
    fn pixel(pixels: &Picture, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * pixels.width + x) * 4) as usize;
        pixels.pixels[at..at + 4].try_into().unwrap()
    }

    fn close(a: [u8; 4], b: [u8; 4]) -> bool {
        a.iter()
            .zip(b)
            .all(|(x, y)| (*x as i32 - y as i32).abs() <= 3)
    }

    const RED: [u8; 4] = [0, 0, 255, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    const BLACK: [u8; 4] = [0, 0, 0, 255];

    fn layer(key: u64, effects: &[Effect], place: Option<Place>) -> LayerSpec<'_> {
        LayerSpec {
            key,
            effects,
            place,
        }
    }

    #[test]
    fn layers_are_drawn_where_they_are_placed_bottom_first() {
        let mut c = canvas(640, 360, Filter::Fast);
        solid(&mut c, 1, (320, 180), RED);
        solid(&mut c, 2, (100, 100), GREEN);
        let corner = Place {
            x: 0.75,
            y: 0.75,
            w: 0.5,
            h: 0.5,
            rotation: 0.0,
            flip_h: false,
            flip_v: false,
        };
        // Layer 3 has no picture: left out.
        let p = drawn(
            &mut c,
            &[
                layer(1, &[], None),
                layer(2, &[], Some(corner)),
                layer(3, &[], None),
            ],
        );
        assert!(close(pixel(&p, 100, 100), RED), "{:?}", pixel(&p, 100, 100));
        assert!(
            close(pixel(&p, 500, 300), GREEN),
            "{:?}",
            pixel(&p, 500, 300)
        );

        // The other way round: the red one, fitted, covers everything.
        let p = drawn(&mut c, &[layer(2, &[], Some(corner)), layer(1, &[], None)]);
        assert!(close(pixel(&p, 500, 300), RED));

        // Nothing at all: black.
        let p = drawn(&mut c, &[]);
        assert!(close(pixel(&p, 500, 300), BLACK));
    }

    #[test]
    fn a_picture_drawn_much_smaller_is_smoothed() {
        // Stripes one pixel wide, black and white: drawn a tenth as large they are grey
        // when smaller copies are blended, and one or the other when they are not.
        let size = (640u32, 640u32);
        let stripes: Vec<u8> = (0..size.0 * size.1)
            .flat_map(|i| {
                if (i % size.0).is_multiple_of(2) {
                    [255u8; 4]
                } else {
                    [0, 0, 0, 255]
                }
            })
            .collect();
        let small = Place {
            x: 0.5,
            y: 0.5,
            w: 0.1,
            h: 0.1,
            rotation: 0.0,
            flip_h: false,
            flip_v: false,
        };
        for filter in [Filter::Smooth, Filter::Sharp] {
            let mut c = canvas(640, 640, filter);
            c.upload(1, size.0, size.1, &stripes).unwrap();
            // An effect before it: the smaller copies are made of its result.
            let effects = [Effect::Sharpen { amount: 0.0 }];
            for effects in [&effects[..], &[]] {
                let p = pixel(&drawn(&mut c, &[layer(1, effects, Some(small))]), 320, 320);
                assert!((90..=165).contains(&p[0]), "{filter:?}: {p:?}");
            }
            // Two layers showing it share the smaller copies, which are made again when
            // the picture changes: white now, not the grey of before.
            let beside = Place { x: 0.2, ..small };
            let both = [layer(1, &[], Some(small)), layer(1, &[], Some(beside))];
            let p = drawn(&mut c, &both);
            assert!((90..=165).contains(&pixel(&p, 128, 320)[0]), "{filter:?}");
            let white: Vec<u8> = vec![255; (size.0 * size.1 * 4) as usize];
            c.upload(1, size.0, size.1, &white).unwrap();
            let p = drawn(&mut c, &both);
            assert!(
                pixel(&p, 320, 320)[0] > 250 && pixel(&p, 128, 320)[0] > 250,
                "{filter:?}"
            );
        }
    }

    #[test]
    fn effects_change_the_picture_in_their_order() {
        let mut c = canvas(400, 400, Filter::Fast);
        solid(&mut c, 1, (200, 200), GREEN);

        // A green screen keyed out: the black canvas shows.
        let key = [Effect::ChromaKey {
            color: "#00ff00".into(),
            similarity: 0.4,
            smoothness: 0.08,
            spill: 0.1,
        }];
        let p = drawn(&mut c, &[layer(1, &key, None)]);
        assert!(
            close(pixel(&p, 200, 200), BLACK),
            "{:?}",
            pixel(&p, 200, 200)
        );

        // An ellipse: the middle stays, the corners go.
        let ellipse = [Effect::Mask {
            shape: MaskShape::Ellipse,
            image: None,
            feather: 0.0,
            radius: 0.0,
            invert: false,
            x: 0.5,
            y: 0.5,
            w: 1.0,
            h: 1.0,
        }];
        let p = drawn(&mut c, &[layer(1, &ellipse, None)]);
        assert!(close(pixel(&p, 200, 200), GREEN));
        assert!(close(pixel(&p, 4, 4), BLACK), "{:?}", pixel(&p, 4, 4));

        // Cropped to its left half, then turned red by the hue: the crop comes first,
        // so the picture is half as wide and fills the canvas's height.
        let both = [
            Effect::Crop {
                left: 0.0,
                top: 0.0,
                right: 0.5,
                bottom: 0.0,
            },
            Effect::Color {
                brightness: 0.0,
                contrast: 1.0,
                saturation: 1.0,
                hue: -120.0,
                tint: "#ffffff".into(),
                tint_amount: 0.0,
                opacity: 1.0,
            },
        ];
        assert_eq!(c.size_of(1, &both), Some((100, 200)));
        let p = drawn(&mut c, &[layer(1, &both, None)]);
        assert!(close(pixel(&p, 200, 200), RED), "{:?}", pixel(&p, 200, 200));
        assert!(close(pixel(&p, 20, 200), BLACK), "{:?}", pixel(&p, 20, 200));

        // A mask picture: white keeps, black hides.
        c.set_mask_loader(|id| {
            (id == "left").then(|| MaskImage {
                width: 2,
                height: 1,
                pixels: vec![255, 0],
            })
        });
        let image = |id: &str| {
            [Effect::Mask {
                shape: MaskShape::Image,
                image: Some(id.to_string()),
                feather: 0.0,
                radius: 0.0,
                invert: false,
                x: 0.5,
                y: 0.5,
                w: 1.0,
                h: 1.0,
            }]
        };
        let p = drawn(&mut c, &[layer(1, &image("left"), None)]);
        assert!(close(pixel(&p, 20, 200), GREEN), "{:?}", pixel(&p, 20, 200));
        assert!(
            close(pixel(&p, 380, 200), BLACK),
            "{:?}",
            pixel(&p, 380, 200)
        );
        // One that is not there masks nothing.
        let p = drawn(&mut c, &[layer(1, &image("gone"), None)]);
        assert!(close(pixel(&p, 380, 200), GREEN));
    }

    #[test]
    fn small_pictures_come_back_from_the_card() {
        let mut c = canvas(1920, 1080, Filter::Fast);
        solid(&mut c, 1, (320, 180), RED);
        let small = c.render_small(&[layer(1, &[], None)]).unwrap();
        assert_eq!((small.width, small.height), (960, 540));
        assert!(close(pixel(&small, 480, 270), RED));

        // Keyed out everywhere: the snapshot shows grey squares.
        solid(&mut c, 2, (200, 100), GREEN);
        let key = [Effect::ChromaKey {
            color: "#00ff00".into(),
            similarity: 0.4,
            smoothness: 0.08,
            spill: 0.1,
        }];
        let snap = c.snapshot(2, &key).unwrap().expect("a picture");
        assert_eq!((snap.width, snap.height), (200, 100));
        let grey = pixel(&snap, 3, 3);
        assert!(
            grey[0] == grey[1] && grey[1] == grey[2] && (30..70).contains(&grey[0]),
            "{grey:?}"
        );
        assert!(c.snapshot(9, &[]).unwrap().is_none());
    }
}
