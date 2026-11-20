//! A layer's effects, applied one after another.
//!
//! A layer has three working pictures. Each effect reads the picture as the one before
//! left it (the source's own, or a working picture) and draws into a working picture
//! that is free; an effect made of several draws (a blur, a shadow) goes back and forth
//! between the two that are. An effect kept to an area leaves the picture before it
//! alone, so that the two can be put together through the area's shape into the third.
//!
//! A shadow, a glow and an outline are drawn outside the picture's edges. The picture
//! gets a margin for them (`pad`), which the working pictures have room for, and which
//! is left out of the account when the layer is placed: its place stays the place of
//! the picture itself, with what was drawn round it spilling over.

use super::{Canvas, FULL, Pipe, Stage, Step, draw, extent, rows};
use crate::{Area, Effect, MaskShape, Picture, crop_rect, parse_color};
use anyhow::Result;

pub(super) const NONE: [[f32; 4]; 3] = [[0.0; 4]; 3];

/// A working picture none of `used` is in.
pub(super) fn free(used: &[Option<usize>]) -> usize {
    (0..3)
        .find(|i| !used.contains(&Some(*i)))
        .expect("three working pictures, at most two in use")
}

impl Canvas {
    /// Applies `effects` to layer `key`'s picture. None if it has no picture.
    pub(super) fn apply(
        &mut self,
        key: u64,
        effects: &[Effect],
        steps: &mut Vec<Step>,
    ) -> Result<Option<Stage>> {
        let Some(slot) = self.slots.get(&key) else {
            return Ok(None);
        };
        let mut stage = Stage {
            view: slot.view.clone(),
            bind: slot.bind.clone(),
            size: slot.size,
            content: slot.content,
            opaque: !self.see_through.contains(&key),
            premultiplied: false,
            work: None,
            pad: 0,
        };
        // Room for everything the effects draw outside the picture.
        let short = slot.content.0.min(slot.content.1) as f32;
        let room: u32 = effects.iter().map(|e| e.pad(short)).sum();
        let size = (slot.size.0 + 2 * room, slot.size.1 + 2 * room);
        for (n, effect) in effects.iter().enumerate() {
            let (effect, area) = match effect {
                Effect::Within { area, effect } => (&**effect, Some(area)),
                other => (other, None),
            };
            let after = match effect {
                Effect::Plugin { part, settings } => self.plugin(key, n, part, settings, &stage, size, steps),
                other => self.one(key, other, &stage, size, steps),
            };
            let Some(after) = after else {
                continue;
            };
            stage = match area {
                // Only an effect that leaves the picture its size can be kept to a part
                // of it.
                Some(area) if after.content == stage.content && after.pad == stage.pad => {
                    self.within(key, area, &stage, &after, size, steps)
                }
                _ => after,
            };
        }
        Ok(Some(stage))
    }

    /// One draw: the part `rect` of `from`'s picture, through `pipe`, into the top left
    /// `content` of working picture `to`, which is the picture from then on.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pass(
        &mut self,
        key: u64,
        size: (u32, u32),
        to: usize,
        content: (u32, u32),
        pipe: Pipe,
        from: &Stage,
        rect: (u32, u32, u32, u32),
        params: [[f32; 4]; 3],
        bind: Option<wgpu::BindGroup>,
        steps: &mut Vec<Step>,
    ) -> Stage {
        let work = self.work(key, to, size);
        steps.push(draw(
            &work.levels[0].0,
            content,
            pipe,
            from,
            FULL,
            rect,
            params,
            bind,
        ));
        Stage {
            view: work.view.clone(),
            bind: work.bind.clone(),
            size,
            content,
            opaque: false,
            premultiplied: false,
            work: Some(to),
            pad: from.pad,
        }
    }

    /// One effect. None for one that does nothing as it is (a mask whose picture is not
    /// there, say).
    fn one(
        &mut self,
        key: u64,
        effect: &Effect,
        stage: &Stage,
        size: (u32, u32),
        steps: &mut Vec<Step>,
    ) -> Option<Stage> {
        let (w, h) = (stage.content.0 as f32, stage.content.1 as f32);
        let (tw, th) = (size.0 as f32, size.1 as f32);
        // The picture itself, without what was drawn round it.
        let body = (
            stage.content.0.saturating_sub(2 * stage.pad).max(1),
            stage.content.1.saturating_sub(2 * stage.pad).max(1),
        );
        let short = body.0.min(body.1) as f32;
        let whole = (0, 0, stage.content.0, stage.content.1);
        let to = free(&[stage.work]);
        let mut simple = |canvas: &mut Self,
                          pipe: Pipe,
                          params: [[f32; 4]; 3],
                          bind: Option<wgpu::BindGroup>| {
            canvas.pass(
                key,
                size,
                to,
                stage.content,
                pipe,
                stage,
                whole,
                params,
                bind,
                steps,
            )
        };
        let color = |text: &str, otherwise: [f32; 3]| parse_color(text).unwrap_or(otherwise);
        Some(match effect {
            Effect::Within { effect, .. } => return self.one(key, effect, stage, size, steps),
            // Drawn by `plugin`, which needs the effect's place in the list.
            Effect::Plugin { .. } => return None,
            Effect::Color {
                brightness,
                contrast,
                saturation,
                hue,
                tint,
                tint_amount,
                opacity,
            } => {
                let tint = color(tint, [1.0; 3]);
                simple(
                    self,
                    Pipe::Color,
                    [
                        [
                            brightness.clamp(-1.0, 1.0),
                            contrast.clamp(0.0, 4.0),
                            saturation.clamp(0.0, 4.0),
                            hue.to_radians(),
                        ],
                        [tint[0], tint[1], tint[2], tint_amount.clamp(0.0, 1.0)],
                        [opacity.clamp(0.0, 1.0), 0.0, 0.0, 0.0],
                    ],
                    None,
                )
            }
            Effect::Sharpen { amount } => simple(
                self,
                Pipe::Sharpen,
                [[amount.clamp(0.0, 4.0), 0.0, 0.0, 0.0], [0.0; 4], [0.0; 4]],
                None,
            ),
            Effect::Crop {
                left,
                top,
                right,
                bottom,
            } => {
                // Of the picture itself: what was drawn round it goes.
                let (x, y, cw, ch) = crop_rect(body, *left, *top, *right, *bottom);
                let rect = (stage.pad + x, stage.pad + y, cw, ch);
                let mut cut = self.pass(
                    key,
                    size,
                    to,
                    (cw, ch),
                    Pipe::Copy,
                    stage,
                    rect,
                    NONE,
                    None,
                    steps,
                );
                cut.pad = 0;
                cut
            }
            Effect::Mask {
                shape,
                image,
                feather,
                radius,
                invert,
                x,
                y,
                w: wide,
                h: tall,
            } => {
                let picture = match (shape, image) {
                    (MaskShape::Image, Some(id)) => self.mask(id),
                    _ => None,
                };
                // A picture that is not there masks nothing.
                let shape = match shape {
                    MaskShape::Rectangle => 0.0,
                    MaskShape::Ellipse => 1.0,
                    MaskShape::Image if picture.is_some() => 2.0,
                    MaskShape::Image => return None,
                };
                // The edge and the corners are shares of the mask's own shorter side.
                let (wide, tall) = (wide.clamp(0.0, 4.0), tall.clamp(0.0, 4.0));
                let short = (wide * w).min(tall * h);
                let bind = picture.map(|m| self.bind(&stage.view, &m));
                simple(
                    self,
                    Pipe::Mask,
                    [
                        [
                            shape,
                            feather.clamp(0.0, 0.5) * short,
                            radius.clamp(0.0, 0.5) * short,
                            if *invert { 1.0 } else { 0.0 },
                        ],
                        [w, h, 0.0, 0.0],
                        [x.clamp(-2.0, 3.0), y.clamp(-2.0, 3.0), wide, tall],
                    ],
                    bind,
                )
            }
            Effect::ChromaKey {
                color: key_color,
                similarity,
                smoothness,
                spill,
            } => {
                let c = color(key_color, [0.0, 1.0, 0.0]);
                simple(
                    self,
                    Pipe::Key,
                    [
                        [c[0], c[1], c[2], similarity.clamp(0.0, 1.0)],
                        [smoothness.clamp(0.0, 1.0), spill.clamp(0.0, 1.0), 0.0, 0.0],
                        [0.0; 4],
                    ],
                    None,
                )
            }
            Effect::Blur { radius } => {
                self.blur(key, stage, size, radius.clamp(0.0, 0.2) * short, steps)
            }
            Effect::Pixelate { size: block } => {
                let px = (block.clamp(0.0, 0.25) * short).max(1.0);
                simple(
                    self,
                    Pipe::Pixelate,
                    [[px / tw, px / th, 0.0, 0.0], [0.0; 4], [0.0; 4]],
                    None,
                )
            }
            Effect::Grayscale { amount } => simple(
                self,
                Pipe::Gray,
                [[amount.clamp(0.0, 1.0), 0.0, 0.0, 0.0], [0.0; 4], [0.0; 4]],
                None,
            ),
            Effect::Vignette {
                amount,
                radius,
                softness,
            } => simple(
                self,
                Pipe::Vignette,
                [
                    [
                        amount.clamp(0.0, 1.0),
                        radius.clamp(0.0, 1.5),
                        softness.clamp(0.0, 1.5),
                        0.0,
                    ],
                    [0.0; 4],
                    [0.0; 4],
                ],
                None,
            ),
            Effect::Levels {
                exposure,
                temperature,
                tint,
                highlights,
                shadows,
                black,
                white,
                gamma,
            } => {
                let black = black.clamp(0.0, 0.95);
                simple(
                    self,
                    Pipe::Levels,
                    [
                        [
                            exposure.clamp(-4.0, 4.0),
                            temperature.clamp(-1.0, 1.0),
                            tint.clamp(-1.0, 1.0),
                            gamma.clamp(0.2, 4.0),
                        ],
                        [
                            black,
                            white.clamp(black + 0.05, 1.0),
                            shadows.clamp(-1.0, 1.0),
                            highlights.clamp(-1.0, 1.0),
                        ],
                        [0.0; 4],
                    ],
                    None,
                )
            }
            Effect::Crt {
                curvature,
                scanlines,
                vignette,
                noise,
            } => simple(
                self,
                Pipe::Crt,
                [
                    [
                        curvature.clamp(0.0, 1.0),
                        scanlines.clamp(0.0, 1.0),
                        vignette.clamp(0.0, 1.0),
                        noise.clamp(0.0, 1.0),
                    ],
                    [w, h, 0.0, 0.0],
                    [0.0; 4],
                ],
                None,
            ),
            Effect::OldFilm {
                sepia,
                noise,
                scratches,
                vignette,
            } => simple(
                self,
                Pipe::Film,
                [
                    [
                        sepia.clamp(0.0, 1.0),
                        noise.clamp(0.0, 1.0),
                        scratches.clamp(0.0, 1.0),
                        vignette.clamp(0.0, 1.0),
                    ],
                    [w, h, 0.0, 0.0],
                    [0.0; 4],
                ],
                None,
            ),
            Effect::Glitch {
                amount,
                slices,
                split,
                speed,
            } => simple(
                self,
                Pipe::Glitch,
                [
                    [
                        amount.clamp(0.0, 0.5),
                        slices.clamp(1.0, 200.0),
                        split.clamp(0.0, 1.0),
                        speed.clamp(0.0, 4.0),
                    ],
                    [0.0; 4],
                    [0.0; 4],
                ],
                None,
            ),
            Effect::Ascii {
                size: cell,
                atlas,
                count,
                color: colored,
            } => {
                // No characters to draw with: the picture stays as it is.
                let letters = self.mask(atlas.as_deref()?)?;
                let tall = (cell.clamp(0.0, 0.25) * h).max(4.0);
                let many = (*count).clamp(1, 64);
                let bind = self.bind(&stage.view, &letters);
                simple(
                    self,
                    Pipe::Ascii,
                    [
                        // A character is 0.6 as wide as it is tall.
                        [
                            tall * 0.6 / tw,
                            tall / th,
                            many as f32,
                            if *colored { 1.0 } else { 0.0 },
                        ],
                        [
                            letters.texture().width() as f32 / many as f32,
                            0.0,
                            0.0,
                            0.0,
                        ],
                        [0.0; 4],
                    ],
                    Some(bind),
                )
            }
            Effect::Dot {
                scale,
                angle,
                grayscale,
            } => simple(
                self,
                Pipe::Dot,
                [
                    [
                        (scale.clamp(0.0, 0.1) * short).max(2.0),
                        angle.to_radians(),
                        if *grayscale { 1.0 } else { 0.0 },
                        0.0,
                    ],
                    [w, h, 0.0, 0.0],
                    [0.0; 4],
                ],
                None,
            ),
            Effect::Lut { image, amount } => {
                // No table: the colors stay as they are.
                let (table, steps_a_side) = self.image(image.as_deref()?)?;
                let bind = self.bind(&stage.view, &table);
                simple(
                    self,
                    Pipe::Lut,
                    [
                        [amount.clamp(0.0, 1.0), steps_a_side, 0.0, 0.0],
                        [0.0; 4],
                        [0.0; 4],
                    ],
                    Some(bind),
                )
            }
            Effect::DropShadow {
                color: c,
                opacity,
                blur,
                x,
                y,
            } => self.shadow(
                key,
                stage,
                size,
                effect.pad(short),
                color(c, [0.0; 3]),
                opacity.clamp(0.0, 1.0),
                blur.clamp(0.0, 0.2) * short,
                (x.clamp(-0.2, 0.2) * short, y.clamp(-0.2, 0.2) * short),
                1.0,
                steps,
            ),
            Effect::Glow {
                color: c,
                strength,
                distance,
            } => self.shadow(
                key,
                stage,
                size,
                effect.pad(short),
                color(c, [1.0; 3]),
                1.0,
                distance.clamp(0.0, 0.2) * short,
                (0.0, 0.0),
                strength.clamp(0.0, 8.0),
                steps,
            ),
            Effect::Outline {
                color: c,
                opacity,
                thickness,
            } => {
                let thick = (thickness.clamp(0.0, 0.1) * short).max(1.0);
                let own = self.padded(key, stage, size, effect.pad(short), steps);
                let c = color(c, [1.0; 3]);
                let to = free(&[own.work]);
                let rect = (0, 0, own.content.0, own.content.1);
                self.pass(
                    key,
                    size,
                    to,
                    own.content,
                    Pipe::Outline,
                    &own,
                    rect,
                    [
                        [c[0], c[1], c[2], opacity.clamp(0.0, 1.0)],
                        [thick / tw, thick / th, 0.0, 0.0],
                        [0.0; 4],
                    ],
                    None,
                    steps,
                )
            }
        })
    }

    /// The picture with `margin` see-through pixels round it.
    fn padded(
        &mut self,
        key: u64,
        stage: &Stage,
        size: (u32, u32),
        margin: u32,
        steps: &mut Vec<Step>,
    ) -> Stage {
        let to = free(&[stage.work]);
        let content = (stage.content.0 + 2 * margin, stage.content.1 + 2 * margin);
        let whole = (0, 0, stage.content.0, stage.content.1);
        let work = self.work(key, to, size);
        let (target, view, bind) = (
            work.levels[0].0.clone(),
            work.view.clone(),
            work.bind.clone(),
        );
        steps.push(draw(
            &target,
            content,
            Pipe::Clear,
            stage,
            FULL,
            whole,
            NONE,
            None,
        ));
        let (cw, ch) = (stage.content.0 as f32, stage.content.1 as f32);
        let (pw, ph, m) = (content.0 as f32, content.1 as f32, margin as f32);
        let middle = (
            [2.0 * cw / pw, 0.0, -1.0 + 2.0 * m / pw, 0.0],
            [0.0, -2.0 * ch / ph, 1.0 - 2.0 * m / ph, 0.0],
        );
        steps.push(draw(
            &target,
            content,
            Pipe::Copy,
            stage,
            middle,
            whole,
            NONE,
            None,
        ));
        Stage {
            view,
            bind,
            size,
            content,
            opaque: false,
            premultiplied: false,
            work: Some(to),
            pad: stage.pad + margin,
        }
    }

    /// The picture blurred by about `radius` pixels (a Kawase blur: a few draws of four
    /// taps each, further apart every time). A wide blur is worked out on a smaller copy
    /// of the picture, which is what keeps it cheap and smooth.
    fn blur(
        &mut self,
        key: u64,
        stage: &Stage,
        size: (u32, u32),
        radius: f32,
        steps: &mut Vec<Step>,
    ) -> Stage {
        let (tw, th) = (size.0 as f32, size.1 as f32);
        let mut small = 1u32;
        while radius / small as f32 > 6.0 && small < 8 {
            small *= 2;
        }
        let low = (
            stage.content.0.div_ceil(small).max(1),
            stage.content.1.div_ceil(small).max(1),
        );
        let a = free(&[stage.work]);
        let b = free(&[stage.work, Some(a)]);
        let whole = (0, 0, stage.content.0, stage.content.1);
        let taps = |px: f32| [[px / tw, px / th, 0.0, 0.0], [0.0; 4], [0.0; 4]];
        // Made smaller: each tap takes in a square of the picture.
        let first = if radius < 0.5 {
            0.0
        } else {
            0.5 * small as f32
        };
        let mut now = self.pass(
            key,
            size,
            a,
            low,
            Pipe::Blur,
            stage,
            whole,
            taps(first),
            None,
            steps,
        );
        let reach = radius / small as f32 / 2.5;
        for step in 0..3 {
            let to = if now.work == Some(a) { b } else { a };
            let rect = (0, 0, low.0, low.1);
            let px = (step as f32 + 0.5) * reach;
            now = self.pass(
                key,
                size,
                to,
                low,
                Pipe::Blur,
                &now,
                rect,
                taps(px),
                None,
                steps,
            );
        }
        if small > 1 {
            let to = if now.work == Some(a) { b } else { a };
            let rect = (0, 0, low.0, low.1);
            now = self.pass(
                key,
                size,
                to,
                stage.content,
                Pipe::Copy,
                &now,
                rect,
                NONE,
                None,
                steps,
            );
        }
        now.pad = stage.pad;
        now
    }

    /// The picture with its own shape, blurred and colored, under it: a shadow (moved
    /// aside) or a glow (not moved, and stronger).
    #[allow(clippy::too_many_arguments)]
    fn shadow(
        &mut self,
        key: u64,
        stage: &Stage,
        size: (u32, u32),
        margin: u32,
        color: [f32; 3],
        opacity: f32,
        blur: f32,
        moved: (f32, f32),
        strength: f32,
        steps: &mut Vec<Step>,
    ) -> Stage {
        let (tw, th) = (size.0 as f32, size.1 as f32);
        let own = self.padded(key, stage, size, margin, steps);
        let soft = self.blur(key, &own, size, blur, steps);
        let to = free(&[own.work, soft.work]);
        let bind = self.bind(&soft.view, &own.view);
        let rect = (0, 0, own.content.0, own.content.1);
        let mut out = self.pass(
            key,
            size,
            to,
            own.content,
            Pipe::Shadow,
            &soft,
            rect,
            [
                [color[0], color[1], color[2], opacity],
                [moved.0 / tw, moved.1 / th, strength, 0.0],
                [0.0; 4],
            ],
            Some(bind),
            steps,
        );
        out.pad = own.pad;
        out
    }

    /// `after` where the area is and `before` everywhere else.
    fn within(
        &mut self,
        key: u64,
        area: &Area,
        before: &Stage,
        after: &Stage,
        size: (u32, u32),
        steps: &mut Vec<Step>,
    ) -> Stage {
        let to = free(&[before.work, after.work]);
        let bind = self.bind(&before.view, &after.view);
        let (w, h) = (before.content.0 as f32, before.content.1 as f32);
        let (aw, ah) = (area.w.clamp(0.0, 2.0), area.h.clamp(0.0, 2.0));
        let short = (aw * w).min(ah * h);
        let whole = (0, 0, before.content.0, before.content.1);
        self.pass(
            key,
            size,
            to,
            before.content,
            Pipe::Area,
            before,
            whole,
            [
                [
                    if area.shape == MaskShape::Ellipse {
                        1.0
                    } else {
                        0.0
                    },
                    area.feather.clamp(0.0, 0.5) * short,
                    area.radius.clamp(0.0, 0.5) * short,
                    if area.invert { 1.0 } else { 0.0 },
                ],
                [area.x.clamp(-1.0, 2.0), area.y.clamp(-1.0, 2.0), aw, ah],
                [w, h, 0.0, 0.0],
            ],
            Some(bind),
            steps,
        )
    }

    /// A color table as a texture, and how many steps a side it has; loaded the first
    /// time it is asked for. It is `n` squares of `n` by `n` side by side.
    fn image(&mut self, id: &str) -> Option<(wgpu::TextureView, f32)> {
        if let Some(known) = self.images.get(id) {
            return known.clone();
        }
        let made = self
            .image_loader
            .as_ref()
            .and_then(|load| load(id))
            .filter(|p: &Picture| {
                (2..=64).contains(&p.height)
                    && p.width == p.height * p.height
                    && p.pixels.len() == (p.width * p.height * 4) as usize
            })
            .map(|p| {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("color table"),
                    size: extent((p.width, p.height)),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: super::FORMAT,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                self.queue.write_texture(
                    texture.as_image_copy(),
                    &p.pixels,
                    rows(p.width * 4),
                    extent((p.width, p.height)),
                );
                (texture.create_view(&Default::default()), p.height as f32)
            });
        self.images.insert(id.to_string(), made.clone());
        made
    }
}

#[cfg(test)]
mod tests {
    use super::super::{adapters, open};
    use super::*;
    use crate::{Filter, LayerSpec, MaskImage, Place};

    fn canvas(width: u32, height: u32) -> Canvas {
        let adapter = adapters().into_iter().next().expect("a graphics card");
        let (device, queue) = open(&adapter).unwrap();
        Canvas::new(device, queue, width, height, Filter::Fast).unwrap()
    }

    /// Draws layer 1 with `effects`, placed at `place`, and reads the canvas back.
    fn drawn(c: &mut Canvas, effects: &[Effect], place: Option<Place>) -> Picture {
        let target = c.new_target();
        let layers = [LayerSpec {
            key: 1,
            effects,
            place,
        }];
        c.render(&layers, &target.create_view(&Default::default()))
            .unwrap();
        c.read(&target, c.size().0, c.size().1).unwrap()
    }

    /// The pixel at (x, y), as blue, green, red, alpha.
    fn pixel(p: &Picture, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * p.width + x) * 4) as usize;
        p.pixels[at..at + 4].try_into().unwrap()
    }

    fn close(a: [u8; 4], b: [u8; 4]) -> bool {
        a.iter()
            .zip(b)
            .all(|(x, y)| (*x as i32 - y as i32).abs() <= 6)
    }

    const RED: [u8; 4] = [0, 0, 255, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];
    const BLACK: [u8; 4] = [0, 0, 0, 255];

    /// Left half white, right half black.
    fn halves(c: &mut Canvas, size: (u32, u32)) {
        let pixels: Vec<u8> = (0..size.0 * size.1)
            .flat_map(|i| {
                if i % size.0 < size.0 / 2 {
                    WHITE
                } else {
                    BLACK
                }
            })
            .collect();
        c.upload(1, size.0, size.1, &pixels).unwrap();
    }

    fn solid(c: &mut Canvas, size: (u32, u32), bgra: [u8; 4]) {
        let pixels: Vec<u8> = (0..size.0 * size.1).flat_map(|_| bgra).collect();
        c.upload(1, size.0, size.1, &pixels).unwrap();
    }

    #[test]
    fn a_blur_spreads_an_edge_and_leaves_the_rest() {
        let mut c = canvas(400, 400);
        halves(&mut c, (400, 400));
        for radius in [0.01, 0.1] {
            let p = drawn(&mut c, &[Effect::Blur { radius }], None);
            // At the edge: grey. Far from it: as it was.
            let edge = pixel(&p, 200, 200)[0];
            assert!((70..=185).contains(&edge), "radius {radius}: {edge}");
            assert!(close(pixel(&p, 20, 200), WHITE), "{:?}", pixel(&p, 20, 200));
            assert!(
                close(pixel(&p, 380, 200), BLACK),
                "{:?}",
                pixel(&p, 380, 200)
            );
        }
        // The wide one reaches where the narrow one does not.
        let narrow = pixel(
            &drawn(&mut c, &[Effect::Blur { radius: 0.01 }], None),
            225,
            200,
        )[0];
        let wide = pixel(
            &drawn(&mut c, &[Effect::Blur { radius: 0.1 }], None),
            225,
            200,
        )[0];
        assert!(narrow < 12 && wide > 25, "{narrow} {wide}");
    }

    #[test]
    fn squares_color_and_corners() {
        let mut c = canvas(400, 400);
        halves(&mut c, (400, 400));
        // Squares of a tenth: the one over the edge (x 160 to 200 is white, the block
        // from 200 on black) is one color all over.
        let p = drawn(&mut c, &[Effect::Pixelate { size: 0.1 }], None);
        assert_eq!(pixel(&p, 165, 100), pixel(&p, 195, 130));

        solid(&mut c, (200, 200), RED);
        let grey = pixel(
            &drawn(&mut c, &[Effect::Grayscale { amount: 1.0 }], None),
            200,
            200,
        );
        assert!(
            grey[0] == grey[1] && grey[1] == grey[2] && grey[0] > 30,
            "{grey:?}"
        );

        solid(&mut c, (200, 200), [100, 100, 100, 255]);
        let plain = Effect::Levels {
            exposure: 0.0,
            temperature: 0.0,
            tint: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            black: 0.0,
            white: 1.0,
            gamma: 1.0,
        };
        assert!(close(
            pixel(&drawn(&mut c, std::slice::from_ref(&plain), None), 200, 200),
            [100, 100, 100, 255]
        ));
        let brighter = Effect::Levels {
            exposure: 1.0,
            temperature: 0.0,
            tint: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            black: 0.0,
            white: 1.0,
            gamma: 1.0,
        };
        let lit = pixel(&drawn(&mut c, &[brighter], None), 200, 200);
        assert!((190..=210).contains(&lit[0]), "{lit:?}");
        let warmer = Effect::Levels {
            exposure: 0.0,
            temperature: 1.0,
            tint: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            black: 0.0,
            white: 1.0,
            gamma: 1.0,
        };
        let warm = pixel(&drawn(&mut c, &[warmer], None), 200, 200);
        assert!(warm[2] > warm[1] && warm[1] > warm[0], "{warm:?}");

        solid(&mut c, (200, 200), WHITE);
        let dark = Effect::Vignette {
            amount: 1.0,
            radius: 0.5,
            softness: 0.3,
        };
        let p = drawn(&mut c, &[dark], None);
        assert!(close(pixel(&p, 200, 200), WHITE));
        assert!(pixel(&p, 6, 6)[0] < 40, "{:?}", pixel(&p, 6, 6));
    }

    #[test]
    fn a_mask_has_a_place_and_a_size() {
        let mut c = canvas(400, 400);
        solid(&mut c, (200, 200), RED);
        // The left half of the picture, and then a small ellipse in its lower right.
        let mask = |shape, x, y, w, h| {
            [Effect::Mask {
                shape,
                image: None,
                feather: 0.0,
                radius: 0.0,
                invert: false,
                x,
                y,
                w,
                h,
            }]
        };
        let p = drawn(
            &mut c,
            &mask(MaskShape::Rectangle, 0.25, 0.5, 0.5, 1.0),
            None,
        );
        assert!(close(pixel(&p, 100, 200), RED), "{:?}", pixel(&p, 100, 200));
        assert!(
            close(pixel(&p, 300, 200), BLACK),
            "{:?}",
            pixel(&p, 300, 200)
        );
        let p = drawn(
            &mut c,
            &mask(MaskShape::Ellipse, 0.75, 0.75, 0.25, 0.25),
            None,
        );
        assert!(close(pixel(&p, 300, 300), RED), "{:?}", pixel(&p, 300, 300));
        assert!(
            close(pixel(&p, 200, 200), BLACK),
            "{:?}",
            pixel(&p, 200, 200)
        );
        assert!(
            close(pixel(&p, 345, 345), BLACK),
            "{:?}",
            pixel(&p, 345, 345)
        );
    }

    #[test]
    fn an_effect_can_be_kept_to_an_area() {
        let mut c = canvas(400, 400);
        solid(&mut c, (200, 200), RED);
        let area = Area {
            shape: MaskShape::Rectangle,
            x: 0.25,
            y: 0.5,
            w: 0.5,
            h: 1.0,
            feather: 0.0,
            radius: 0.0,
            invert: false,
        };
        let left = [Effect::Within {
            area,
            effect: Box::new(Effect::Grayscale { amount: 1.0 }),
        }];
        let p = drawn(&mut c, &left, None);
        let grey = pixel(&p, 100, 200);
        assert!(grey[0] == grey[1] && grey[1] == grey[2], "{grey:?}");
        assert!(close(pixel(&p, 300, 200), RED), "{:?}", pixel(&p, 300, 200));

        // The other way round, after another effect, and a blur (several draws) in it.
        let right = [
            Effect::Sharpen { amount: 0.0 },
            Effect::Within {
                area: Area {
                    invert: true,
                    ..area
                },
                effect: Box::new(Effect::Grayscale { amount: 1.0 }),
            },
            Effect::Within {
                area: Area {
                    shape: MaskShape::Ellipse,
                    ..area
                },
                effect: Box::new(Effect::Blur { radius: 0.05 }),
            },
        ];
        let p = drawn(&mut c, &right, None);
        assert!(close(pixel(&p, 100, 200), RED), "{:?}", pixel(&p, 100, 200));
        let grey = pixel(&p, 300, 200);
        assert!(grey[0] == grey[1] && grey[1] == grey[2], "{grey:?}");
        // A crop is not kept to an area: it cuts.
        let crop = [Effect::Within {
            area,
            effect: Box::new(Effect::Crop {
                left: 0.5,
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
            }),
        }];
        assert_eq!(c.size_of(1, &crop), Some((100, 200)));
    }

    #[test]
    fn a_shadow_and_an_outline_are_drawn_round_the_picture_where_it_is() {
        let mut c = canvas(400, 400);
        solid(&mut c, (100, 100), RED);
        // The picture takes the middle quarter: 150 to 250 each way.
        let middle = Place {
            x: 0.5,
            y: 0.5,
            w: 0.25,
            h: 0.25,
            rotation: 0.0,
            flip_h: false,
            flip_v: false,
        };
        let shadow = [Effect::DropShadow {
            color: "#ffffff".into(),
            opacity: 1.0,
            blur: 0.02,
            x: 0.1,
            y: 0.1,
        }];
        let p = drawn(&mut c, &shadow, Some(middle));
        // The picture is where it was, the shadow down and to the right of it.
        assert!(close(pixel(&p, 152, 152), RED), "{:?}", pixel(&p, 152, 152));
        assert!(close(pixel(&p, 248, 248), RED), "{:?}", pixel(&p, 248, 248));
        assert!(pixel(&p, 255, 255)[0] > 200, "{:?}", pixel(&p, 255, 255));
        assert!(
            close(pixel(&p, 140, 140), BLACK),
            "{:?}",
            pixel(&p, 140, 140)
        );
        assert_eq!(c.size_of(1, &shadow), Some((100, 100)));

        let outline = [Effect::Outline {
            color: "#00ff00".into(),
            opacity: 1.0,
            thickness: 0.05,
        }];
        let p = drawn(&mut c, &outline, Some(middle));
        assert!(close(pixel(&p, 200, 200), RED));
        assert!(
            close(pixel(&p, 147, 200), [0, 255, 0, 255]),
            "{:?}",
            pixel(&p, 147, 200)
        );
        assert!(
            close(pixel(&p, 252, 200), [0, 255, 0, 255]),
            "{:?}",
            pixel(&p, 252, 200)
        );
        assert!(
            close(pixel(&p, 135, 200), BLACK),
            "{:?}",
            pixel(&p, 135, 200)
        );

        let glow = [Effect::Glow {
            color: "#0000ff".into(),
            strength: 4.0,
            distance: 0.1,
        }];
        let p = drawn(&mut c, &glow, Some(middle));
        assert!(close(pixel(&p, 200, 200), RED));
        let beside = pixel(&p, 146, 200);
        assert!(beside[0] > 80 && beside[2] < 30, "{beside:?}");

        // Both, and a crop after them, which is of the picture itself.
        let all = [
            outline[0].clone(),
            shadow[0].clone(),
            Effect::Crop {
                left: 0.5,
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
            },
        ];
        assert_eq!(c.size_of(1, &all), Some((50, 100)));
        let p = drawn(&mut c, &all, None);
        assert!(close(pixel(&p, 200, 200), RED), "{:?}", pixel(&p, 200, 200));
    }

    #[test]
    fn tables_and_characters_come_from_pictures() {
        let mut c = canvas(400, 400);
        solid(&mut c, (200, 200), RED);
        // A table of two steps that turns every color into its opposite.
        c.set_image_loader(|id| {
            (id == "opposite").then(|| {
                let mut pixels = Vec::new();
                for g in 0..2u8 {
                    for b in 0..2u8 {
                        for r in 0..2u8 {
                            pixels.extend_from_slice(&[
                                255 - b * 255,
                                255 - g * 255,
                                255 - r * 255,
                                255,
                            ]);
                        }
                    }
                }
                Picture {
                    width: 4,
                    height: 2,
                    pixels,
                }
            })
        });
        let table = |id: &str, amount| Effect::Lut {
            image: Some(id.into()),
            amount,
        };
        let p = drawn(&mut c, &[table("opposite", 1.0)], None);
        assert!(
            close(pixel(&p, 200, 200), [255, 255, 0, 255]),
            "{:?}",
            pixel(&p, 200, 200)
        );
        // None of it, or a table that is not there: as it was.
        assert!(close(
            pixel(&drawn(&mut c, &[table("opposite", 0.0)], None), 200, 200),
            RED
        ));
        assert!(close(
            pixel(&drawn(&mut c, &[table("gone", 1.0)], None), 200, 200),
            RED
        ));

        // Two characters: nothing, and a full block. A bright picture is all blocks.
        c.set_mask_loader(|id| {
            (id == "two").then(|| MaskImage {
                width: 2,
                height: 1,
                pixels: vec![0, 255],
            })
        });
        solid(&mut c, (200, 200), WHITE);
        let letters = |color| Effect::Ascii {
            size: 0.05,
            atlas: Some("two".into()),
            count: 2,
            color,
        };
        assert!(close(
            pixel(&drawn(&mut c, &[letters(false)], None), 201, 203),
            WHITE
        ));
        solid(&mut c, (200, 200), [20, 20, 20, 255]);
        assert!(close(
            pixel(&drawn(&mut c, &[letters(true)], None), 201, 203),
            BLACK
        ));
    }

    #[test]
    fn the_looks_draw_and_some_of_them_move() {
        let mut c = canvas(320, 180);
        halves(&mut c, (320, 180));
        let looks = [
            Effect::Crt {
                curvature: 0.5,
                scanlines: 0.5,
                vignette: 0.3,
                noise: 0.2,
            },
            Effect::OldFilm {
                sepia: 0.6,
                noise: 0.4,
                scratches: 0.5,
                vignette: 0.4,
            },
            Effect::Glitch {
                amount: 0.1,
                slices: 12.0,
                split: 0.5,
                speed: 1.0,
            },
            Effect::Dot {
                scale: 0.02,
                angle: 30.0,
                grayscale: true,
            },
        ];
        for look in &looks {
            let p = drawn(&mut c, std::slice::from_ref(look), None);
            assert!(p.pixels.iter().any(|&b| b > 40), "{look:?} drew nothing");
        }
        assert!(Canvas::animated(&looks[..3]));
        assert!(!Canvas::animated(&looks[3..]));
        // All of them at once, and then some: twelve effects, with three working pictures.
        let mut many = looks.to_vec();
        many.push(Effect::Blur { radius: 0.02 });
        many.push(Effect::Pixelate { size: 0.02 });
        many.push(Effect::Grayscale { amount: 0.5 });
        drawn(&mut c, &many, None);
        assert!(c.snapshot(1, &many).unwrap().is_some());
    }
}
