//! Repair of the pixels the infrared marks: division by the transmission,
//! fill from the clean film around each defect, or both.

use rayon::prelude::*;

use crate::ir::Mode;
use crate::ir::plane::{Plane, quantile};

/// The holder blocks the infrared (transmission below HOLDER_TRANSMISSION)
/// and the lamp (colour below HOLDER_COLOUR of the frame's median). It is
/// grown over the infrared's blurred edge: HOLDER_MARGIN colour pixels (the
/// infrared's own blur, ~3.5 px at 3600 dpi) and HOLDER_MARGIN_SCALE per
/// colour pixel per infrared pixel (the enlargement's).
const HOLDER_TRANSMISSION: f32 = 0.3;
const HOLDER_COLOUR: f32 = 0.25;
const HOLDER_MARGIN: usize = 12;
const HOLDER_MARGIN_SCALE: f32 = 1.5;
/// Mean thickness, in pixels per infrared pixel, above which a large mark at
/// the image edge is the holder's shadow.
const HOLDER_THICKNESS: usize = 60;
/// Tile edge: defect pixels are gathered and their surroundings measured per tile.
const TILE: usize = 128;
/// Window radii tried per pixel: `radius`, then doubling.
const SCALES: usize = 6;
/// Fraction of a window that must be clean film for its mean to stand in for a pixel.
const MIN_SUPPORT: f64 = 0.3;
/// The division ramps in over this much transmission below the onset, so
/// pixels at the detection threshold are not stepped up.
const GAIN_RAMP: f32 = 0.05;
const GAMMA_RANGE: (f32, f32) = (0.3, 3.0);
/// The exponent varies over the frame (fingerprints dim colour less than
/// dust): it is fitted per cell of this many colour pixels per infrared
/// pixel, pooled over GAMMA_POOL cells around, and pulled towards the
/// frame's as if by GAMMA_PRIOR more pixels.
const GAMMA_CELL: usize = 64;
const GAMMA_POOL: usize = 2;
const GAMMA_PRIOR: f32 = 50.0;
const GAMMA_MIN_SAMPLES: usize = 200;
const GAMMA_MAX_SAMPLES: usize = 200_000;
/// A defect's colour density relative to its infrared density (colour =
/// clean film x t^k): dust dims both about alike, k near 1. A mark with k
/// clearly below DUST_K.0 is not in the colour image (the infrared LED shows
/// fingerprints and smudges the lamp barely does); one clearly above
/// DUST_K.1 is image detail, dense dye that also absorbs some infrared.
const DUST_K: (f32, f32) = (0.3, 2.5);
/// Largest k solved for.
const K_SEARCH: f32 = 12.0;
/// Error of the clean film level under a defect, as a fraction of the clean
/// film's local spread. It is shared by the defect's pixels, so a defect's
/// summed colour loss is uncertain by this times its summed spread.
const BACKGROUND_ERROR: f32 = 0.5;
/// Defects with less infrared loss than this, in pixels' worth of full
/// blocking, are noise.
const MIN_LOSS: f32 = 0.05;
/// The division brightens a pixel to at most this many local standard
/// deviations above the clean film around it.
const BRIGHTEST: f32 = 1.0;
/// Smart mode: a pixel this many local standard deviations darker than the
/// clean film around it (averaged over the channels) starts to be filled,
/// and is filled completely at DARK_FULL...
const DARK_START: f32 = 1.5;
const DARK_FULL: f32 = 3.0;
/// ...where the infrared within the blur's reach falls below CLEAR_START,
/// fully below CLEAR_FULL. Fainter marks (fingerprints, smudges) are only
/// divided.
const CLEAR_START: f32 = 0.9;
const CLEAR_FULL: f32 = 0.75;
/// A small defect barely dims the blurred infrared: under any infrared mark,
/// a pixel this much darker in any channel is filled too.
const VERY_DARK_START: f32 = 3.5;
const VERY_DARK_FULL: f32 = 5.0;
/// Fill of pixels next to a filled one, for the defect's soft edge.
const EDGE_FILL: f32 = 0.7;
/// Rings of eight directions searched for clean film to take grain from.
const GRAIN_SEARCH: usize = 8;
/// Least blur of an enlarged infrared, per colour pixel per infrared pixel.
const UPSCALE_BLUR: f32 = 0.5;
/// Blur estimate: defects with this much infrared loss (pixels' worth of
/// full blocking) and at most BLUR_EXTENT pixels across, the largest
/// BLUR_MAX_DEFECTS of them; the Gaussian sigmas tried.
const BLUR_LOSS: (f32, f32) = (3.0, 200.0);
const BLUR_EXTENT: usize = 48;
const BLUR_MIN_DEFECTS: usize = 5;
const BLUR_MAX_DEFECTS: usize = 150;
const BLUR_SIGMAS: [f32; 15] = [0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 4.5, 5.0, 6.0, 7.0, 8.0, 10.0];

pub struct Params {
    pub mode: Mode,
    /// Transmission below which a pixel is a defect.
    pub onset: f32,
    /// Marks below this transmission are dust whatever their colour loss.
    pub opaque: f32,
    pub max_gain: f32,
    /// Defect mask growth, in image pixels: covers the defect's soft edge and
    /// any residual misregistration.
    pub dilate: usize,
    /// Smallest window radius for the clean film around a pixel.
    pub radius: usize,
    /// Larger defects are left alone.
    pub max_area: usize,
    /// Defects touching the image edge larger than this, and thicker than
    /// HOLDER_THICKNESS, are the holder, not dust.
    pub border_area: usize,
}

#[derive(Debug, Default)]
pub struct Stats {
    pub defects: usize,
    pub skipped: usize,
    pub infrared_only: usize,
    pub image_detail: usize,
    pub repaired: usize,
    pub filled: usize,
    pub gamma: [f32; 3],
    pub blur: f32,
}

/// Clean film around one pixel to repair.
struct Local {
    index: usize,
    mean: [f32; 3],
    sd: [f32; 3],
    /// Some clean film was within reach.
    measured: bool,
}

/// What an infrared mark is, from its colour loss relative to its infrared loss.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Dust,
    InfraredOnly,
    ImageDetail,
}

pub fn repair(rgb: &mut [u16], width: usize, height: usize, t: &Plane, dead: &[bool], p: &Params) -> Stats {
    let n = width * height;
    // Off the film: neither defect nor clean film to fill from.
    let holder = holder(rgb, t, dead, width, height, p);
    let dead: Vec<bool> = (0..n).into_par_iter().map(|i| dead[i] || holder[i]).collect();
    let dead = &dead[..];
    let core: Vec<bool> = (0..n).into_par_iter().map(|i| !dead[i] && t.data[i] < p.onset).collect();
    let mask = dilate(&core, width, height, p.dilate);
    let (label, areas) = components(&mask, width, height);
    let keep: Vec<bool> = areas
        .iter()
        .map(|c| {
            // At the edge, a large thick mark is the holder's shadow; a
            // scratch running off the frame is thin.
            let holder = c.border && c.area > p.border_area && c.area > HOLDER_THICKNESS * p.dilate * c.extent;
            c.area <= p.max_area && !holder
        })
        .collect();

    let tiles_x = width.div_ceil(TILE);
    let tiles = tiles_x * height.div_ceil(TILE);
    let source: &[u16] = rgb;
    let locals: Vec<Local> = (0..tiles)
        .into_par_iter()
        .flat_map_iter(|tile| {
            let (x0, y0) = ((tile % tiles_x) * TILE, (tile / tiles_x) * TILE);
            let (x1, y1) = ((x0 + TILE).min(width), (y0 + TILE).min(height));
            let pixels: Vec<usize> = (y0..y1)
                .flat_map(|y| (x0..x1).map(move |x| y * width + x))
                .filter(|&i| label[i] != 0 && keep[label[i] as usize - 1])
                .collect();
            if pixels.is_empty() {
                return Vec::new();
            }
            measure_tile(&pixels, (x0, y0, x1, y1), source, &mask, dead, width, height, p.radius)
        })
        .collect();

    let verdicts = classify(&locals, &label, areas.len(), source, t, p);
    let count = |want: Verdict| verdicts.iter().zip(&keep).filter(|&(&v, &k)| k && v == want).count();
    let locals: Vec<Local> = locals.into_iter().filter(|l| verdicts[label[l.index] as usize - 1] == Verdict::Dust).collect();
    let mut stats = Stats {
        defects: count(Verdict::Dust),
        skipped: keep.iter().filter(|&&k| !k).count(),
        infrared_only: count(Verdict::InfraredOnly),
        image_detail: count(Verdict::ImageDetail),
        repaired: locals.len(),
        ..Default::default()
    };

    // Enlarging a lower-resolution infrared blurs it by about half its scale
    // at least, which holds when there are too few specks to measure.
    stats.blur = estimate_blur(&locals, &label, source, t, width, height).max(UPSCALE_BLUR * p.dilate as f32);
    let field = (p.mode != Mode::Fill).then(|| GammaField::fit(&locals, source, t, width, height, p));
    let gamma_at = |i: usize| field.as_ref().map_or([1.0; 3], |f| f.at(i % width, i / width));
    let step = (locals.len() / GAMMA_MAX_SAMPLES).max(1);
    stats.gamma = [0, 1, 2].map(|c| {
        let mut g: Vec<f32> = locals.iter().step_by(step).map(|l| gamma_at(l.index)[c]).collect();
        if g.is_empty() { 1.0 } else { quantile(&mut g, 0.5) }
    });

    // Smart mode fills where the colour itself is dark under a clear
    // infrared mark; the infrared is often blurrier than the colour, so it
    // gives where, the colour gives the defect's exact shape. Around a filled
    // defect, within the infrared's blur, the infrared loss is blur, not
    // defect, and nothing is divided.
    let halo_reach = (2.0 * stats.blur).ceil() as usize;
    let (fill, halo) = if p.mode == Mode::Smart {
        let core: Vec<f32> = locals
            .par_iter()
            .map(|l| {
                if !l.measured {
                    return 0.0;
                }
                let i = l.index;
                let z = [0, 1, 2].map(|c| (l.mean[c] - f32::from(source[3 * i + c])) / spread(l, c));
                let dark = z.iter().sum::<f32>() / 3.0;
                // Scratches can take out one dye layer more than the others.
                let darkest = z.iter().copied().fold(f32::MIN, f32::max);
                let clear = neighbourhood_min(t, i % width, i / width, halo_reach.max(p.dilate));
                (ramp(dark, DARK_START, DARK_FULL) * ramp(-clear, -CLEAR_START, -CLEAR_FULL))
                    .max(ramp(darkest, VERY_DARK_START, VERY_DARK_FULL))
            })
            .collect();
        let mut at = vec![u32::MAX; n];
        for (k, l) in locals.iter().enumerate() {
            at[l.index] = k as u32;
        }
        // One pixel more, for the defect's soft edge.
        let fill: Vec<f32> = locals
            .par_iter()
            .enumerate()
            .map(|(k, l)| {
                let (x, y) = (l.index % width, l.index / width);
                let mut edge = 0f32;
                for yy in y.saturating_sub(1)..(y + 2).min(height) {
                    for xx in x.saturating_sub(1)..(x + 2).min(width) {
                        if let Some(&c) = core.get(at[yy * width + xx] as usize) {
                            edge = edge.max(c);
                        }
                    }
                }
                core[k].max(EDGE_FILL * edge)
            })
            .collect();
        let mut filled = vec![false; n];
        for (l, &f) in locals.iter().zip(&fill) {
            filled[l.index] = f > 0.5;
        }
        let halo = dilate(&filled, width, height, halo_reach);
        (fill, halo)
    } else {
        (vec![if p.mode == Mode::Fill { 1.0 } else { 0.0 }; locals.len()], vec![false; n])
    };

    let mask_ref = &mask;
    let writes: Vec<(usize, [u16; 3], bool)> = locals
        .par_iter()
        .zip(&fill)
        .map(|(l, &alpha)| {
            let i = l.index;
            let tv = t.data[i];
            let v = [0, 1, 2].map(|c| f32::from(source[3 * i + c]));
            let gamma = gamma_at(i);
            let att = if halo[i] {
                v
            } else {
                [0, 1, 2].map(|c| {
                    let g = gain(tv, p.onset, gamma[c], p.max_gain);
                    (v[c] * g).min(v[c].max(l.mean[c] + BRIGHTEST * l.sd[c]))
                })
            };
            let alpha = if l.measured { alpha } else { 0.0 };
            let patch = if alpha > 0.0 {
                // An even step keeps the sensor's odd and even columns apart.
                let grain = grain(source, mask_ref, dead, width, height, i, label[i], halo_reach.max(3).next_multiple_of(2));
                [0, 1, 2].map(|c| (l.mean[c] + grain[c]).max(0.0))
            } else {
                l.mean
            };
            let out = [0, 1, 2].map(|c| (att[c] * (1.0 - alpha) + patch[c] * alpha).round().clamp(0.0, 65535.0) as u16);
            (i, out, alpha > 0.5)
        })
        .collect();
    for (i, out, filled) in writes {
        rgb[3 * i..3 * i + 3].copy_from_slice(&out);
        stats.filled += usize::from(filled);
    }
    stats
}

/// The film holder: regions joined to the image edge that block both the
/// infrared and the lamp, grown by the infrared's blur. Marks that run into
/// it are kept apart from it.
fn holder(rgb: &[u16], t: &Plane, dead: &[bool], width: usize, height: usize, p: &Params) -> Vec<bool> {
    let n = width * height;
    let luminance = |i: usize| (0..3).map(|c| f32::from(rgb[3 * i + c])).sum::<f32>() / 3.0;
    let mut sample: Vec<f32> = (0..n).step_by(97).filter(|&i| !dead[i]).map(luminance).collect();
    if sample.is_empty() {
        return dead.to_vec();
    }
    let film = quantile(&mut sample, 0.5);
    let opaque: Vec<bool> = (0..n)
        .into_par_iter()
        .map(|i| dead[i] || (t.data[i] < HOLDER_TRANSMISSION && luminance(i) < HOLDER_COLOUR * film))
        .collect();
    let (label, parts) = components(&opaque, width, height);
    let edge: Vec<bool> = parts.iter().map(|c| c.border && c.area > p.border_area).collect();
    let holder: Vec<bool> = label.par_iter().map(|&l| l != 0 && edge[l as usize - 1]).collect();
    dilate(&holder, width, height, HOLDER_MARGIN + (HOLDER_MARGIN_SCALE * p.dilate as f32).ceil() as usize)
}

/// 0 at `start`, 1 at `full`, linear between.
fn ramp(v: f32, start: f32, full: f32) -> f32 {
    ((v - start) / (full - start)).clamp(0.0, 1.0)
}

/// Spread of the clean film around a pixel, at least 1% of its level.
fn spread(l: &Local, c: usize) -> f32 {
    l.sd[c].max(0.01 * l.mean[c]).max(1.0)
}

/// Grain for a filled pixel: the detail (less its mean within `step`) of the
/// nearest clean film in one of eight directions, `step` pixels apart, so a
/// fill has the film's grain rather than a flat level. Directions are tried
/// in the same order across a defect, so its fill is one coherent patch.
#[allow(clippy::too_many_arguments)]
fn grain(rgb: &[u16], mask: &[bool], dead: &[bool], width: usize, height: usize, i: usize, defect: u32, step: usize) -> [f32; 3] {
    const DIRECTIONS: [(i64, i64); 8] = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)];
    let (x, y) = ((i % width) as i64, (i / width) as i64);
    // The first direction tried is the defect's own, so defects side by
    // side do not all take grain from the same side.
    let first = (u64::from(defect).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 61) as usize;
    let r = step as i64;
    let clean = |x: i64, y: i64| {
        x >= r && y >= r && x + r < width as i64 && y + r < height as i64 && {
            let j = y as usize * width + x as usize;
            !mask[j] && !dead[j]
        }
    };
    for k in 1..=GRAIN_SEARCH {
        for d in 0..8 {
            let (dx, dy) = DIRECTIONS[(first + d) % 8];
            let (sx, sy) = (x + dx * (k * step) as i64, y + dy * (k * step) as i64);
            if !clean(sx, sy) {
                continue;
            }
            let j = sy as usize * width + sx as usize;
            // Its level from the clean film around it only.
            let (mut sum, mut count) = ([0f32; 3], 0f32);
            for yy in sy - r..=sy + r {
                for xx in sx - r..=sx + r {
                    let q = yy as usize * width + xx as usize;
                    if !mask[q] && !dead[q] {
                        for (c, s) in sum.iter_mut().enumerate() {
                            *s += f32::from(rgb[3 * q + c]);
                        }
                        count += 1.0;
                    }
                }
            }
            return [0, 1, 2].map(|c| f32::from(rgb[3 * j + c]) - sum[c] / count);
        }
    }
    [0.0; 3]
}

/// How much blurrier the infrared is than the colour, as the standard
/// deviation of a Gaussian in colour pixels: the blur of each compact
/// defect's colour loss that best matches its infrared loss, the median over
/// the defects. 0 with too few of them.
fn estimate_blur(locals: &[Local], label: &[u32], rgb: &[u16], t: &Plane, width: usize, height: usize) -> f32 {
    // Bounding box and infrared loss per mark.
    let mut marks: std::collections::HashMap<u32, (usize, usize, usize, usize, f32)> = Default::default();
    for l in locals {
        let (x, y) = (l.index % width, l.index / width);
        let e = marks.entry(label[l.index]).or_insert((x, y, x, y, 0.0));
        *e = (e.0.min(x), e.1.min(y), e.2.max(x), e.3.max(y), e.4 + (1.0 - t.data[l.index]).max(0.0));
    }
    let mut chosen: Vec<_> = marks
        .into_values()
        .filter(|&(x0, y0, x1, y1, loss)| (BLUR_LOSS.0..BLUR_LOSS.1).contains(&loss) && x1 - x0 < BLUR_EXTENT && y1 - y0 < BLUR_EXTENT)
        .collect();
    if chosen.len() < BLUR_MIN_DEFECTS {
        return 0.0;
    }
    chosen.sort_by(|a, b| b.4.total_cmp(&a.4));
    chosen.truncate(BLUR_MAX_DEFECTS);
    let margin = (3.0 * BLUR_SIGMAS[BLUR_SIGMAS.len() - 1]).ceil() as usize;
    let mut best: Vec<f32> = chosen
        .par_iter()
        .filter_map(|&(x0, y0, x1, y1, _)| {
            let (px0, py0) = (x0.checked_sub(margin)?, y0.checked_sub(margin)?);
            let (px1, py1) = (x1 + margin + 1, y1 + margin + 1);
            if px1 > width || py1 > height {
                return None;
            }
            let (w, h) = (px1 - px0, py1 - py0);
            let lum = |x: usize, y: usize| {
                let i = (py0 + y) * width + px0 + x;
                (0..3).map(|c| f32::from(rgb[3 * i + c])).sum::<f32>() / 3.0
            };
            let ir = |x: usize, y: usize| t.at(px0 + x, py0 + y);
            // Levels of the patch's border.
            let border: Vec<(usize, usize)> = (0..w)
                .flat_map(|x| [(x, 0), (x, h - 1)])
                .chain((1..h - 1).flat_map(|y| [(0, y), (w - 1, y)]))
                .collect();
            let level = |f: &dyn Fn(usize, usize) -> f32| {
                let mut v: Vec<f32> = border.iter().map(|&(x, y)| f(x, y)).collect();
                quantile(&mut v, 0.5).max(1e-6)
            };
            let (lum_level, ir_level) = (level(&lum), level(&ir));
            let colour_loss = Plane::from_fn(w, h, |x, y| 1.0 - lum(x, y) / lum_level);
            let ir_loss = Plane::from_fn(w, h, |x, y| 1.0 - ir(x, y) / ir_level);
            let energy: f32 = ir_loss.data.iter().map(|v| v * v).sum();
            let residual = |sigma: f32| {
                let b = gaussian(&colour_loss, sigma);
                let bb: f32 = b.data.iter().map(|v| v * v).sum();
                let bi: f32 = b.data.iter().zip(&ir_loss.data).map(|(a, b)| a * b).sum();
                let s = bi / bb.max(1e-9);
                b.data.iter().zip(&ir_loss.data).map(|(a, b)| (b - s * a).powi(2)).sum::<f32>() / energy.max(1e-9)
            };
            BLUR_SIGMAS.iter().map(|&s| (s, residual(s))).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(s, _)| s)
        })
        .collect();
    if best.len() < BLUR_MIN_DEFECTS { 0.0 } else { quantile(&mut best, 0.5) }
}

/// Separable Gaussian blur, edges clamped.
fn gaussian(p: &Plane, sigma: f32) -> Plane {
    if sigma <= 0.0 {
        return p.clone();
    }
    let r = (3.0 * sigma).ceil() as i64;
    let kernel: Vec<f32> = (-r..=r).map(|k| (-(k * k) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let total: f32 = kernel.iter().sum();
    let (w, h) = (p.width as i64, p.height as i64);
    let pass = |src: &Plane, horizontal: bool| {
        Plane::from_fn(p.width, p.height, |x, y| {
            let mut sum = 0f32;
            for (k, weight) in kernel.iter().enumerate() {
                let o = k as i64 - r;
                let (sx, sy) = if horizontal { ((x as i64 + o).clamp(0, w - 1), y as i64) } else { (x as i64, (y as i64 + o).clamp(0, h - 1)) };
                sum += weight * src.at(sx as usize, sy as usize);
            }
            sum / total
        })
    };
    pass(&pass(p, true), false)
}

/// Division of a colour value by the transmission: 1 at and above the onset,
/// ramping to 1/t^gamma (at most `max`) below it.
fn gain(t: f32, onset: f32, gamma: f32, max: f32) -> f32 {
    if t >= onset {
        return 1.0;
    }
    let full = t.max(1e-3).powf(-gamma).min(max);
    1.0 + (full - 1.0) * ((onset - t) / GAIN_RAMP).min(1.0)
}

/// Per infrared mark, the exponent k for which colour = clean film x t^k,
/// solved from the colour loss summed over the mark. Sums are unchanged by
/// blur, so the colour and infrared passes need not be equally sharp. A mark
/// is left alone only when k is clearly outside the range of dust; one that
/// blocks the infrared is dust whatever its colour loss.
fn classify(locals: &[Local], label: &[u32], count: usize, rgb: &[u16], t: &Plane, p: &Params) -> Vec<Verdict> {
    #[derive(Clone)]
    struct Mark {
        /// Transmission of its measured pixels, at most 1.
        t: Vec<f32>,
        /// Colour loss (1 - colour / clean film) and clean film spread
        /// relative to its level, summed over the channels and pixels.
        colour: f32,
        spread: f32,
        min_t: f32,
    }
    let mut marks = vec![Mark { t: Vec::new(), colour: 0.0, spread: 0.0, min_t: 1.0 }; count];
    for l in locals {
        let m = &mut marks[label[l.index] as usize - 1];
        let tv = t.data[l.index];
        m.min_t = m.min_t.min(tv);
        if !l.measured || l.mean.iter().any(|&m| m <= 0.0) {
            continue;
        }
        m.t.push(tv.clamp(1e-3, 1.0));
        for c in 0..3 {
            m.colour += (1.0 - f32::from(rgb[3 * l.index + c]) / l.mean[c]) / 3.0;
            m.spread += l.sd[c] / l.mean[c] / 3.0;
        }
    }
    marks
        .par_iter()
        .map(|m| {
            if m.min_t < p.opaque {
                return Verdict::Dust;
            }
            let infrared: f32 = m.t.iter().map(|t| 1.0 - t).sum();
            if infrared < MIN_LOSS {
                return Verdict::InfraredOnly;
            }
            let loss = |k: f32| m.t.iter().map(|t| 1.0 - t.powf(k)).sum::<f32>();
            let (mut lo, mut hi) = (0.0f32, K_SEARCH);
            for _ in 0..24 {
                let mid = 0.5 * (lo + hi);
                if loss(mid) < m.colour { lo = mid } else { hi = mid }
            }
            let k = 0.5 * (lo + hi);
            // Change of the loss per unit k, at k = 1 so the spread does not
            // favour any estimate.
            let slope = m.t.iter().map(|t| -t * t.ln()).sum::<f32>().max(1e-6);
            let spread = BACKGROUND_ERROR * m.spread / slope;
            if k + 2.0 * spread < DUST_K.0 {
                Verdict::InfraredOnly
            } else if k - 2.0 * spread > DUST_K.1 {
                Verdict::ImageDetail
            } else {
                Verdict::Dust
            }
        })
        .collect()
}

/// Per channel, the exponent relating the colour loss to the infrared loss
/// (colour = clean film x t^gamma), over the frame.
struct GammaField {
    cell: usize,
    planes: [Plane; 3],
}

impl GammaField {
    /// The median of ln(v / clean) / ln(t) over the partly transmitting
    /// pixels of the dust, away from opaque ones, per cell pooled with its
    /// neighbours, pulled towards the frame's median.
    fn fit(locals: &[Local], rgb: &[u16], t: &Plane, width: usize, height: usize, p: &Params) -> Self {
        let cell = GAMMA_CELL * p.dilate;
        let (cols, rows) = (width.div_ceil(cell), height.div_ceil(cell));
        let samples: Vec<(usize, [f32; 3])> = locals
            .par_iter()
            .filter_map(|l| {
                let tv = t.data[l.index];
                let (x, y) = (l.index % width, l.index / width);
                if !l.measured || tv < 0.5 || tv > p.onset - GAIN_RAMP || neighbourhood_min(t, x, y, p.dilate) < 0.5 {
                    return None;
                }
                let lt = tv.ln();
                let ratio = [0, 1, 2].map(|c| {
                    let a = f32::from(rgb[3 * l.index + c]) / l.mean[c].max(1.0);
                    (a.clamp(1e-3, 1.5)).ln() / lt
                });
                Some(((y / cell) * cols + x / cell, ratio))
            })
            .collect();
        let frame = [0, 1, 2].map(|c| {
            let mut r: Vec<f32> = samples.iter().map(|s| s.1[c]).collect();
            if r.len() < GAMMA_MIN_SAMPLES { 1.0 } else { quantile(&mut r, 0.5).clamp(GAMMA_RANGE.0, GAMMA_RANGE.1) }
        });
        let mut cells = vec![Vec::new(); cols * rows];
        for &(k, ratio) in &samples {
            cells[k].push(ratio);
        }
        let fitted: Vec<[f32; 3]> = (0..cols * rows)
            .into_par_iter()
            .map(|k| {
                let (cx, cy) = (k % cols, k / cols);
                let near: Vec<&[f32; 3]> = (cy.saturating_sub(GAMMA_POOL)..(cy + GAMMA_POOL + 1).min(rows))
                    .flat_map(|y| (cx.saturating_sub(GAMMA_POOL)..(cx + GAMMA_POOL + 1).min(cols)).map(move |x| y * cols + x))
                    .flat_map(|j| &cells[j])
                    .collect();
                let n = near.len() as f32;
                [0, 1, 2].map(|c| {
                    if near.is_empty() {
                        return frame[c];
                    }
                    let mut r: Vec<f32> = near.iter().map(|s| s[c]).collect();
                    let local = quantile(&mut r, 0.5);
                    ((local * n + frame[c] * GAMMA_PRIOR) / (n + GAMMA_PRIOR)).clamp(GAMMA_RANGE.0, GAMMA_RANGE.1)
                })
            })
            .collect();
        let planes = [0, 1, 2].map(|c| Plane { width: cols, height: rows, data: fitted.iter().map(|g| g[c]).collect() });
        Self { cell, planes }
    }

    fn at(&self, x: usize, y: usize) -> [f32; 3] {
        let (fx, fy) = ((x as f32 + 0.5) / self.cell as f32 - 0.5, (y as f32 + 0.5) / self.cell as f32 - 0.5);
        [0, 1, 2].map(|c| self.planes[c].sample(fx, fy))
    }
}

/// Clean-film mean and spread around each pixel: the smallest window (radius
/// `radius`, doubling) that is at least MIN_SUPPORT clean film. Clean film is
/// outside the defect mask and on film.
#[allow(clippy::too_many_arguments)]
fn measure_tile(
    pixels: &[usize],
    (x0, y0, x1, y1): (usize, usize, usize, usize),
    rgb: &[u16],
    mask: &[bool],
    dead: &[bool],
    width: usize,
    height: usize,
    radius: usize,
) -> Vec<Local> {
    let mut pending = pixels.to_vec();
    let mut out = Vec::with_capacity(pixels.len());
    for k in 0..SCALES {
        let r = radius << k;
        let (cx0, cy0) = (x0.saturating_sub(r), y0.saturating_sub(r));
        let (cx1, cy1) = ((x1 + r).min(width), (y1 + r).min(height));
        let (cw, ch) = (cx1 - cx0, cy1 - cy0);
        // Summed-area table of [count, sum r/g/b, sum of squares r/g/b].
        let stride = cw + 1;
        let mut sat = vec![[0f64; 7]; stride * (ch + 1)];
        for y in 0..ch {
            let mut row = [0f64; 7];
            for x in 0..cw {
                let i = (cy0 + y) * width + cx0 + x;
                if !mask[i] && !dead[i] {
                    row[0] += 1.0;
                    for c in 0..3 {
                        let v = f64::from(rgb[3 * i + c]);
                        row[1 + c] += v;
                        row[4 + c] += v * v;
                    }
                }
                let above = sat[y * stride + x + 1];
                sat[(y + 1) * stride + x + 1] = std::array::from_fn(|j| above[j] + row[j]);
            }
        }
        let last = k + 1 == SCALES;
        pending.retain(|&i| {
            let (x, y) = (i % width - cx0, i / width - cy0);
            let (ax, ay) = (x.saturating_sub(r), y.saturating_sub(r));
            let (bx, by) = ((x + r + 1).min(cw), (y + r + 1).min(ch));
            let at = |x: usize, y: usize| sat[y * stride + x];
            let (a, b, c, d) = (at(bx, by), at(ax, by), at(bx, ay), at(ax, ay));
            let s: [f64; 7] = std::array::from_fn(|j| a[j] - b[j] - c[j] + d[j]);
            let area = ((bx - ax) * (by - ay)) as f64;
            if s[0] >= MIN_SUPPORT * area || (last && s[0] > 0.0) {
                let mean = [0, 1, 2].map(|c| s[1 + c] / s[0]);
                let sd = [0, 1, 2].map(|c| (s[4 + c] / s[0] - mean[c] * mean[c]).max(0.0).sqrt() as f32);
                out.push(Local { index: i, mean: mean.map(|m| m as f32), sd, measured: true });
                false
            } else {
                true
            }
        });
        if pending.is_empty() {
            break;
        }
    }
    // No clean film within reach: left as scanned.
    out.extend(pending.into_iter().map(|i| {
        let v = [0, 1, 2].map(|c| f32::from(rgb[3 * i + c]));
        Local { index: i, mean: v, sd: [0.0; 3], measured: false }
    }));
    out
}

fn neighbourhood_min(t: &Plane, x: usize, y: usize, r: usize) -> f32 {
    let mut m = f32::MAX;
    for yy in y.saturating_sub(r)..(y + r + 1).min(t.height) {
        for xx in x.saturating_sub(r)..(x + r + 1).min(t.width) {
            m = m.min(t.at(xx, yy));
        }
    }
    m
}

/// `mask` grown by `r` pixels (a (2r+1)^2 square).
fn dilate(mask: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    if r == 0 {
        return mask.to_vec();
    }
    let mut rows = vec![false; w * h];
    rows.par_chunks_mut(w).zip(mask.par_chunks(w)).for_each(|(out, src)| {
        let mut prefix = vec![0u32; w + 1];
        for x in 0..w {
            prefix[x + 1] = prefix[x] + u32::from(src[x]);
        }
        for (x, o) in out.iter_mut().enumerate() {
            *o = prefix[(x + r + 1).min(w)] > prefix[x.saturating_sub(r)];
        }
    });
    let mut out = vec![false; w * h];
    let mut count = vec![0u32; w];
    let (mut lo, mut hi) = (0, 0);
    for y in 0..h {
        let (a, b) = (y.saturating_sub(r), (y + r + 1).min(h));
        while hi < b {
            count.iter_mut().zip(&rows[hi * w..(hi + 1) * w]).for_each(|(c, &v)| *c += u32::from(v));
            hi += 1;
        }
        while lo < a {
            count.iter_mut().zip(&rows[lo * w..(lo + 1) * w]).for_each(|(c, &v)| *c -= u32::from(v));
            lo += 1;
        }
        out[y * w..(y + 1) * w].iter_mut().zip(&count).for_each(|(o, &c)| *o = c > 0);
    }
    out
}

/// A connected part of the defect mask.
struct Component {
    area: usize,
    /// Touches the image edge.
    border: bool,
    /// Longest side of its bounding box.
    extent: usize,
}

/// 8-connected components of `mask`: a label per pixel (0 = none, else
/// component index + 1) and the components.
fn components(mask: &[bool], w: usize, h: usize) -> (Vec<u32>, Vec<Component>) {
    let mut label = vec![0u32; w * h];
    let mut comps = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if !mask[start] || label[start] != 0 {
            continue;
        }
        let id = comps.len() as u32 + 1;
        let (mut area, mut border) = (0usize, false);
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
        label[start] = id;
        stack.push(start);
        while let Some(i) = stack.pop() {
            area += 1;
            let (x, y) = (i % w, i / w);
            border |= x == 0 || y == 0 || x + 1 == w || y + 1 == h;
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            for ny in y.saturating_sub(1)..(y + 2).min(h) {
                for nx in x.saturating_sub(1)..(x + 2).min(w) {
                    let j = ny * w + nx;
                    if mask[j] && label[j] == 0 {
                        label[j] = id;
                        stack.push(j);
                    }
                }
            }
        }
        comps.push(Component { area, border, extent: (x1 - x0).max(y1 - y0) + 1 });
    }
    (label, comps)
}
