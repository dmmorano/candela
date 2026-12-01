//! 16-bit linear scan data -> 8-bit display image.

use eframe::egui::ColorImage;
use opticfilm::Image;

use crate::settings::Display;

pub fn render(img: &Image, mode: Display) -> ColorImage {
    let mut rgb = vec![0u8; img.width * img.height * 3];
    match mode {
        Display::Linear => {
            for (o, &v) in rgb.iter_mut().zip(&img.data) {
                *o = (v >> 8) as u8;
            }
        }
        Display::Brightened => {
            let lut: Vec<u8> =
                (0..256).map(|i| ((i as f64 / 255.0).powf(1.0 / 2.2) * 255.0).round() as u8).collect();
            for (o, &v) in rgb.iter_mut().zip(&img.data) {
                *o = lut[(v >> 8) as usize];
            }
        }
        Display::Negative => negative(img, &mut rgb),
    }
    ColorImage::from_rgb([img.width, img.height], &rgb)
}

/// Per channel: density relative to the film base (the brightest content),
/// stretched between the 0.5th and 99.5th percentiles. A viewing aid, not a
/// conversion.
fn negative(img: &Image, rgb: &mut [u8]) {
    for c in 0..3 {
        let samples = central_samples(img, c);
        if samples.is_empty() {
            continue;
        }
        let base = percentile(&samples, 0.995).max(1.0);
        let density = |v: f32| (base / v.max(1.0)).ln();
        let d: Vec<f32> = samples.iter().map(|&v| density(v)).collect();
        let (lo, hi) = (percentile(&d, 0.005), percentile(&d, 0.995));
        let scale = if hi > lo { 255.0 / (hi - lo) } else { 0.0 };
        // Values are u16, so a LUT over 16-bit input is cheap.
        let lut: Vec<u8> =
            (0..=u16::MAX).map(|v| ((density(f32::from(v)) - lo) * scale).clamp(0.0, 255.0) as u8).collect();
        for (i, &v) in img.data.iter().enumerate().skip(c).step_by(3) {
            rgb[i] = lut[v as usize];
        }
    }
}

/// Up to ~50k samples of one channel from the central 90% of the image.
fn central_samples(img: &Image, c: usize) -> Vec<f32> {
    let (bx, by) = (img.width / 20, img.height / 20);
    let (w, h) = (img.width - 2 * bx, img.height - 2 * by);
    let step = ((w * h) / 50_000).max(1);
    (0..w * h)
        .step_by(step)
        .map(|i| {
            let (x, y) = (bx + i % w, by + i / w);
            f32::from(img.data[(y * img.width + x) * 3 + c])
        })
        .collect()
}

fn percentile(values: &[f32], q: f32) -> f32 {
    let mut v = values.to_vec();
    let k = ((v.len() - 1) as f32 * q) as usize;
    *v.select_nth_unstable_by(k, f32::total_cmp).1
}
