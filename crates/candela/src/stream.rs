//! Live preview of an image pass: downscales buffer rows as they arrive.

use opticfilm::{Image, ScanProgress};

pub struct StreamPreview {
    /// Buffer columns and rows per preview pixel.
    hf: usize,
    vf: usize,
    row_pixels: usize,
    width: usize,
    height: usize,
    acc: Vec<u32>,
    acc_rows: usize,
    pub image: Image,
    /// Preview rows filled so far.
    pub filled: usize,
}

impl StreamPreview {
    pub fn new(p: &ScanProgress, max_width: usize, dpi: u32) -> Self {
        let hf = p.row_pixels.div_ceil(max_width).max(1);
        let vf = ((hf as f32 * p.rows_per_line / p.columns_per_pixel).round() as usize).max(1);
        let (width, height) = (p.row_pixels / hf, (p.total_rows / vf).max(1));
        Self {
            hf,
            vf,
            row_pixels: p.row_pixels,
            width,
            height,
            acc: vec![0; width * 3],
            acc_rows: 0,
            image: Image { width, height, dpi, data: vec![0; width * height * 3] },
            filled: 0,
        }
    }

    /// Adds the rows of one progress callback.
    pub fn feed(&mut self, rows: &[u8]) {
        let row_bytes = self.row_pixels * 6;
        for row in rows.chunks_exact(row_bytes) {
            for x in 0..self.width {
                for dx in 0..self.hf {
                    let px = (x * self.hf + dx) * 6;
                    for c in 0..3 {
                        let v = u16::from_le_bytes([row[px + c * 2], row[px + c * 2 + 1]]);
                        self.acc[x * 3 + c] += u32::from(v);
                    }
                }
            }
            self.acc_rows += 1;
            if self.acc_rows == self.vf {
                self.emit();
            }
        }
    }

    fn emit(&mut self) {
        if self.filled < self.height {
            let n = (self.hf * self.vf) as u32;
            let w = self.width;
            let out = &mut self.image.data[self.filled * w * 3..(self.filled + 1) * w * 3];
            // Native lines are mirrored relative to the film.
            for x in 0..w {
                for c in 0..3 {
                    out[(w - 1 - x) * 3 + c] = (self.acc[x * 3 + c] / n) as u16;
                }
            }
            self.filled += 1;
        }
        self.acc.fill(0);
        self.acc_rows = 0;
    }
}

#[cfg(test)]
mod tests {
    use opticfilm::sim::SimTransport;
    use opticfilm::trace::Trace;
    use opticfilm::{Area, Sampling, ScanRequest, Scanner};

    use super::StreamPreview;

    /// The live preview has the final image's proportions and fills completely.
    #[test]
    fn stream_matches_final_image() {
        for sampling in [Sampling::Double, Sampling::Single] {
            let mut scanner = Scanner::with_transport(SimTransport::default(), Trace::default()).unwrap();
            let req = ScanRequest { dpi: 1200, area: Area::MAX, sampling, exposure: 1.0, black: Default::default(), infrared: None };
            let mut stream: Option<StreamPreview> = None;
            let scan = scanner
                .scan(&req, |p| stream.get_or_insert_with(|| StreamPreview::new(p, 400, 1200)).feed(p.rows))
                .unwrap();
            let s = stream.unwrap();
            assert_eq!(s.filled, s.image.height, "{sampling:?}");
            let (a, b) = (
                s.image.width as f32 / s.image.height as f32,
                scan.image.width as f32 / scan.image.height as f32,
            );
            assert!((a - b).abs() / b < 0.03, "{sampling:?}: aspect {a} vs {b}");
        }
    }
}
