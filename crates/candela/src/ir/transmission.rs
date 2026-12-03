//! Infrared transmission: the fraction of the clean film's infrared each
//! pixel passes. 1 on clean film, towards 0 where dust or a scratch blocks it.

use rayon::prelude::*;

use crate::ir::plane::{Plane, quantile};

/// Pixels sampled for the frame's statistics.
const STAT_SAMPLES: usize = 1_000_000;
/// A block whose clean level is below this fraction of the film's has no film
/// under it (the holder) and is never repaired.
const DEAD_LEVEL: f32 = 0.25;
/// Crosstalk exponents summing past this mean the image itself blocks
/// infrared (silver black-and-white film, Kodachrome): no repair.
const DEGENERATE_CROSSTALK: f32 = 0.5;
/// Crosstalk below this is noise; the transmission is left as measured.
const MIN_CROSSTALK: f32 = 0.02;

pub struct Transmission {
    pub t: Plane,
    /// 1 where there is no film (the holder), 0 elsewhere.
    pub dead: Plane,
    /// Standard deviation of the transmission on clean film.
    pub noise: f32,
    /// Per colour channel: the exponent of the image's dye density that the
    /// infrared also carries, divided out of `t`.
    pub crosstalk: [f32; 3],
    pub degenerate: bool,
}

/// Transmission of `ir` (any size), with `rgb` the colour image reduced to the
/// same size and registered to it.
pub fn measure(ir: &Plane, rgb: &[Plane; 3]) -> Transmission {
    let (w, h) = (ir.width, ir.height);
    let block = (w.min(h) / 48).max(8);
    let (mut t, live) = relative_to_clean(ir, block, None);
    let gw = w.div_ceil(block);
    let dead = Plane::from_fn(w, h, |x, y| if live[(y / block) * gw + x / block] { 0.0 } else { 1.0 });
    let noise = normalize(&mut t, &dead);

    // Crosstalk: dyes absorb a little infrared, so the infrared carries a faint
    // copy of the image. Its exponents come from ln t against each channel's
    // local log density over clean film; the whole copy is then divided out of
    // the infrared, whose clean level is measured again. The density is taken
    // with the defects divided out of the colour (v / t), so dust in the
    // colour is not read as image.
    let density: Vec<Plane> = rgb
        .iter()
        .map(|p| Plane::from_fn(w, h, |x, y| p.at(x, y).max(1.0).ln() - t.at(x, y).clamp(0.05, 1.0).ln()))
        .collect();
    let detail: Vec<Plane> = density
        .iter()
        .map(|log| {
            let mean = log.box_mean(block);
            Plane { width: w, height: h, data: log.data.iter().zip(&mean.data).map(|(a, b)| a - b).collect() }
        })
        .collect();
    let crosstalk = fit_crosstalk(&t, &dead, &detail);
    let sum: f32 = crosstalk.iter().sum();
    let degenerate = sum > DEGENERATE_CROSSTALK;
    let noise = if !degenerate && sum >= MIN_CROSSTALK {
        let unmixed = Plane::from_fn(w, h, |x, y| {
            let i = y * w + x;
            let ghost: f32 = (0..3).map(|c| crosstalk[c] * density[c].data[i]).sum();
            ir.data[i] * (-ghost).exp()
        });
        t = relative_to_clean(&unmixed, block, Some(&live)).0;
        normalize(&mut t, &dead)
    } else {
        noise
    };
    Transmission { t, dead, noise, crosstalk, degenerate }
}

/// `ir` over its clean-film level, and per block of `block` px whether there
/// is film under it (`live`, measured here unless given).
fn relative_to_clean(ir: &Plane, block: usize, live: Option<&[bool]>) -> (Plane, Vec<bool>) {
    let (w, h) = (ir.width, ir.height);
    let (gw, gh) = (w.div_ceil(block), h.div_ceil(block));
    // Clean level per block: a high quantile, since defects only lower infrared.
    let levels: Vec<f32> = (0..gw * gh)
        .into_par_iter()
        .map(|i| {
            let (bx, by) = (i % gw, i / gw);
            let mut v: Vec<f32> = (by * block..((by + 1) * block).min(h))
                .flat_map(|y| ir.data[y * w + bx * block..y * w + ((bx + 1) * block).min(w)].iter().copied())
                .collect();
            quantile(&mut v, 0.9)
        })
        .collect();
    let film = quantile(&mut levels.clone(), 0.75);
    let live = live.map_or_else(|| levels.iter().map(|&l| l > DEAD_LEVEL * film).collect(), <[bool]>::to_vec);
    // 3x3 median of live blocks, so a block covered by a large defect takes
    // its neighbours' level.
    let grid = Plane::from_fn(gw, gh, |bx, by| {
        let mut v = Vec::with_capacity(9);
        for y in by.saturating_sub(1)..(by + 2).min(gh) {
            for x in bx.saturating_sub(1)..(bx + 2).min(gw) {
                if live[y * gw + x] {
                    v.push(levels[y * gw + x]);
                }
            }
        }
        if v.is_empty() { film } else { quantile(&mut v, 0.5) }
    });
    let inv = 1.0 / block as f32;
    let t = Plane::from_fn(w, h, |x, y| {
        let clean = grid.sample((x as f32 + 0.5) * inv - 0.5, (y as f32 + 0.5) * inv - 0.5);
        ir.at(x, y) / clean.max(1.0)
    });
    (t, live)
}

/// Scales `t` so clean film is at 1 (its median over live pixels) and returns
/// the clean film's standard deviation (from the median absolute deviation).
fn normalize(t: &mut Plane, dead: &Plane) -> f32 {
    let mut sample = live_sample(t, dead);
    if sample.is_empty() {
        return 0.0;
    }
    let median = quantile(&mut sample, 0.5).max(1e-6);
    t.data.par_iter_mut().for_each(|v| *v /= median);
    let mut dev: Vec<f32> = sample.iter().map(|v| (v / median - 1.0).abs()).collect();
    1.4826 * quantile(&mut dev, 0.5)
}

fn live_sample(t: &Plane, dead: &Plane) -> Vec<f32> {
    let step = (t.data.len() / STAT_SAMPLES).max(1);
    (0..t.data.len()).step_by(step).filter(|&i| dead.data[i] == 0.0).map(|i| t.data[i]).collect()
}

/// Least squares of ln t on the channels' log-density detail, exponents
/// constrained to >= 0 (dye can only absorb), over live pixels above the
/// lowest 5% of t (which holds the defects).
fn fit_crosstalk(t: &Plane, dead: &Plane, detail: &[Plane]) -> [f32; 3] {
    let mut sample = live_sample(t, dead);
    if sample.len() < 100 {
        return [0.0; 3];
    }
    let floor = quantile(&mut sample, 0.05);
    let step = (t.data.len() / STAT_SAMPLES).max(1);
    let mut ata = [[0.0f64; 3]; 3];
    let mut atb = [0.0f64; 3];
    for i in (0..t.data.len()).step_by(step) {
        if dead.data[i] != 0.0 || t.data[i] <= floor {
            continue;
        }
        let y = f64::from(t.data[i].max(1e-4).ln());
        let x = [0, 1, 2].map(|c| f64::from(detail[c].data[i]));
        for r in 0..3 {
            atb[r] += x[r] * y;
            for c in 0..3 {
                ata[r][c] += x[r] * x[c];
            }
        }
    }
    let mut active = [true; 3];
    for _ in 0..3 {
        let b = solve_active(&ata, &atb, &active);
        if b.iter().zip(&active).all(|(&v, &a)| !a || v >= 0.0) {
            return b.map(|v| v.max(0.0) as f32);
        }
        for c in 0..3 {
            if b[c] < 0.0 {
                active[c] = false;
            }
        }
    }
    [0.0; 3]
}

/// Normal equations restricted to the active channels (Gaussian elimination).
fn solve_active(ata: &[[f64; 3]; 3], atb: &[f64; 3], active: &[bool; 3]) -> [f64; 3] {
    let idx: Vec<usize> = (0..3).filter(|&c| active[c]).collect();
    let n = idx.len();
    let ridge = 1e-9 * (ata[0][0] + ata[1][1] + ata[2][2]).max(1e-12);
    let mut m: Vec<Vec<f64>> = idx
        .iter()
        .map(|&r| {
            let mut row: Vec<f64> = idx.iter().map(|&c| ata[r][c] + if r == c { ridge } else { 0.0 }).collect();
            row.push(atb[r]);
            row
        })
        .collect();
    for col in 0..n {
        let pivot = (col..n).max_by(|&a, &b| m[a][col].abs().total_cmp(&m[b][col].abs())).unwrap_or(col);
        m.swap(col, pivot);
        if m[col][col].abs() < 1e-300 {
            return [0.0; 3];
        }
        for r in 0..n {
            if r != col {
                let f = m[r][col] / m[col][col];
                for c in col..=n {
                    m[r][c] -= f * m[col][c];
                }
            }
        }
    }
    let mut out = [0.0; 3];
    for (k, &c) in idx.iter().enumerate() {
        out[c] = m[k][n] / m[k][k];
    }
    out
}
