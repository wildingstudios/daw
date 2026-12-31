//! Frame processing shared by the video monitor and offline renders.
use crate::Image;
use daw_core::fx::visual::{Kind::*, Process};

fn smooth(src: &[u8], dst: &mut [u8], lines: usize, len: usize, step: usize, stride: usize, radius: usize) {
    for line in 0..lines {
        let mut sum = [0u32; 4];
        let at = |n| (line * stride + n * step) * 4;
        for i in 0..len + radius {
            if i < len {
                for k in 0..4 {
                    sum[k] += src[at(i) + k] as u32;
                }
            }
            if i < radius {
                continue;
            }
            let x = i - radius;
            if x > radius {
                for k in 0..4 {
                    sum[k] -= src[at(x - radius - 1) + k] as u32;
                }
            }
            let count = (i.min(len - 1) + 1 - x.saturating_sub(radius)) as u32;
            for k in 0..4 {
                dst[at(x) + k] = ((sum[k] + count / 2) / count) as u8;
            }
        }
    }
}

fn sample(src: &[u8], w: usize, h: usize, x: f32, y: f32, out: &mut [u8]) {
    if x < -0.5 || y < -0.5 || x >= w as f32 - 0.5 || y >= h as f32 - 0.5 {
        out.fill(0);
        return;
    }
    let (x, y) = (x.max(0.), y.max(0.));
    let (i, j) = (x as usize, y as usize);
    let (dx, dy) = (x - i as f32, y - j as f32);
    let a = (j * w + i) * 4;
    let b = if i + 1 < w { a + 4 } else { a };
    let offset = if j + 1 < h { w * 4 } else { 0 };
    for k in 0..4 {
        let row = |n| src[a + n + k] as f32 * (1. - dx) + src[b + n + k] as f32 * dx;
        out[k] = (row(0) * (1. - dy) + row(offset) * dy + 0.5) as u8;
    }
}

pub fn process(img: &mut Image, stack: &[Process]) {
    let (w, h) = (img.width as usize, img.height as usize);
    if w == 0 || h == 0 || img.rgba.len() != w * h * 4 {
        return;
    }
    let (width, height) = (w as f32, h as f32);
    let (cx, cy) = ((width - 1.) * 0.5, (height - 1.) * 0.5);
    let mut source = Vec::new();
    let mut temp = Vec::new();
    for effect in stack {
        let [enabled, mix, a, b, c, d, f, _] = effect.values;
        if enabled < 0.5 || mix <= 0. {
            continue;
        }
        let kind = effect.kind;
        let pixels = &mut img.rgba;
        let spatial = matches!(kind, Crop | PanZoom | Rotate | Mirror | Kaleidoscope | Wave | Split | Pixelate | Blur | Glow);
        if spatial || mix < 1. {
            source.clone_from(pixels)
        }
        if matches!(kind, Blur | Glow) {
            temp.resize(pixels.len(), 0);
            smooth(&source, &mut temp, h, w, 1, w, a as usize);
            smooth(&temp, pixels, w, h, w, 1, a as usize);
            for (i, v) in pixels.iter_mut().enumerate() {
                if i % 4 == 3 {
                    *v = source[i]
                } else if kind == Glow {
                    *v = 255 - ((255 - source[i] as u16) * (255 - *v as u16) / 255) as u8
                }
            }
        } else if spatial {
            let (sin, cos) = (if kind == Mirror { 2. * a } else { a }).to_radians().sin_cos();
            let block = (a as usize).max(1);
            for (y, row) in pixels.chunks_exact_mut(w * 4).enumerate() {
                let py = y as f32 - cy;
                let wave = (y as f32 * 0.09).sin() * a;
                for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let px = x as f32 - cx;
                    let (u, v) = match kind {
                        Crop => (
                            a * width + (x as f32 + 0.5) * (1. - a - b).max(0.01) - 0.5,
                            c * height + (y as f32 + 0.5) * (1. - c - d).max(0.01) - 0.5,
                        ),
                        PanZoom => (cx + (px - b * width) / a, cy + (py - c * height) / a),
                        Rotate => (cx + px * cos + py * sin, cy + py * cos - px * sin),
                        Mirror => (cx - px * cos - py * sin, cy + py * cos - px * sin),
                        Kaleidoscope => {
                            let segment = std::f32::consts::TAU / a;
                            let angle = ((py.atan2(px) + segment * 0.5).rem_euclid(segment) - segment * 0.5).abs();
                            let radius = px.hypot(py);
                            ((cx + radius * angle.cos()).rem_euclid(width), (cy + radius * angle.sin()).rem_euclid(height))
                        }
                        Wave => ((x as f32 - wave).rem_euclid(width), y as f32),
                        Pixelate => {
                            let i = ((y / block * block) * w + x / block * block) * 4;
                            pixel.copy_from_slice(&source[i..i + 4]);
                            continue;
                        }
                        Split => {
                            pixel[0] = source[(y * w + x.saturating_sub(a as usize)) * 4];
                            pixel[2] = source[(y * w + (x + a as usize).min(w - 1)) * 4 + 2];
                            continue;
                        }
                        _ => unreachable!(),
                    };
                    sample(&source, w, h, u, v, pixel)
                }
            }
        } else {
            let (sin, cos) = a.to_radians().sin_cos();
            let exposure = 2f32.powf(a.clamp(-4., 4.));
            let mut seed = 3417u32;
            for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let [r, g, blue] = [pixel[0] as f32, pixel[1] as f32, pixel[2] as f32];
                let l = 0.2126 * r + 0.7152 * g + 0.0722 * blue;
                let rgb = [r, g, blue];
                let next = match kind {
                    Opacity => {
                        pixel[3] = (pixel[3] as f32 * a + 0.5) as u8;
                        continue;
                    }
                    Grade => {
                        let [r, g, z] = rgb.map(|v| ((l + (v - l) * d) * exposure - 127.5) * f + 127.5);
                        [r + 65. * b, g - 55. * c, z - 65. * b]
                    }
                    Balance => [r + 180. * a, g + 180. * b, blue + 180. * c],
                    Hue => {
                        let u = (r + g + blue) / 3.;
                        let s = sin / 3f32.sqrt();
                        [u + (r - u) * cos + (blue - g) * s, u + (g - u) * cos + (r - blue) * s, u + (blue - u) * cos + (g - r) * s]
                    }
                    Saturation => rgb.map(|v| l + (v - l) * a),
                    Contrast => rgb.map(|v| (v - 127.5) * a + 127.5),
                    Brightness => rgb.map(|v| v * a),
                    Monochrome => rgb.map(|v| v + (l - v) * a),
                    Invert => rgb.map(|v| v + (255. - 2. * v) * a),
                    Sepia => [
                        r + (0.393 * r + 0.769 * g + 0.189 * blue - r) * a,
                        g + (0.349 * r + 0.686 * g + 0.168 * blue - g) * a,
                        blue + (0.272 * r + 0.534 * g + 0.131 * blue - blue) * a,
                    ],
                    Posterise => {
                        let step = 255. / (a - 1.);
                        rgb.map(|v| (v / step).round() * step)
                    }
                    Threshold => [if l >= 255. * a { 255. } else { 0. }; 3],
                    Vignette => {
                        let dist = ((i % w) as f32 - cx).hypot((i / w) as f32 - cy) / cx.hypot(cy).max(1.);
                        rgb.map(|v| v * (1. - dist * a))
                    }
                    Scanlines => {
                        let spacing = (a as usize).max(2);
                        if i / w % spacing >= (spacing * 2 / 5).max(1) {
                            continue;
                        }
                        rgb.map(|v| v * 0.17)
                    }
                    Grain => {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        let n = (seed as f32 / u32::MAX as f32 - 0.5) * a * 200.;
                        rgb.map(|v| v + n)
                    }
                    _ => unreachable!(),
                };
                for k in 0..3 {
                    pixel[k] = (next[k] + 0.5) as u8
                }
            }
        }
        if mix < 1. {
            for (p, &s) in pixels.iter_mut().zip(&source) {
                *p = (s as f32 + (*p as f32 - s as f32) * mix + 0.5) as u8
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daw_core::fx::visual::{Kind, Rack, Scope};

    #[test]
    fn every_effect_accepts_small_odd_frames_and_respects_bypass_and_mix() {
        for &kind in Kind::ALL {
            let mut rack = Rack::new(false);
            rack.add_effect(Scope::Track, kind);
            let original: Vec<_> = (0..5 * 7 * 4).map(|k| (k * 47) as u8).collect();
            let mut img = Image { width: 5, height: 7, rgba: original.clone() };
            let mut fx = rack.effects[0].evaluate(0, &[], 0.);
            fx.values[0] = 0.;
            process(&mut img, &[fx]);
            assert_eq!(img.rgba, original);
            fx.values[0] = 1.;
            fx.values[1] = 0.;
            process(&mut img, &[fx]);
            assert_eq!(img.rgba, original);
            fx.values[1] = 1.;
            process(&mut img, &[fx]);
            assert_eq!(img.rgba.len(), original.len());
        }
    }
}
