//! Offset between the infrared and color passes.

use crate::ir::plane::{Plane, quantile};

/// Samples per correlation; larger overlaps are strided down to about this.
const NCC_SAMPLES: f64 = 250_000.0;
/// High-pass box radius: keeps dust and grain, drops the image's shading.
const HIGH_PASS: usize = 4;
/// Infrared pixels this many noise deviations darker than their
/// surroundings are defects to register on.
const DEFECT_SIGMA: f32 = 4.0;
/// Fewer defect pixels than this: register on the whole frame instead.
const MIN_DEFECT_PIXELS: usize = 200;

/// The central part of each plane used for the edge match, as a fraction
/// cut from each side: the picture, away from the holder's edges, which the
/// lamp and the infrared LED light differently.
const EDGE_MARGIN: f32 = 0.15;
/// The edge match must reach this correlation, and beat the matches
/// EDGE_RING pixels away by EDGE_CONTRAST, to be trusted.
const EDGE_MIN_NCC: f64 = 0.1;
const EDGE_CONTRAST: f64 = 0.04;
const EDGE_RING: i32 = 4;
/// The finest level matched is at most this wide: in a full-resolution
/// scan the infrared is too soft (blur ~4 px at 3600 dpi) for a sharp
/// match, and the fine levels add only the grain.
const EDGE_WIDTH: usize = 1800;
/// Nor is a center narrower than this matched (a small scan area at a low
/// infrared resolution): too few edges to place it precisely.
const EDGE_MIN_WIDTH: usize = 256;

/// The shift as `estimate_shift`, found from the picture: dense dye absorbs
/// a little infrared, so the infrared shows the picture's edges too.
/// Normalized cross-correlation of edge-strength maps (gradient magnitude),
/// coarse to fine, over the center of the frame. Planes are logarithms, of
/// the same size; None when the match is not clearly better than those
/// around it, or the frame is too small.
pub fn estimate_edge_shift(color: &Plane, infrared: &Plane, max_shift: f32) -> Option<(f32, f32)> {
    let (mut color, mut infrared) = (central(color), central(infrared));
    if color.width < EDGE_MIN_WIDTH || color.height < EDGE_MIN_WIDTH / 2 {
        return None;
    }
    let (width, height) = (color.width as f32, color.height as f32);
    while color.width > EDGE_WIDTH {
        let (w, h) = (color.width / 2, color.height / 2);
        (color, infrared) = (color.downsample(w, h), infrared.downsample(w, h));
    }
    let scale = (width / color.width as f32, height / color.height as f32);
    let (pyramid, reach) = pyramid(&color, &infrared, max_shift / scale.0);
    let levels: Vec<(Plane, Plane)> = pyramid.iter().map(|(c, i)| (edges(c), edges(i))).collect();

    let (c, i) = levels.last().expect("one level");
    let mut best = search(c, i, (0, 0), reach.ceil() as i32 + 1);
    for (c, i) in levels.iter().rev().skip(1) {
        best = search(c, i, (best.0 * 2, best.1 * 2), 2);
    }
    let (c, i) = &levels[0];
    let at = |dx: i32, dy: i32| ncc(c, i, best.0 + dx, best.1 + dy);
    let peak = at(0, 0);
    let ring = (0..8)
        .map(|k| {
            let a = k as f64 * std::f64::consts::FRAC_PI_4;
            at((a.cos() * f64::from(EDGE_RING)).round() as i32, (a.sin() * f64::from(EDGE_RING)).round() as i32)
        })
        .fold(f64::MIN, f64::max);
    log::debug!("edge match at {best:?}: correlation {peak:.3}, {EDGE_RING} px away {ring:.3}");
    if peak < EDGE_MIN_NCC || peak - ring < EDGE_CONTRAST {
        return None;
    }
    let fx = parabola_peak(at(-1, 0), peak, at(1, 0));
    let fy = parabola_peak(at(0, -1), peak, at(0, 1));
    Some(((best.0 as f32 + fx) * scale.0, (best.1 as f32 + fy) * scale.1))
}

/// The center of a plane, EDGE_MARGIN cut from each side.
fn central(p: &Plane) -> Plane {
    let (x0, y0) = ((p.width as f32 * EDGE_MARGIN) as usize, (p.height as f32 * EDGE_MARGIN) as usize);
    let (w, h) = (p.width - 2 * x0, p.height - 2 * y0);
    Plane::from_fn(w, h, |x, y| p.at(x0 + x, y0 + y))
}

/// Edge strength: the gradient magnitude, lightly smoothed first so grain
/// does not dominate.
fn edges(p: &Plane) -> Plane {
    let s = p.box_mean(1).box_mean(1);
    let (w, h) = (s.width, s.height);
    Plane::from_fn(w, h, |x, y| {
        let gx = s.at((x + 1).min(w - 1), y) - s.at(x.saturating_sub(1), y);
        let gy = s.at(x, (y + 1).min(h - 1)) - s.at(x, y.saturating_sub(1));
        (gx * gx + gy * gy).sqrt()
    })
}

/// The shift (dx, dy), in pixels, with infrared(x + dx, y + dy) ≈ color(x, y),
/// found from the defects: the infrared's dark marks, weighted by depth, lie
/// over the color image's dark marks. The infrared carries little else of
/// the image, so whole-frame correlation can miss. Planes are logarithms, of
/// the same size; None when there are too few defects.
pub fn estimate_defect_shift(color: &Plane, infrared: &Plane, max_shift: f32) -> Option<(f32, f32)> {
    let (pyramid, reach) = pyramid(color, infrared, max_shift);
    // Per level, the color's detail and the infrared's defects by depth.
    let levels: Vec<(Plane, Plane)> = pyramid
        .iter()
        .map(|(c, i)| {
            let i = high_pass(i);
            let mut sample: Vec<f32> = i.data.iter().step_by(7).map(|v| v.abs()).collect();
            let noise = 1.4826 * quantile(&mut sample, 0.5);
            (high_pass(c), i.map(|v| if v < -DEFECT_SIGMA * noise { -v } else { 0.0 }))
        })
        .collect();
    if levels[0].1.data.iter().filter(|&&w| w > 0.0).count() < MIN_DEFECT_PIXELS {
        return None;
    }
    let marks: Vec<Vec<(i32, i32, f32)>> = levels
        .iter()
        .map(|(_, w)| {
            (0..w.data.len())
                .filter(|&i| w.data[i] > 0.0)
                .map(|i| ((i % w.width) as i32, (i / w.width) as i32, w.data[i]))
                .collect()
        })
        .collect();
    // Mean color detail under the marks: most negative at the shift.
    let darkness = |level: usize, dx: i32, dy: i32| -> f64 {
        let c = &levels[level].0;
        let (mut sum, mut total) = (0.0f64, 0.0f64);
        for &(x, y, w) in &marks[level] {
            let (cx, cy) = (x - dx, y - dy);
            if cx >= 0 && cy >= 0 && (cx as usize) < c.width && (cy as usize) < c.height {
                sum += f64::from(w * c.at(cx as usize, cy as usize));
                total += f64::from(w);
            }
        }
        if total > 0.0 { -sum / total } else { f64::MIN }
    };
    let search = |level: usize, center: (i32, i32), span: i32| {
        let mut best = (center, f64::MIN);
        for dy in -span..=span {
            for dx in -span..=span {
                let shift = (center.0 + dx, center.1 + dy);
                let score = darkness(level, shift.0, shift.1);
                if score > best.1 {
                    best = (shift, score);
                }
            }
        }
        best.0
    };
    let top = levels.len() - 1;
    let mut best = search(top, (0, 0), reach.ceil() as i32 + 1);
    for level in (0..top).rev() {
        best = search(level, (best.0 * 2, best.1 * 2), 2);
    }
    let at = |dx, dy| darkness(0, best.0 + dx, best.1 + dy);
    let center = at(0, 0);
    let fx = parabola_peak(at(-1, 0), center, at(1, 0));
    let fy = parabola_peak(at(0, -1), center, at(0, 1));
    Some((best.0 as f32 + fx, best.1 as f32 + fy))
}

/// The two planes halved in size until the search reach is a few pixels:
/// the levels, full size first, and the reach at the smallest.
fn pyramid(a: &Plane, b: &Plane, max_shift: f32) -> (Vec<(Plane, Plane)>, f32) {
    let mut levels = vec![(a.clone(), b.clone())];
    let mut reach = max_shift.max(1.0);
    while reach > 4.0 {
        let (a, b) = levels.last().expect("one level");
        if a.width < 128 || a.height < 128 {
            break;
        }
        let (w, h) = (a.width / 2, a.height / 2);
        let next = (a.downsample(w, h), b.downsample(w, h));
        levels.push(next);
        reach /= 2.0;
    }
    (levels, reach)
}

/// Detail: the plane less its local mean. Taken per level, after any
/// reduction, so the reduction does not average it away.
fn high_pass(p: &Plane) -> Plane {
    let blur = p.box_mean(HIGH_PASS);
    Plane { width: p.width, height: p.height, data: p.data.iter().zip(&blur.data).map(|(a, b)| a - b).collect() }
}

/// The shift (dx, dy), in pixels, with moving(x + dx, y + dy) ≈ reference(x, y)
/// for two planes of the same size, found up to `max_shift` pixels.
///
/// Normalized cross-correlation of high-passed planes, coarse to fine, then a
/// parabola through the peak for the fraction of a pixel.
pub fn estimate_shift(reference: &Plane, moving: &Plane, max_shift: f32) -> (f32, f32) {
    let (pyramid, reach) = pyramid(reference, moving, max_shift);
    let levels: Vec<(Plane, Plane)> = pyramid.iter().map(|(r, m)| (high_pass(r), high_pass(m))).collect();

    let (r, m) = levels.last().expect("one level");
    let span = reach.ceil() as i32 + 1;
    let mut best = search(r, m, (0, 0), span);
    for (r, m) in levels.iter().rev().skip(1) {
        best = search(r, m, (best.0 * 2, best.1 * 2), 2);
    }

    let (r, m) = &levels[0];
    let at = |dx, dy| ncc(r, m, best.0 + dx, best.1 + dy);
    let center = at(0, 0);
    let fx = parabola_peak(at(-1, 0), center, at(1, 0));
    let fy = parabola_peak(at(0, -1), center, at(0, 1));
    (best.0 as f32 + fx, best.1 as f32 + fy)
}

/// The best integer shift within `span` of `center`.
fn search(r: &Plane, m: &Plane, center: (i32, i32), span: i32) -> (i32, i32) {
    let mut best = (center, f64::MIN);
    for dy in -span..=span {
        for dx in -span..=span {
            let shift = (center.0 + dx, center.1 + dy);
            let score = ncc(r, m, shift.0, shift.1);
            if score > best.1 {
                best = (shift, score);
            }
        }
    }
    best.0
}

/// Offset (-0.5..0.5) of the peak of a parabola through three samples one apart.
fn parabola_peak(minus: f64, zero: f64, plus: f64) -> f32 {
    let curvature = minus - 2.0 * zero + plus;
    if curvature < 0.0 { (0.5 * (minus - plus) / curvature).clamp(-0.5, 0.5) as f32 } else { 0.0 }
}

/// Correlation of reference(x, y) with moving(x + dx, y + dy) over their overlap.
fn ncc(r: &Plane, m: &Plane, dx: i32, dy: i32) -> f64 {
    let (w, h) = (r.width as i32, r.height as i32);
    let (x0, x1) = (0.max(-dx), w.min(w - dx));
    let (y0, y1) = (0.max(-dy), h.min(h - dy));
    if x1 - x0 < 8 || y1 - y0 < 8 {
        return -1.0;
    }
    let area = f64::from((x1 - x0) * (y1 - y0));
    let step = ((area / NCC_SAMPLES).sqrt().ceil() as usize).max(1);
    let (mut sa, mut sb, mut saa, mut sbb, mut sab, mut n) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for y in (y0..y1).step_by(step) {
        for x in (x0..x1).step_by(step) {
            let a = f64::from(r.at(x as usize, y as usize));
            let b = f64::from(m.at((x + dx) as usize, (y + dy) as usize));
            sa += a;
            sb += b;
            saa += a * a;
            sbb += b * b;
            sab += a * b;
            n += 1.0;
        }
    }
    let (va, vb) = (saa - sa * sa / n, sbb - sb * sb / n);
    if va <= 0.0 || vb <= 0.0 {
        return -1.0;
    }
    (sab - sa * sb / n) / (va * vb).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_fractional_shift() {
        // Smoothed random noise: texture without a repeat to lock onto.
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let data = (0..400 * 300)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 40) as f32
            })
            .collect();
        let reference = Plane { width: 400, height: 300, data }.box_mean(2);
        let (sx, sy) = (3.4, -2.3);
        let moving = reference.resample(400, 300, -sx, -sy);
        let (dx, dy) = estimate_shift(&reference, &moving, 20.0);
        assert!((dx - sx).abs() < 0.2 && (dy - sy).abs() < 0.2, "got ({dx}, {dy})");
    }

    #[test]
    fn finds_the_shift_of_sparse_defects() {
        // Textured color with dark specks; infrared flat but for the same
        // specks, offset: whole-frame correlation has little to go on.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 40) as f32 / (1u64 << 24) as f32
        };
        let (w, h) = (600, 400);
        let texture = Plane::from_fn(w, h, |x, y| 1.0 + 0.3 * ((x as f32 / 7.0).sin() * (y as f32 / 11.0).cos()));
        let mut color = Plane { width: w, height: h, data: texture.data.iter().map(|&v| v * (1.0 + 0.05 * next())).collect() };
        let mut infrared = Plane::from_fn(w, h, |_, _| 1.0);
        for v in &mut infrared.data {
            *v *= 1.0 + 0.01 * next();
        }
        let (sx, sy) = (0.6f32, 3.8f32);
        for _ in 0..60 {
            let (cx, cy) = (20.0 + next() * (w as f32 - 40.0), 20.0 + next() * (h as f32 - 40.0));
            for y in 0..h {
                for x in 0..w {
                    let speck = |px: f32, py: f32| (-((x as f32 - px).powi(2) + (y as f32 - py).powi(2)) / 4.0).exp();
                    color.data[y * w + x] *= 1.0 - 0.5 * speck(cx, cy);
                    infrared.data[y * w + x] *= 1.0 - 0.5 * speck(cx + sx, cy + sy);
                }
            }
        }
        let ln = |p: &Plane| p.map(|v| v.ln());
        let (dx, dy) = estimate_defect_shift(&ln(&color), &ln(&infrared), 20.0).expect("defects");
        assert!((dx - sx).abs() < 0.2 && (dy - sy).abs() < 0.2, "got ({dx}, {dy})");
        assert_eq!(estimate_defect_shift(&ln(&texture), &ln(&Plane::from_fn(w, h, |_, _| 1.0)), 20.0), None);
    }
}
