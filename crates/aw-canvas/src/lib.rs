//! The Studio's canvas: pictures laid over one another, each moved, sized and turned as
//! its place says, after its effects have been applied, drawn into one picture the size
//! of the canvas.
//!
//! It is drawn with wgpu (`shaders.wgsl`). [`Canvas`] draws wgpu textures into a wgpu
//! texture; [`d3d11::Compositor`] takes Direct3D 11 textures from capture and hands the
//! canvas back as one, for the encoders.
//!
//! A layer's effects ([`Effect`]) are applied one after another, each in passes of its
//! own that read the result of the one before, so their order is the order they are
//! given in. Nineteen are the canvas's own:
//! - Color: brightness, contrast, saturation, hue, a tint and opacity.
//! - Sharpen: an unsharp mask.
//! - Crop: cuts the edges away. What is left is the layer's picture from then on, so its
//!   place on the canvas is the place of what is left.
//! - Mask: keeps a rectangle (its corners rounded if wanted), an ellipse, or what an
//!   image says (white stays, black goes); the edge can be soft, and the whole inverted.
//! - Chroma key: makes one color see-through (a green screen), with the color it spills
//!   on what stays taken out.
//! - Blur, pixelate, grayscale, vignette and levels (exposure, white balance, light and
//!   dark parts, gamma).
//! - Looks: CRT, old film, glitch, ASCII, dots and a color table (LUT).
//! - Drop shadow, outline and glow, drawn round the picture's shape.
//!
//! A plugin's effect is its own shader or helper program, and any effect can be kept to
//! an area of the picture.
//!
//! Then the layers are drawn bottom first, each over what is there already.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

mod canvas;
#[cfg(windows)]
pub mod d3d11;

pub use canvas::{Canvas, Cover, FORMAT, Over, adapters, open, plugin_prelude};

/// A BGRA picture in memory, rows packed.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Blue, green, red, alpha for each pixel.
    pub pixels: Vec<u8>,
}

/// The size of a `size` picture shrunk to fit inside `bounds`, its shape kept: never
/// larger than the picture, never smaller than 1 x 1.
pub fn fit_inside(size: (u32, u32), bounds: (u32, u32)) -> (u32, u32) {
    let (width, height) = (size.0.max(1), size.1.max(1));
    let (max_width, max_height) = (bounds.0.max(1), bounds.1.max(1));
    if width <= max_width && height <= max_height {
        return (width, height);
    }
    let scale = (max_width as f64 / width as f64).min(max_height as f64 / height as f64);
    let shrink = |v: u32, max: u32| ((v as f64 * scale).round() as u32).clamp(1, max);
    (shrink(width, max_width), shrink(height, max_height))
}

/// The box a layer's snapshot fits inside (the effects window's preview).
pub const SNAPSHOT: (u32, u32) = (640, 360);
/// The box a whole scene's small picture fits inside (the next scene's preview).
pub const SMALL: (u32, u32) = (960, 540);

/// How a picture drawn smaller than it is gets filtered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    /// Bilinear: the cheapest. Fine down to about half size; below that it shimmers.
    #[default]
    Fast,
    /// Smaller copies of the picture are made for every frame and blended (trilinear), so
    /// a picture drawn much smaller stays smooth.
    Smooth,
    /// The same, with the graphics card's anisotropic filter: the sharpest it offers.
    Sharp,
}

/// A picture drawn at less than this share of its size gets smaller copies made of it
/// (unless the filter is [`Filter::Fast`]): above it, bilinear loses nothing.
const SHRUNK: f32 = 0.75;

/// Where a layer sits on the canvas. Everything is a share of the canvas, so a layout
/// keeps its look when the canvas changes size.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    /// Its centre, as shares of the canvas's width and height.
    pub x: f32,
    pub y: f32,
    /// Its size, as shares of the canvas's width and height.
    pub w: f32,
    pub h: f32,
    /// Degrees, clockwise.
    #[serde(default)]
    pub rotation: f32,
    /// Mirrored left to right, or top to bottom.
    #[serde(default)]
    pub flip_h: bool,
    #[serde(default)]
    pub flip_v: bool,
}

/// The shape a mask keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum MaskShape {
    #[default]
    Rectangle,
    Ellipse,
    /// A picture: its white stays, its black goes.
    Image,
}

/// One effect on a layer's picture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Effect {
    Color {
        /// -1 (black) to 1 (white); 0 leaves it.
        brightness: f32,
        /// 0 (flat grey) to 2; 1 leaves it.
        contrast: f32,
        /// 0 (grey) to 2; 1 leaves it.
        saturation: f32,
        /// Degrees round the color wheel, -180 to 180.
        hue: f32,
        /// The color it is tinted with (`#rrggbb`), and how much, 0 to 1.
        tint: String,
        tint_amount: f32,
        /// 0 (not seen) to 1.
        opacity: f32,
    },
    Sharpen {
        /// 0 to 2.
        amount: f32,
    },
    /// How much of each edge is cut away, as shares of the picture, 0 to 1.
    Crop {
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
    },
    Mask {
        shape: MaskShape,
        /// The mask picture's id (`MaskImage`), for `MaskShape::Image`.
        #[serde(default)]
        image: Option<String>,
        /// How soft the edge is, as a share of the picture's shorter side, 0 to 0.5.
        feather: f32,
        /// A rectangle's corner radius, as a share of its shorter side, 0 to 0.5.
        radius: f32,
        invert: bool,
        /// The mask's middle and its size, as shares of the picture: all of it if not said.
        #[serde(default = "half")]
        x: f32,
        #[serde(default = "half")]
        y: f32,
        #[serde(default = "whole")]
        w: f32,
        #[serde(default = "whole")]
        h: f32,
    },
    ChromaKey {
        /// The color made see-through (`#rrggbb`).
        color: String,
        /// How near to it a color must be to go, 0 to 1.
        similarity: f32,
        /// How gradual the edge of what goes is, 0 to 1.
        smoothness: f32,
        /// How much of the key color is taken out of what stays, 0 to 1.
        spill: f32,
    },
    /// Blurred. `radius` is a share of the picture's shorter side, 0 to 0.2.
    Blur { radius: f32 },
    /// Made of squares. `size` is one square's side, as a share of the shorter side.
    Pixelate { size: f32 },
    Grayscale {
        /// 0 (as it is) to 1 (no color left).
        amount: f32,
    },
    /// Dark towards the corners.
    Vignette {
        /// How dark, 0 to 1.
        amount: f32,
        /// How far from the middle it starts (1 is the corner), and over how much it
        /// gets dark.
        radius: f32,
        softness: f32,
    },
    /// A camera's corrections.
    Levels {
        /// In stops, -4 to 4.
        exposure: f32,
        /// White balance: -1 (cooler) to 1 (warmer), and -1 (magenta) to 1 (green).
        temperature: f32,
        tint: f32,
        /// -1 (darker) to 1 (lighter), for the light parts and for the dark ones.
        highlights: f32,
        shadows: f32,
        /// What counts as black and as white, 0 to 1.
        black: f32,
        white: f32,
        /// 1 leaves it.
        gamma: f32,
    },
    /// An old television: a curved screen, scan lines, dark corners, noise.
    Crt {
        curvature: f32,
        scanlines: f32,
        vignette: f32,
        noise: f32,
    },
    OldFilm {
        sepia: f32,
        noise: f32,
        scratches: f32,
        vignette: f32,
    },
    /// Slices of the picture jump aside and its colors come apart, now and then.
    Glitch {
        /// How far a slice jumps, as a share of the width.
        amount: f32,
        slices: f32,
        /// How far the colors come apart, 0 to 1.
        split: f32,
        speed: f32,
    },
    /// The picture as characters.
    Ascii {
        /// A character's height, as a share of the picture's.
        size: f32,
        /// The characters, as a mask picture (`MaskImage`): `count` cells side by side,
        /// each 0.6 as wide as it is tall, the thinnest character first.
        #[serde(default)]
        atlas: Option<String>,
        count: u32,
        /// In the picture's colors; otherwise white on black.
        color: bool,
    },
    /// Dots, as print is made of.
    Dot {
        /// A dot's size, as a share of the shorter side.
        scale: f32,
        /// Degrees.
        angle: f32,
        grayscale: bool,
    },
    /// Colors looked up in a table (a LUT), by its id.
    Lut {
        #[serde(default)]
        image: Option<String>,
        /// How much of it, 0 to 1.
        amount: f32,
    },
    DropShadow {
        color: String,
        opacity: f32,
        /// How soft, and how far aside and down: shares of the shorter side.
        blur: f32,
        x: f32,
        y: f32,
    },
    /// A line round the picture's shape.
    Outline {
        color: String,
        opacity: f32,
        /// A share of the shorter side.
        thickness: f32,
    },
    Glow {
        color: String,
        strength: f32,
        /// How far it reaches: a share of the shorter side.
        distance: f32,
    },
    /// A plugin's effect, `<plugin id>/<part id>`, with its settings' values by key. The
    /// canvas asks its plugin loader (`Canvas::set_plugin_loader`) for the shader; an
    /// effect it gets none for (the plugin is off, or not there) does nothing.
    Plugin {
        part: String,
        #[serde(default)]
        settings: BTreeMap<String, f32>,
    },
    /// An effect kept to an area of the picture: outside it the picture stays as it was.
    /// (Made by whoever hands the effects over, not read from a file by this name.)
    Within { area: Area, effect: Box<Effect> },
}

/// A plugin's video effect as the canvas draws it: the plugin's WGSL after the canvas's
/// prelude ([`plugin_prelude`]), its passes drawn in order, each reading the picture the
/// one before left.
#[derive(Debug, Clone)]
pub struct PluginShader {
    /// Changes when the plugin's files do, and the shader is compiled again.
    pub version: String,
    pub source: String,
    /// The fragment functions, in the order they are drawn.
    pub passes: Vec<String>,
    /// Whether `prev` holds what the effect drew last frame.
    pub history: bool,
    /// The filter's settings in order: `d.p0.x` is the first (12 at most).
    pub settings: Vec<PluginValue>,
    /// The plugin's own settings in order: `plugin.v0.x` is the first (8 at most).
    pub plugin: Vec<f32>,
}

/// What the canvas's plugin loader gives for a part.
#[derive(Clone)]
pub enum PluginPart {
    Shader(std::sync::Arc<PluginShader>),
    Helper(std::sync::Arc<PluginHelper>),
}

/// A plugin's video effect done by its helper, a program of its own: the canvas lends it
/// three pairs of pictures and a fence for each layer the effect is on, and sends it
/// frames. What it draws is shown a frame late, so the canvas never waits for it.
pub struct PluginHelper {
    /// Changes when the helper is started again or the plugin changes: sessions are
    /// opened afresh.
    pub version: String,
    pub link: std::sync::Arc<dyn HelperLink>,
    /// The filter's settings in order, as for a shader. (The plugin's own settings go to
    /// the helper from whoever started it, not through the canvas.)
    pub settings: Vec<PluginValue>,
    /// What it writes has its colors multiplied by its alpha: a helper that draws a
    /// picture of its own (a source) with the system's drawing, which works that way.
    /// A filter hands back what it was given, which is not.
    pub premultiplied: bool,
}

/// Where a helper's session stands.
#[derive(Debug, Clone, PartialEq)]
pub enum HelperState {
    Opening,
    Open,
    Failed(String),
}

/// A running helper, as the canvas talks to it; whoever started it carries the messages.
pub trait HelperLink: Send + Sync {
    /// Asks for a session on pictures `size` large: three (input, output) pictures and a
    /// fence, as handles in this process (the link gives the helper its own copies).
    /// None if it could not be asked.
    fn open(&self, size: (u32, u32), pictures: [(u64, u64); 3], fence: u64, values: &[f32]) -> Option<u32>;
    fn state(&self, session: u32) -> HelperState;
    /// A value changed, by its position.
    fn set(&self, session: u32, setting: u32, value: f32);
    /// The input in `slot` is ready once the fence reaches `2n - 1`.
    fn frame(&self, session: u32, n: u64, slot: u32);
    fn close(&self, session: u32);
    /// The canvas gave up on a session (it fell behind, or failed), and why.
    fn stopped(&self, session: u32, reason: &str);
}

/// Three pairs of pictures and a fence a helper can share, made by the system's own part
/// of the canvas (on Windows, the Direct3D 11 compositor).
pub struct Exchange {
    /// Drawn into by the canvas, read by the helper.
    pub inputs: [wgpu::Texture; 3],
    /// Written by the helper, read by the canvas.
    pub outputs: [wgpu::Texture; 3],
    /// The same pictures as handles in this process, (input, output) for each slot.
    pub handles: [(u64, u64); 3],
    pub fence_handle: u64,
    pub fence: Box<dyn ExchangeFence>,
    /// What has to live as long as the pictures (and closes the handles when it goes).
    pub keep: Box<dyn Send>,
}

/// The fence an exchange shares, as the canvas's queue uses it.
pub trait ExchangeFence: Send {
    /// The highest value it has reached.
    fn completed(&self) -> u64;
    /// The queue's next submission sets it to `value` when its work is done.
    fn signal_next(&self, queue: &wgpu::Queue, value: u64);
    /// The queue's next submission waits for it to reach `value` first.
    fn wait_next(&self, queue: &wgpu::Queue, value: u64);
}

/// One of a plugin effect's settings: the value it takes when an effect has none, and
/// the range a value is kept within.
#[derive(Debug, Clone)]
pub struct PluginValue {
    pub key: String,
    pub default: f32,
    pub min: f32,
    pub max: f32,
}

/// A part of a picture. Everything is a share of the picture.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Area {
    /// A rectangle or an ellipse.
    pub shape: MaskShape,
    /// Its middle and its size.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// How soft its edge is, and a rectangle's corner radius: shares of its shorter side.
    #[serde(default)]
    pub feather: f32,
    #[serde(default)]
    pub radius: f32,
    /// Everywhere but there.
    #[serde(default)]
    pub invert: bool,
}

/// The most an effect draws outside the picture, in pixels.
const MAX_PAD: f32 = 256.0;

impl Effect {
    /// The effect itself, if it is kept to an area.
    pub fn inner(&self) -> &Effect {
        match self {
            Effect::Within { effect, .. } => effect.inner(),
            other => other,
        }
    }

    /// Whether it looks different from one moment to the next with the picture still.
    pub fn animated(&self) -> bool {
        match self.inner() {
            Effect::Crt {
                noise, scanlines, ..
            } => *noise > 0.0 || *scanlines > 0.0,
            Effect::OldFilm { .. } | Effect::Glitch { .. } => true,
            _ => false,
        }
    }

    /// How many pixels it draws outside a picture whose shorter side is `short`.
    pub fn pad(&self, short: f32) -> u32 {
        let px = |share: f32, most: f32| {
            if share.is_finite() {
                share.clamp(-most, most) * short
            } else {
                0.0
            }
        };
        let needed = match self.inner() {
            Effect::DropShadow { blur, x, y, .. } => {
                px(*blur, 0.2).abs() * 1.5 + px(*x, 0.2).abs().max(px(*y, 0.2).abs()) + 1.0
            }
            Effect::Glow { distance, .. } => px(*distance, 0.2).abs() * 1.5 + 1.0,
            Effect::Outline { thickness, .. } => px(*thickness, 0.1).abs().max(1.0) + 1.0,
            _ => return 0,
        };
        needed.min(MAX_PAD).ceil() as u32
    }
}

fn half() -> f32 {
    0.5
}

fn whole() -> f32 {
    1.0
}

/// A mask picture: one byte a pixel, 255 keeps and 0 hides.
pub struct MaskImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// One layer to draw: whose picture, with which effects (in the order they are applied),
/// where (None: as large as fits, in the middle).
pub struct LayerSpec<'a> {
    pub key: u64,
    pub effects: &'a [Effect],
    pub place: Option<Place>,
}

// ---------------------------------------------------------------------------------
// The sums, which need no graphics card

/// `#rrggbb` (or `rrggbb`) as red, green and blue from 0 to 1; None if it is not one.
pub fn parse_color(text: &str) -> Option<[f32; 3]> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let part = |i: usize| {
        u8::from_str_radix(&hex[i..i + 2], 16)
            .ok()
            .map(|v| v as f32 / 255.0)
    };
    Some([part(0)?, part(2)?, part(4)?])
}

/// What a crop leaves of a picture `size` large: where it starts and how large it is, in
/// whole pixels, never smaller than 2 by 2.
pub fn crop_rect(
    size: (u32, u32),
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
) -> (u32, u32, u32, u32) {
    let share = |v: f32| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let along = |length: u32, from: f32, to: f32| {
        let length = length.max(2);
        let start = ((share(from) * length as f32).round() as u32).min(length - 2);
        let end = (length as f32 - share(to) * length as f32).round() as u32;
        let end = end.clamp(start + 2, length);
        (start, end - start)
    };
    let (x, w) = along(size.0, left, right);
    let (y, h) = along(size.1, top, bottom);
    (x, y, w, h)
}

/// The size a picture has once its effects are applied: only crops change it.
pub fn size_after(size: (u32, u32), effects: &[Effect]) -> (u32, u32) {
    effects
        .iter()
        .fold(size, |size, effect| match effect.inner() {
            Effect::Crop {
                left,
                top,
                right,
                bottom,
            } => {
                let (_, _, w, h) = crop_rect(size, *left, *top, *right, *bottom);
                (w, h)
            }
            _ => size,
        })
}

/// The place of a picture `content` large that is given none: as large as fits the
/// canvas with its shape kept, in the middle.
pub fn fit_place(content: (u32, u32), canvas: (u32, u32)) -> Place {
    let (cw, ch) = (content.0.max(1) as f32, content.1.max(1) as f32);
    let (w, h) = (canvas.0.max(1) as f32, canvas.1.max(1) as f32);
    let scale = (w / cw).min(h / ch);
    Place {
        x: 0.5,
        y: 0.5,
        w: cw * scale / w,
        h: ch * scale / h,
        rotation: 0.0,
        flip_h: false,
        flip_v: false,
    }
}

/// Where a place's corners go on the screen, as two rows that take a corner (u and v,
/// each 0 or 1) to the picture's own coordinates (x right and y up, -1 to 1):
/// `x = row0[0] * u + row0[1] * v + row0[2]`, and the same for y with `row1`.
pub fn quad(place: &Place, canvas: (u32, u32)) -> ([f32; 3], [f32; 3]) {
    let (cw, ch) = (canvas.0.max(1) as f32, canvas.1.max(1) as f32);
    // In canvas pixels, y down.
    let (cx, cy) = (place.x * cw, place.y * ch);
    let w = place.w * cw * if place.flip_h { -1.0 } else { 1.0 };
    let h = place.h * ch * if place.flip_v { -1.0 } else { 1.0 };
    let (sin, cos) = place.rotation.to_radians().sin_cos();
    // px = cx + (u - 0.5) w cos - (v - 0.5) h sin;  py = cy + (u - 0.5) w sin + (v - 0.5) h cos
    let px = [w * cos, -h * sin, cx - 0.5 * w * cos + 0.5 * h * sin];
    let py = [w * sin, h * cos, cy - 0.5 * w * sin - 0.5 * h * cos];
    (
        [2.0 * px[0] / cw, 2.0 * px[1] / cw, 2.0 * px[2] / cw - 1.0],
        [-2.0 * py[0] / ch, -2.0 * py[1] / ch, 1.0 - 2.0 * py[2] / ch],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn corner(rows: &([f32; 3], [f32; 3]), u: f32, v: f32) -> (f32, f32) {
        (
            rows.0[0] * u + rows.0[1] * v + rows.0[2],
            rows.1[0] * u + rows.1[1] * v + rows.1[2],
        )
    }

    #[test]
    fn colors_are_read_from_hex() {
        assert_eq!(parse_color("#00ff00"), Some([0.0, 1.0, 0.0]));
        assert_eq!(parse_color("FFFFFF"), Some([1.0, 1.0, 1.0]));
        assert_eq!(parse_color("#0f0"), None);
        assert_eq!(parse_color("green"), None);
    }

    #[test]
    fn a_crop_keeps_what_is_between_its_edges() {
        assert_eq!(
            crop_rect((1000, 500), 0.1, 0.2, 0.3, 0.0),
            (100, 100, 600, 400)
        );
        // Everything cut away: two pixels stay.
        assert_eq!(crop_rect((1000, 500), 0.9, 0.0, 0.9, 0.0).2, 2);
        assert_eq!(
            crop_rect((1000, 500), f32::NAN, 2.0, 0.0, 0.0),
            (0, 498, 1000, 2)
        );
        let crops = [
            Effect::Crop {
                left: 0.5,
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
            },
            Effect::Sharpen { amount: 1.0 },
            Effect::Crop {
                left: 0.0,
                top: 0.5,
                right: 0.0,
                bottom: 0.0,
            },
        ];
        assert_eq!(size_after((1920, 1080), &crops), (960, 540));
    }

    #[test]
    fn a_picture_with_no_place_fits_the_canvas() {
        let p = fit_place((1000, 1000), (1920, 1080));
        assert!(near(p.h, 1.0) && near(p.w, 1080.0 / 1920.0) && near(p.x, 0.5));
        let p = fit_place((2560, 1440), (1920, 1080));
        assert!(near(p.w, 1.0) && near(p.h, 1.0));
    }

    #[test]
    fn places_become_corners() {
        let whole = Place {
            x: 0.5,
            y: 0.5,
            w: 1.0,
            h: 1.0,
            rotation: 0.0,
            flip_h: false,
            flip_v: false,
        };
        let rows = quad(&whole, (1920, 1080));
        // Top left of the picture is top left of the screen: x -1, y 1.
        let (x, y) = corner(&rows, 0.0, 0.0);
        assert!(near(x, -1.0) && near(y, 1.0));
        let (x, y) = corner(&rows, 1.0, 1.0);
        assert!(near(x, 1.0) && near(y, -1.0));

        // A quarter of the canvas in its bottom right corner.
        let small = Place {
            x: 0.75,
            y: 0.75,
            w: 0.5,
            h: 0.5,
            ..whole
        };
        let rows = quad(&small, (1920, 1080));
        let (x, y) = corner(&rows, 0.0, 0.0);
        assert!(near(x, 0.0) && near(y, 0.0));

        // A square turned a quarter clockwise on a square canvas: its top left corner
        // goes to the top right.
        let turned = Place {
            w: 0.5,
            h: 0.5,
            rotation: 90.0,
            ..whole
        };
        let rows = quad(&turned, (1000, 1000));
        let (x, y) = corner(&rows, 0.0, 0.0);
        assert!(near(x, 0.5) && near(y, 0.5), "{x} {y}");

        // Mirrored: left and right change places.
        let mirrored = Place {
            flip_h: true,
            ..whole
        };
        let rows = quad(&mirrored, (1920, 1080));
        let (x, _) = corner(&rows, 0.0, 0.0);
        assert!(near(x, 1.0));
    }

    #[test]
    fn effects_are_saved_by_kind() {
        let key = Effect::ChromaKey {
            color: "#00ff00".into(),
            similarity: 0.4,
            smoothness: 0.08,
            spill: 0.1,
        };
        let json = serde_json::to_value(&key).unwrap();
        assert_eq!(json["kind"], "chromaKey");
        let mask: Effect = serde_json::from_str(
            r#"{"kind":"mask","shape":"ellipse","feather":0.1,"radius":0,"invert":false}"#,
        )
        .unwrap();
        assert!(matches!(
            mask,
            Effect::Mask {
                shape: MaskShape::Ellipse,
                image: None,
                ..
            }
        ));
        let place: Place = serde_json::from_str(r#"{"x":0.5,"y":0.5,"w":1,"h":1}"#).unwrap();
        assert!(!place.flip_h && place.rotation == 0.0);
    }
}
