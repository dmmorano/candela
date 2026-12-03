//! Repair of synthetic frames with known dust, scored against the clean frame.

use super::*;

/// Per channel colour loss relative to infrared loss in the synthetic dust.
const GAMMA_TRUE: [f32; 3] = [1.3, 1.15, 1.0];

struct Rng(u64);

impl Rng {
    fn uniform(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Roughly unit normal.
    fn normal(&mut self) -> f32 {
        ((0..4).map(|_| self.uniform()).sum::<f32>() - 2.0) * 3f32.sqrt()
    }
}

struct Scene {
    w: usize,
    h: usize,
    clean: Vec<u16>,
    dusty: Vec<u16>,
    ir: Vec<u16>,
    /// True transmission of the dust.
    t: Vec<f32>,
}

/// A textured frame with grain, infrared with a faint copy of the red dye
/// density, and dust specks (transmission `dust` range) plus two hairs.
fn scene(w: usize, h: usize, dust: (f32, f32), silver: bool) -> Scene {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut clean = vec![0u16; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            for c in 0..3 {
                let (xf, yf) = (x as f32, y as f32);
                let v = 20000.0
                    + 12000.0 * (xf / 41.0 + c as f32 * 0.7).sin() * (yf / 29.0 - c as f32 * 0.3).cos()
                    + 5000.0 * ((xf + 2.0 * yf) / 9.0).sin()
                    + 250.0 * rng.normal();
                clean[3 * (y * w + x) + c] = v.clamp(0.0, 65535.0) as u16;
            }
        }
    }

    let mut t = vec![1.0f32; w * h];
    let stamp = |t: &mut [f32], cx: f32, cy: f32, radius: f32, td: f32| {
        let reach = radius.ceil() as i64 + 1;
        for y in (cy as i64 - reach).max(0)..(cy as i64 + reach + 1).min(h as i64) {
            for x in (cx as i64 - reach).max(0)..(cx as i64 + reach + 1).min(w as i64) {
                let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
                let cover = (radius + 0.5 - d).clamp(0.0, 1.0);
                t[y as usize * w + x as usize] *= 1.0 - (1.0 - td) * cover;
            }
        }
    };
    for _ in 0..w * h / 4000 {
        let (cx, cy) = (rng.uniform() * w as f32, rng.uniform() * h as f32);
        let radius = 0.8 + 4.2 * rng.uniform();
        let td = dust.0 + (dust.1 - dust.0) * rng.uniform();
        stamp(&mut t, cx, cy, radius, td);
    }
    for (x0, y0, x1, y1) in [(0.1, 0.2, 0.6, 0.35), (0.7, 0.9, 0.8, 0.3)] {
        let td = dust.0 + 0.3 * (dust.1 - dust.0);
        let steps = (w + h) * 2;
        for s in 0..steps {
            let f = s as f32 / steps as f32;
            let (cx, cy) = ((x0 + (x1 - x0) * f) * w as f32, (y0 + (y1 - y0) * f) * h as f32);
            // Stamped densely: the strongest cover, not the product.
            let reach = 2i64;
            for y in (cy as i64 - reach).max(0)..(cy as i64 + reach + 1).min(h as i64) {
                for x in (cx as i64 - reach).max(0)..(cx as i64 + reach + 1).min(w as i64) {
                    let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
                    let cover = (1.1 - d).clamp(0.0, 1.0);
                    let i = y as usize * w + x as usize;
                    t[i] = t[i].min(1.0 - (1.0 - td) * cover);
                }
            }
        }
    }

    let mut dusty = vec![0u16; w * h * 3];
    let mut ir = vec![0u16; w * h];
    for i in 0..w * h {
        for c in 0..3 {
            let v = f32::from(clean[3 * i + c]) * t[i].powf(GAMMA_TRUE[c]) + 150.0 * rng.normal();
            dusty[3 * i + c] = v.clamp(0.0, 65535.0) as u16;
        }
        let x = (i % w) as f32;
        let red = f32::from(clean[3 * i]).max(1.0) / 20000.0;
        let base = if silver {
            // The image itself blocks infrared.
            30000.0 * red.powf(0.9)
        } else {
            42000.0 * (1.0 + 0.06 * (x / 300.0).sin()) * red.powf(0.08)
        };
        ir[i] = (base * t[i] + 150.0 * rng.normal()).clamp(0.0, 65535.0) as u16;
    }
    Scene { w, h, clean, dusty, ir, t }
}

/// RMS error against the clean frame over the dust (true transmission < 0.97).
fn dust_rmse(s: &Scene, img: &[u16]) -> f64 {
    let (mut sum, mut n) = (0.0f64, 0usize);
    for i in 0..s.w * s.h {
        if s.t[i] < 0.97 {
            for c in 0..3 {
                let d = f64::from(img[3 * i + c]) - f64::from(s.clean[3 * i + c]);
                sum += d * d;
                n += 1;
            }
        }
    }
    (sum / n.max(1) as f64).sqrt()
}

/// Fraction of dust-free pixels (no dust within 4 px) that were changed.
fn clean_changed(s: &Scene, img: &[u16]) -> f64 {
    let near = |x: usize, y: usize| {
        (y.saturating_sub(4)..(y + 5).min(s.h)).any(|yy| (x.saturating_sub(4)..(x + 5).min(s.w)).any(|xx| s.t[yy * s.w + xx] < 0.999))
    };
    let (mut changed, mut total) = (0usize, 0usize);
    for y in 0..s.h {
        for x in 0..s.w {
            if !near(x, y) {
                let i = y * s.w + x;
                total += 1;
                changed += usize::from(img[3 * i..3 * i + 3] != s.dusty[3 * i..3 * i + 3]);
            }
        }
    }
    changed as f64 / total as f64
}

fn run(s: &Scene, ir: &[u16], iw: usize, ih: usize, mode: Mode) -> (Vec<u16>, Report) {
    let mut img = s.dusty.clone();
    let report = clean(&mut img, s.w, s.h, ir, iw, ih, &Options { mode, ..Default::default() }).expect("clean");
    (img, report)
}

#[test]
fn smart_recovers_dust_and_leaves_clean_film() {
    let s = scene(600, 400, (0.0, 0.9), false);
    let (img, report) = run(&s, &s.ir, s.w, s.h, Mode::Smart);
    let (before, after) = (dust_rmse(&s, &s.dusty), dust_rmse(&s, &img));
    println!("{report:?}\nsmart: rmse {before:.0} -> {after:.0}, clean changed {:.4}", clean_changed(&s, &img));
    assert!(!report.degenerate);
    assert!(after < before / 5.0, "rmse {before:.0} -> {after:.0}");
    assert!(clean_changed(&s, &img) < 0.01);
    for c in 0..3 {
        assert!((report.gamma[c] - GAMMA_TRUE[c]).abs() < 0.2, "gamma {:?}", report.gamma);
    }
    assert_eq!((report.infrared_only, report.image_detail), (0, 0), "{report:?}");
    assert!((report.crosstalk[0] - 0.08).abs() < 0.04, "crosstalk {:?}", report.crosstalk);
}

#[test]
fn attenuate_recovers_partly_transmitting_dust() {
    let s = scene(600, 400, (0.4, 0.9), false);
    let (img, _) = run(&s, &s.ir, s.w, s.h, Mode::Attenuate);
    let (before, after) = (dust_rmse(&s, &s.dusty), dust_rmse(&s, &img));
    println!("attenuate: rmse {before:.0} -> {after:.0}");
    assert!(after < before / 4.0, "rmse {before:.0} -> {after:.0}");
}

#[test]
fn fill_covers_opaque_dust() {
    let s = scene(600, 400, (0.0, 0.2), false);
    let (img, _) = run(&s, &s.ir, s.w, s.h, Mode::Fill);
    let (before, after) = (dust_rmse(&s, &s.dusty), dust_rmse(&s, &img));
    println!("fill: rmse {before:.0} -> {after:.0}");
    assert!(after < before / 4.0, "rmse {before:.0} -> {after:.0}");
}

#[test]
fn quick_mode_uses_low_resolution_infrared() {
    let s = scene(600, 402, (0.0, 0.9), false);
    let ir = Plane { width: s.w, height: s.h, data: s.ir.iter().map(|&v| f32::from(v)).collect() };
    let (iw, ih) = (s.w / 3, s.h / 3);
    let low: Vec<u16> = ir.downsample(iw, ih).data.iter().map(|&v| v.round() as u16).collect();
    let (img, report) = run(&s, &low, iw, ih, Mode::Smart);
    let (before, after) = (dust_rmse(&s, &s.dusty), dust_rmse(&s, &img));
    println!("{report:?}\nquick: rmse {before:.0} -> {after:.0}, clean changed {:.4}", clean_changed(&s, &img));
    assert!(after < before / 2.5, "rmse {before:.0} -> {after:.0}");
    assert!(clean_changed(&s, &img) < 0.02);
}

#[test]
fn registers_shifted_infrared() {
    let s = scene(600, 400, (0.0, 0.9), false);
    let (sx, sy) = (3.4, -2.2);
    let ir = Plane { width: s.w, height: s.h, data: s.ir.iter().map(|&v| f32::from(v)).collect() };
    let shifted: Vec<u16> = ir.resample(s.w, s.h, -sx, -sy).data.iter().map(|&v| v.round() as u16).collect();
    let (img, report) = run(&s, &shifted, s.w, s.h, Mode::Smart);
    let (before, after) = (dust_rmse(&s, &s.dusty), dust_rmse(&s, &img));
    println!("shift {:?}: rmse {before:.0} -> {after:.0}", report.shift);
    assert!((report.shift.0 - sx).abs() < 0.25 && (report.shift.1 - sy).abs() < 0.25, "shift {:?}", report.shift);
    assert!(after < before / 4.0, "rmse {before:.0} -> {after:.0}");
}

#[test]
fn silver_film_is_left_alone() {
    let s = scene(600, 400, (0.0, 0.9), true);
    let (img, report) = run(&s, &s.ir, s.w, s.h, Mode::Smart);
    assert!(report.degenerate, "{report:?}");
    assert_eq!(img, s.dusty);
}

/// `cargo test --release -p candela --lib -- --ignored --nocapture`
#[test]
#[ignore]
fn timing_full_frame_3600_dpi() {
    let s = scene(5180, 3540, (0.0, 0.9), false);
    for (label, factor) in [("full", 1), ("quick 1/3", 3)] {
        let (iw, ih) = (s.w / factor, s.h / factor);
        let ir: Vec<u16> = if factor == 1 {
            s.ir.clone()
        } else {
            let p = Plane { width: s.w, height: s.h, data: s.ir.iter().map(|&v| f32::from(v)).collect() };
            p.downsample(iw, ih).data.iter().map(|&v| v.round() as u16).collect()
        };
        let start = std::time::Instant::now();
        let (img, report) = run(&s, &ir, iw, ih, Mode::Smart);
        println!(
            "{label}: {:.2} s, rmse {:.0} -> {:.0}, {} defects, {} px",
            start.elapsed().as_secs_f32(),
            dust_rmse(&s, &s.dusty),
            dust_rmse(&s, &img),
            report.defects,
            report.repaired_pixels
        );
    }
}
