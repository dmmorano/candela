//! Single-channel f32 images and the filters the repair uses.

use rayon::prelude::*;

#[derive(Debug, Clone)]
pub struct Plane {
    pub width: usize,
    pub height: usize,
    pub data: Vec<f32>,
}

impl Plane {
    pub fn new(width: usize, height: usize, value: f32) -> Self {
        Self { width, height, data: vec![value; width * height] }
    }

    pub fn from_fn(width: usize, height: usize, f: impl Fn(usize, usize) -> f32 + Sync) -> Self {
        let mut data = vec![0.0; width * height];
        data.par_chunks_mut(width.max(1)).enumerate().for_each(|(y, row)| {
            for (x, v) in row.iter_mut().enumerate() {
                *v = f(x, y);
            }
        });
        Self { width, height, data }
    }

    #[inline]
    pub fn at(&self, x: usize, y: usize) -> f32 {
        self.data[y * self.width + x]
    }

    pub fn map(&self, f: impl Fn(f32) -> f32 + Sync) -> Plane {
        Plane { width: self.width, height: self.height, data: self.data.par_iter().map(|&v| f(v)).collect() }
    }

    /// Bilinear sample at pixel coordinates (pixel centres on integers),
    /// clamped to the edges.
    pub fn sample(&self, x: f32, y: f32) -> f32 {
        let x = x.clamp(0.0, (self.width - 1) as f32);
        let y = y.clamp(0.0, (self.height - 1) as f32);
        let (x0, y0) = (x.floor() as usize, y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(self.width - 1), (y0 + 1).min(self.height - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let top = self.at(x0, y0) * (1.0 - fx) + self.at(x1, y0) * fx;
        let bottom = self.at(x0, y1) * (1.0 - fx) + self.at(x1, y1) * fx;
        top * (1.0 - fy) + bottom * fy
    }

    /// Bilinear resample to `width` x `height` over the same area, with the
    /// source shifted by (dx, dy) of its own pixels: out(x, y) = self(x + dx, y + dy)
    /// at equal sizes. For enlarging; `downsample` reduces without aliasing.
    pub fn resample(&self, width: usize, height: usize, dx: f32, dy: f32) -> Plane {
        let (sx, sy) = (self.width as f32 / width as f32, self.height as f32 / height as f32);
        Plane::from_fn(width, height, |x, y| {
            self.sample((x as f32 + 0.5) * sx - 0.5 + dx, (y as f32 + 0.5) * sy - 0.5 + dy)
        })
    }

    /// Area-averaged reduction to `width` x `height` (each at most the source's).
    pub fn downsample(&self, width: usize, height: usize) -> Plane {
        let (xs, ys) = (spans(self.width, width), spans(self.height, height));
        Plane::from_fn(width, height, |x, y| {
            let ((x0, x1), (y0, y1)) = (xs[x], ys[y]);
            let mut sum = 0.0f64;
            for yy in y0..y1 {
                sum += self.data[yy * self.width + x0..yy * self.width + x1].iter().map(|&v| f64::from(v)).sum::<f64>();
            }
            (sum / ((x1 - x0) * (y1 - y0)) as f64) as f32
        })
    }

    /// Mean over the (2r+1)^2 window, counting only pixels inside the image.
    pub fn box_mean(&self, r: usize) -> Plane {
        let (w, h) = (self.width, self.height);
        let mut rows = vec![0f32; w * h];
        rows.par_chunks_mut(w).zip(self.data.par_chunks(w)).for_each(|(out, src)| {
            let mut prefix = vec![0f64; w + 1];
            for x in 0..w {
                prefix[x + 1] = prefix[x] + f64::from(src[x]);
            }
            for (x, o) in out.iter_mut().enumerate() {
                let (a, b) = (x.saturating_sub(r), (x + r + 1).min(w));
                *o = ((prefix[b] - prefix[a]) / (b - a) as f64) as f32;
            }
        });
        // Columns: running sums of whole rows down the image.
        let mut out = vec![0f32; w * h];
        let mut acc = vec![0f64; w];
        let (mut lo, mut hi) = (0, 0);
        for y in 0..h {
            let (a, b) = (y.saturating_sub(r), (y + r + 1).min(h));
            while hi < b {
                acc.iter_mut().zip(&rows[hi * w..(hi + 1) * w]).for_each(|(s, &v)| *s += f64::from(v));
                hi += 1;
            }
            while lo < a {
                acc.iter_mut().zip(&rows[lo * w..(lo + 1) * w]).for_each(|(s, &v)| *s -= f64::from(v));
                lo += 1;
            }
            let n = (b - a) as f64;
            out[y * w..(y + 1) * w].iter_mut().zip(&acc).for_each(|(o, &s)| *o = (s / n) as f32);
        }
        Plane { width: w, height: h, data: out }
    }
}

/// Source index ranges of `m` equal parts of `n`, each at least one long.
fn spans(n: usize, m: usize) -> Vec<(usize, usize)> {
    (0..m)
        .map(|i| {
            let a = (i * n / m).min(n - 1);
            (a, ((i + 1) * n / m).max(a + 1))
        })
        .collect()
}

/// The `q` quantile (0..=1) of `values`, which it reorders.
pub fn quantile(values: &mut [f32], q: f32) -> f32 {
    if values.is_empty() {
        return f32::NAN;
    }
    let k = ((values.len() - 1) as f32 * q).round() as usize;
    *values.select_nth_unstable_by(k, f32::total_cmp).1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_mean_matches_direct_sum() {
        let p = Plane::from_fn(13, 9, |x, y| ((x * 7 + y * 3) % 11) as f32);
        let b = p.box_mean(2);
        for (x, y) in [(0usize, 0usize), (6, 4), (12, 8), (1, 7)] {
            let (mut sum, mut n) = (0.0, 0.0);
            for yy in y.saturating_sub(2)..(y + 3).min(9) {
                for xx in x.saturating_sub(2)..(x + 3).min(13) {
                    sum += p.at(xx, yy);
                    n += 1.0;
                }
            }
            assert!((b.at(x, y) - sum / n).abs() < 1e-4);
        }
    }

    #[test]
    fn resample_same_size_is_identity_and_shifts() {
        let p = Plane::from_fn(20, 10, |x, y| (x * x + 3 * y) as f32);
        assert_eq!(p.resample(20, 10, 0.0, 0.0).data, p.data);
        let s = p.resample(20, 10, 1.0, 0.0);
        assert_eq!(s.at(4, 3), p.at(5, 3));
    }
}
