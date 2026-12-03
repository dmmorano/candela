//! Finding the exposed frame in a scan, for cropping it.
//!
//! Around a frame are the film holder (black, and opaque to infrared too)
//! and, where the camera spaced frames unevenly, unexposed film (the film
//! base, about as bright as the thinnest picture). Neither has any detail
//! along its length; the picture has. Each side is searched from the scan's
//! edge inward for the edges between regions, and the frame starts at the
//! first edge with a blank region outside it and picture inside.
//!
//! An edge between unexposed film and a thin picture can be faint. The
//! camera's frame edge is a straight line across the whole frame, so the
//! step is averaged along all of it, which keeps a faint edge clear of the
//! picture's detail and the grain; a few angles are tried, as the film may
//! sit slightly skewed.

/// A rectangle in an image, in pixels: left, top, right, bottom (exclusive).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// Skew angles tried, as the tangent: up to about 1.5 degrees.
const MAX_SKEW: f32 = 0.026;
const SKEW_STEPS: usize = 13;
/// Edges are searched for in the outer part of each side.
const SEARCH_FRACTION: f32 = 0.3;
/// An edge: its averaged step this many times the noise of the steps.
const EDGE_SIGMA: f32 = 6.0;
/// Edges closer than this, in pixels, are one edge (its blur).
const EDGE_APART: usize = 3;
/// Smoothing of the detail measure, in pixels each side: grain averages away.
const DETAIL_RADIUS: usize = 4;
/// Unexposed film is at least as bright as the picture's brightest lines,
/// less this (natural log), and at most this fraction of the scan across
/// (frame spacing varies by a few mm).
const UNEXPOSED_TOLERANCE: f32 = 0.02;
const MAX_UNEXPOSED: f32 = 0.12;
/// A blank region darker than the film by this much (natural log) is the
/// holder; with infrared, the holder must also block it (dense picture
/// does not).
const HOLDER_DARKER: f32 = 1.0;
const HOLDER_INFRARED: f32 = 0.5;

/// The exposed frame within `rgb` (interleaved linear RGB, `width` x
/// `height`; a preview size is plenty), with `infrared` (grey, the same
/// area at any size) to tell the holder from dense picture. Sides with no
/// frame edge found are the image's own.
pub fn find(rgb: &[u16], width: usize, height: usize, infrared: Option<(&[u16], usize, usize)>) -> Bounds {
    let log = |i: usize| (0..3).map(|c| f32::from(rgb[3 * i + c]).max(1.0).ln()).sum::<f32>() / 3.0;
    let lum: Vec<f32> = (0..width * height).map(log).collect();
    // Infrared transmission relative to the brightest film, at this size.
    let ir: Option<Vec<f32>> = infrared.map(|(data, iw, ih)| {
        let mut sorted: Vec<u16> = data.to_vec();
        sorted.sort_unstable();
        let film = f32::from(sorted[sorted.len() * 9 / 10]).max(1.0);
        (0..width * height)
            .map(|i| {
                let (x, y) = (i % width * iw / width, i / width * ih / height);
                f32::from(data[y * iw + x]) / film
            })
            .collect()
    });
    let plane = Plane { lum: &lum, ir: ir.as_deref(), width, height };
    let (left, right) = plane.sides(false);
    let (top, bottom) = plane.sides(true);
    Bounds { left, top, right, bottom }
}

/// `find` on a large image, reduced first to about `width` pixels across;
/// the frame in the image's own pixels.
pub fn find_reduced(
    rgb: &[u16],
    width: usize,
    height: usize,
    infrared: Option<(&[u16], usize, usize)>,
    reduced_width: usize,
) -> Bounds {
    let f = width.div_ceil(reduced_width.max(1)).max(1);
    let (w, h) = (width / f, height / f);
    if f == 1 || w < 16 || h < 16 {
        return find(rgb, width, height, infrared);
    }
    let small: Vec<u16> = (0..w * h * 3)
        .map(|i| {
            let (p, c) = (i / 3, i % 3);
            let (x, y) = (p % w * f, p / w * f);
            let sum: u32 = (0..f).flat_map(|dy| (0..f).map(move |dx| (dx, dy))).map(|(dx, dy)| u32::from(rgb[3 * ((y + dy) * width + x + dx) + c])).sum();
            (sum / (f * f) as u32) as u16
        })
        .collect();
    let b = find(&small, w, h, infrared);
    let scale = f as f32;
    Bounds {
        left: b.left * scale,
        top: b.top * scale,
        right: if b.right >= w as f32 { width as f32 } else { b.right * scale },
        bottom: if b.bottom >= h as f32 { height as f32 } else { b.bottom * scale },
    }
}

/// The log brightness (and infrared) of the image, read along columns or,
/// transposed, along rows.
struct Plane<'a> {
    lum: &'a [f32],
    ir: Option<&'a [f32]>,
    width: usize,
    height: usize,
}

/// One position across the edges' direction: the averaged brightness, its
/// detail along the length, and infrared.
#[derive(Clone, Copy, Default)]
struct Line {
    level: f32,
    detail: f32,
    infrared: f32,
}

impl Plane<'_> {
    /// The frame's two edges across `rows` (top, bottom) or columns (left,
    /// right), as positions; the image's edges where none is found.
    fn sides(&self, rows: bool) -> (f32, f32) {
        let (across, along) = if rows { (self.height, self.width) } else { (self.width, self.height) };
        // a: along the edges, b: across them. Columns: a = y, b = x.
        let index = |a: usize, b: usize| if rows { b * self.width + a } else { a * self.width + b };
        let sample = |a: usize, b: usize| self.lum[index(a, b)];
        let ir_sample = |a: usize, b: usize| self.ir.map_or(1.0, |ir| ir[index(a, b)]);

        // Per skew, the averaged brightness across; keep the skew whose
        // edges are strongest.
        let centre = along as f32 / 2.0;
        let profile = |skew: f32| -> Vec<f32> {
            (0..across)
                .map(|b| {
                    let mut sum = 0.0;
                    for a in 0..along {
                        let p = (b as f32 + (a as f32 - centre) * skew).clamp(0.0, (across - 1) as f32);
                        let (i, f) = (p.floor() as usize, p.fract());
                        let j = (i + 1).min(across - 1);
                        sum += sample(a, i) * (1.0 - f) + sample(a, j) * f;
                    }
                    sum / along as f32
                })
                .collect()
        };
        // The step from b - 1 to b.
        let steps = |p: &[f32]| -> Vec<f32> { (0..across).map(|b| if b == 0 { 0.0 } else { p[b] - p[b - 1] }).collect() };
        let outer = ((across as f32 * SEARCH_FRACTION) as usize).max(EDGE_APART + 2);
        let strength = |s: &[f32]| s[..outer].iter().chain(&s[across - outer..]).fold(0.0f32, |m, v| m.max(v.abs()));
        let (skew, step) = (0..SKEW_STEPS)
            .map(|k| -MAX_SKEW + 2.0 * MAX_SKEW * k as f32 / (SKEW_STEPS - 1) as f32)
            .map(|skew| (skew, steps(&profile(skew))))
            .max_by(|a, b| strength(&a.1).total_cmp(&strength(&b.1)))
            .expect("skews");

        // Per position across: detail along the length (differences of
        // smoothed brightness, so grain averages away), level and infrared.
        let lines: Vec<Line> = (0..across)
            .map(|b| {
                let r = DETAIL_RADIUS;
                let window = |a: usize| {
                    let (lo, hi) = (a.saturating_sub(r), (a + r + 1).min(along));
                    (lo..hi).map(|a| sample(a, b)).sum::<f32>() / (hi - lo) as f32
                };
                let means: Vec<f32> = (0..along).step_by(r + 1).map(window).collect();
                // The median, so crossing the holder at the ends does not count.
                let mut changes: Vec<f32> = means.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
                let detail = median(&mut changes);
                let mut levels: Vec<f32> = (0..along).map(|a| sample(a, b)).collect();
                let level = median(&mut levels);
                let infrared = (0..along).map(|a| ir_sample(a, b)).sum::<f32>() / along as f32;
                Line { level, detail, infrared }
            })
            .collect();

        // Noise of the steps and the picture's detail, from the middle.
        let middle = across / 4..across * 3 / 4;
        let mut noise: Vec<f32> = step[middle.clone()].iter().map(|v| v.abs()).collect();
        let noise = 1.4826 * median(&mut noise).max(1e-6);
        let mut details: Vec<f32> = lines[middle.clone()].iter().map(|l| l.detail).collect();
        let picture_detail = median(&mut details).max(1e-6);
        // Grain alone: the least detailed lines. Flat is nearer that than
        // the picture.
        let mut all: Vec<f32> = lines.iter().map(|l| l.detail).collect();
        let k = all.len() / 10;
        let grain = *all.select_nth_unstable_by(k, f32::total_cmp).1;
        let flat_below = (grain * picture_detail).sqrt();
        let mut levels: Vec<f32> = lines[middle].iter().map(|l| l.level).collect();
        let film = median(&mut levels);
        // Unexposed film is the film base: on a negative, at least as bright
        // as nearly all of the picture.
        let k = (levels.len() * 98 / 100).min(levels.len().saturating_sub(1));
        let brightest = *levels.select_nth_unstable_by(k, f32::total_cmp).1;
        // Frames sit side by side along the film: unexposed film only across
        // its length, at the sides of the longer dimension.
        let gaps = along < across;

        // Edges in each outer part, outside first.
        // The strongest step within EDGE_APART either side.
        let peaks = |range: Vec<usize>| -> Vec<usize> {
            range
                .into_iter()
                .filter(|&b| {
                    let v = step[b].abs();
                    let near = b.saturating_sub(EDGE_APART).max(1)..(b + EDGE_APART + 1).min(across);
                    v > EDGE_SIGMA * noise && near.clone().all(|n| step[n].abs() < v || (step[n].abs() == v && n >= b))
                })
                .collect()
        };
        // Whether the strip from `from` to `to` is blank: holder, or
        // unexposed film, narrow, with an edge at `to` (`edge`) stepping down
        // into the picture.
        let blank = |from: usize, to: usize, edge: bool| -> Option<bool> {
            let (lo, hi) = (from.min(to), from.max(to));
            // Keep clear of the edges' own blur.
            let (lo, hi) = (lo + EDGE_APART, hi.saturating_sub(EDGE_APART));
            if hi <= lo {
                return None;
            }
            let mut detail: Vec<f32> = lines[lo..hi].iter().map(|l| l.detail).collect();
            let mut level: Vec<f32> = lines[lo..hi].iter().map(|l| l.level).collect();
            let mut infrared: Vec<f32> = lines[lo..hi].iter().map(|l| l.infrared).collect();
            let (detail, level, infrared) = (median(&mut detail), median(&mut level), median(&mut infrared));
            // Dark: the holder, if it also blocks infrared (dense picture
            // passes it); without infrared, taken to be. Its blurred edge
            // and stray light give it some detail.
            let holder = level < film - HOLDER_DARKER && (self.ir.is_none() || infrared < HOLDER_INFRARED);
            // Unexposed film: flat, as bright as the brightest picture, and
            // brighter than what is inside its edge.
            // The step at `to` is from its lower side to its higher.
            let inward_darker = if to > from { step[to] < 0.0 } else { step[to] > 0.0 };
            let narrow = (hi - lo) as f32 <= MAX_UNEXPOSED * across as f32;
            let unexposed =
                gaps && edge && narrow && detail < flat_below && level >= brightest - UNEXPOSED_TOLERANCE && inward_darker;
            Some(holder || unexposed)
        };
        // The frame starts at the first edge with blank outside and picture
        // inside. A strip too narrow to judge at the scan's border is blank.
        let frame_edge = |edges: Vec<usize>, border: usize, inner: usize| -> Option<usize> {
            let mut outside = border;
            for (k, &e) in edges.iter().enumerate() {
                if blank(outside, e, true) == Some(false) {
                    return None;
                }
                let next = edges.get(k + 1).copied();
                if blank(e, next.unwrap_or(inner), next.is_some()) == Some(false) {
                    return Some(e);
                }
                outside = e;
            }
            None
        };
        let low_edges = peaks((1..outer).collect());
        let high_edges = peaks((across - outer..across).rev().collect());
        // The edge's position, as the first pixel past it: the peak of the
        // steps, to a fraction of a pixel.
        let refine = |b: usize| {
            let (m, z, p) = (step[b - 1].abs(), step[b].abs(), step[(b + 1).min(across - 1)].abs());
            let curvature = m - 2.0 * z + p;
            b as f32 + if curvature < 0.0 { (0.5 * (m - p) / curvature).clamp(-0.5, 0.5) } else { 0.0 }
        };
        // Skewed edges: the crop is square to the image, inside the edge
        // along its whole length.
        let lean = skew.abs() * along as f32 / 2.0;
        let low = frame_edge(low_edges, 0, across / 2).map_or(0.0, |b| refine(b) + lean);
        let high = frame_edge(high_edges, across - 1, across / 2).map_or(across as f32, |b| refine(b) - lean);
        (low, high)
    }
}

fn median(values: &mut [f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let k = values.len() / 2;
    *values.select_nth_unstable_by(k, f32::total_cmp).1
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 40) as f32 / (1u64 << 24) as f32 - 0.5
        }
    }

    /// A frame: holder outside `holder`, unexposed film from there to
    /// `frame`, and a picture inside, `picture` times the film base's level
    /// on average, with grain; skewed by `skew`.
    fn scene(holder: Bounds, frame: Bounds, picture: f32, skew: f32) -> (Vec<u16>, Vec<u16>, usize, usize) {
        let (w, h) = (600, 400);
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);
        let (mut rgb, mut ir) = (vec![0u16; w * h * 3], vec![0u16; w * h]);
        for y in 0..h {
            for x in 0..w {
                let xs = x as f32 - (y as f32 - h as f32 / 2.0) * skew;
                let inside = |b: Bounds| xs >= b.left && xs < b.right && (y as f32) >= b.top && (y as f32) < b.bottom;
                let base = 40000.0;
                let (v, t) = if !inside(holder) {
                    (600.0, 300.0)
                } else if !inside(frame) {
                    (base, 42000.0)
                } else {
                    let detail = 0.25 * ((x as f32 / 23.0).sin() * (y as f32 / 17.0).cos()) + 0.15 * (y as f32 / 61.0).sin();
                    (base * picture * (1.0 + detail), 42000.0)
                };
                let v = v * (1.0 + 0.04 * rng.next());
                for c in 0..3 {
                    rgb[3 * (y * w + x) + c] = v.clamp(0.0, 65535.0) as u16;
                }
                ir[y * w + x] = t as u16;
            }
        }
        (rgb, ir, w, h)
    }

    fn close(found: Bounds, want: Bounds, tolerance: f32) {
        let pairs = [(found.left, want.left), (found.top, want.top), (found.right, want.right), (found.bottom, want.bottom)];
        assert!(pairs.iter().all(|(a, b)| (a - b).abs() <= tolerance), "found {found:?}, want {want:?}");
    }

    #[test]
    fn holder_all_round() {
        let holder = Bounds { left: 20.0, top: 15.0, right: 580.0, bottom: 390.0 };
        let (rgb, ir, w, h) = scene(holder, holder, 0.6, 0.0);
        close(find(&rgb, w, h, Some((&ir, w, h))), holder, 1.5);
    }

    #[test]
    fn unexposed_film_beside_a_thin_picture() {
        // The picture only 6% darker than the film base, beyond a strip of
        // unexposed film on the left and right.
        let holder = Bounds { left: 10.0, top: 15.0, right: 590.0, bottom: 390.0 };
        let frame = Bounds { left: 60.0, top: 15.0, right: 545.0, bottom: 390.0 };
        let (rgb, ir, w, h) = scene(holder, frame, 0.94, 0.0);
        close(find(&rgb, w, h, Some((&ir, w, h))), frame, 1.5);
        // Without infrared too.
        close(find(&rgb, w, h, None), frame, 1.5);
    }

    #[test]
    fn skewed_frame_is_cropped_inside() {
        let holder = Bounds { left: 10.0, top: 10.0, right: 590.0, bottom: 390.0 };
        let frame = Bounds { left: 50.0, top: 10.0, right: 550.0, bottom: 390.0 };
        let skew = 0.012;
        let (rgb, ir, w, h) = scene(holder, frame, 0.8, skew);
        let found = find(&rgb, w, h, Some((&ir, w, h)));
        let lean = skew * h as f32 / 2.0;
        assert!((found.left - (frame.left + lean)).abs() < 2.0 && (found.right - (frame.right - lean)).abs() < 2.0, "{found:?}");
    }

    #[test]
    fn picture_to_the_scan_edge() {
        let all = Bounds { left: -1.0, top: -1.0, right: 601.0, bottom: 401.0 };
        let (rgb, ir, w, h) = scene(all, all, 0.6, 0.0);
        close(find(&rgb, w, h, Some((&ir, w, h))), Bounds { left: 0.0, top: 0.0, right: 600.0, bottom: 400.0 }, 0.01);
    }

    #[test]
    fn dense_picture_at_the_edge_is_not_holder() {
        // A dark (dense) but flat band at the frame's left, passing infrared:
        // picture, so the frame goes to the holder.
        let holder = Bounds { left: 15.0, top: 15.0, right: 585.0, bottom: 385.0 };
        let (mut rgb, ir, w, h) = scene(holder, holder, 0.6, 0.0);
        for y in 15..385 {
            for x in 15..90 {
                for c in 0..3 {
                    rgb[3 * (y * w + x) + c] = 900;
                }
            }
        }
        close(find(&rgb, w, h, Some((&ir, w, h))), holder, 1.5);
    }
}
