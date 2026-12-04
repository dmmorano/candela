//! Raw buffer rows -> image (genesys build_image_pipeline() for GL128):
//! CCD unstagger, row-pair average, color line shift, block average below
//! 600 dpi, crop to the requested width, mirror in X.

use crate::geometry::Session;

/// 16-bit linear RGB, interleaved, rows top to bottom.
#[derive(Debug, Clone)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub dpi: u32,
    pub data: Vec<u16>,
}

impl Image {
    fn new(width: usize, height: usize, dpi: u32) -> Self {
        Self { width, height, dpi, data: vec![0; width * height * 3] }
    }
    fn row(&self, y: usize) -> &[u16] {
        &self.data[y * self.width * 3..(y + 1) * self.width * 3]
    }
    fn row_mut(&mut self, y: usize) -> &mut [u16] {
        let w = self.width * 3;
        &mut self.data[y * w..(y + 1) * w]
    }
}

impl Image {
    /// Saves as an uncompressed 16-bit RGB TIFF with the scan resolution.
    pub fn save_tiff(&self, path: &std::path::Path) -> std::io::Result<()> {
        use tiff::encoder::{Rational, TiffEncoder, colortype::RGB16};
        let file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let to_io = |e: tiff::TiffError| std::io::Error::other(e.to_string());
        let mut encoder = TiffEncoder::new(file).map_err(to_io)?;
        let mut img = encoder.new_image::<RGB16>(self.width as u32, self.height as u32).map_err(to_io)?;
        img.resolution(tiff::tags::ResolutionUnit::Inch, Rational { n: self.dpi, d: 1 });
        img.write_data(&self.data).map_err(to_io)
    }

    /// Gamma-encodes the (linear) data in place: v' = 65535 * (v / 65535)^(1/gamma).
    /// 1.0 leaves the data linear.
    pub fn encode_gamma(&mut self, gamma: f64) {
        if (gamma - 1.0).abs() < 1e-9 {
            return;
        }
        let lut: Vec<u16> = (0..=u16::MAX)
            .map(|v| ((f64::from(v) / 65535.0).powf(1.0 / gamma) * 65535.0).round() as u16)
            .collect();
        for v in &mut self.data {
            *v = lut[*v as usize];
        }
    }

    /// Box-downscaled copy, at most `max_width` wide (linear 16-bit RGB), for display.
    pub fn downscaled(&self, max_width: usize) -> Image {
        let f = self.width.div_ceil(max_width.max(1)).max(1);
        if f == 1 {
            return self.clone();
        }
        block_average(self, f)
    }
}

/// 16-bit linear infrared, rows top to bottom: clear film bright, dust and
/// scratches dark.
#[derive(Debug, Clone)]
pub struct InfraredImage {
    pub width: usize,
    pub height: usize,
    pub dpi: u32,
    pub data: Vec<u16>,
}

impl InfraredImage {
    /// Saves as an uncompressed 16-bit grayscale TIFF with the scan resolution.
    pub fn save_tiff(&self, path: &std::path::Path) -> std::io::Result<()> {
        use tiff::encoder::{Rational, TiffEncoder, colortype::Gray16};
        let file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let to_io = |e: tiff::TiffError| std::io::Error::other(e.to_string());
        let mut encoder = TiffEncoder::new(file).map_err(to_io)?;
        let mut img = encoder.new_image::<Gray16>(self.width as u32, self.height as u32).map_err(to_io)?;
        img.resolution(tiff::tags::ResolutionUnit::Inch, Rational { n: self.dpi, d: 1 });
        img.write_data(&self.data).map_err(to_io)
    }
}

/// Infrared pass rows -> infrared image (pyopticfilm flatten_ir_columns()):
/// each buffer column divided by the white strip, box-smoothed over ~5% of the
/// width so only the illumination falloff is corrected and the strip's column
/// noise is not printed into the image; then assembled like a color pass,
/// and the mean of the three channels, which the LED lights alike.
pub fn assemble_infrared(raw: &[u8], s: &Session, white: &[u32]) -> InfraredImage {
    let n = s.row_pixels as usize;
    let at = |x: usize| f64::from(white.get(x.min(white.len().saturating_sub(1))).copied().unwrap_or(1).max(1));
    let half = if n < 64 { 0 } else { (n / 40).max(8) };
    let profile: Vec<f64> = (0..n)
        .map(|x| (0..=2 * half).map(|k| at((x + k).saturating_sub(half).min(n - 1))).sum::<f64>() / (2 * half + 1) as f64)
        .collect();
    let target = profile.iter().sum::<f64>() / n.max(1) as f64;
    let mut flat = raw.to_vec();
    for (i, px) in flat.as_chunks_mut::<6>().0.iter_mut().enumerate() {
        let gain = target / profile[i % n];
        for c in 0..3 {
            let v = f64::from(u16::from_le_bytes([px[2 * c], px[2 * c + 1]]));
            let out = (v * gain).round().min(65535.0) as u16;
            px[2 * c..2 * c + 2].copy_from_slice(&out.to_le_bytes());
        }
    }
    let img = assemble(&flat, s);
    let data = img.data.as_chunks::<3>().0.iter().map(|p| ((p.iter().map(|&v| u32::from(v)).sum::<u32>() + 1) / 3) as u16).collect();
    InfraredImage { width: img.width, height: img.height, dpi: img.dpi, data }
}

pub fn assemble(raw: &[u8], s: &Session) -> Image {
    let width = s.row_pixels as usize;
    let rows = raw.len() / (width * 6);
    let mut img = Image::new(width, rows, s.dpi);
    for (dst, src) in img.data.iter_mut().zip(raw.as_chunks::<2>().0) {
        *dst = u16::from_le_bytes(*src);
    }

    if s.stagger_rows > 0 {
        img = unstagger(&img, s.stagger_rows as usize);
    }
    let factor = (s.buffer_rows / s.asic_lines.max(1)) as usize;
    if factor > 1 {
        img = average_rows(&img, factor);
    }
    if s.color_shift.iter().any(|&c| c > 0) {
        img = shift_channels(&img, s.color_shift.map(|c| c as usize));
    }
    if s.host_downsample > 1 {
        img = block_average(&img, s.host_downsample as usize);
    }
    if img.width > s.pixels as usize {
        img = crop_width(&img, s.pixels as usize);
    }
    mirror_x(&mut img);
    img.dpi = s.dpi;
    img
}

/// Even native columns see the film `rows` buffer rows after odd ones.
fn unstagger(img: &Image, rows: usize) -> Image {
    let shifts = [rows, 0];
    let mut out = Image::new(img.width, img.height.saturating_sub(rows), img.dpi);
    for y in 0..out.height {
        for x in 0..img.width {
            let src = img.row(y + shifts[x % 2]);
            out.row_mut(y)[x * 3..x * 3 + 3].copy_from_slice(&src[x * 3..x * 3 + 3]);
        }
    }
    out
}

fn average_rows(img: &Image, factor: usize) -> Image {
    let mut out = Image::new(img.width, img.height / factor, img.dpi);
    for y in 0..out.height {
        for i in 0..img.width * 3 {
            let sum: u32 = (0..factor).map(|k| u32::from(img.row(y * factor + k)[i])).sum();
            out.row_mut(y)[i] = ((sum + factor as u32 / 2) / factor as u32) as u16;
        }
    }
    out
}

fn shift_channels(img: &Image, shift: [usize; 3]) -> Image {
    let extra = shift.into_iter().max().unwrap_or(0);
    let mut out = Image::new(img.width, img.height.saturating_sub(extra), img.dpi);
    for y in 0..out.height {
        for x in 0..img.width {
            for (c, &dy) in shift.iter().enumerate() {
                out.row_mut(y)[x * 3 + c] = img.row(y + dy)[x * 3 + c];
            }
        }
    }
    out
}

/// factor x factor block average; incomplete blocks are dropped.
fn block_average(img: &Image, factor: usize) -> Image {
    let count = (factor * factor) as u32;
    let mut out = Image::new(img.width / factor, img.height / factor, img.dpi);
    for y in 0..out.height {
        for x in 0..out.width {
            for c in 0..3 {
                let mut sum = 0u32;
                for dy in 0..factor {
                    for dx in 0..factor {
                        sum += u32::from(img.row(y * factor + dy)[(x * factor + dx) * 3 + c]);
                    }
                }
                out.row_mut(y)[x * 3 + c] = ((sum + count / 2) / count) as u16;
            }
        }
    }
    out
}

fn crop_width(img: &Image, width: usize) -> Image {
    let mut out = Image::new(width, img.height, img.dpi);
    for y in 0..img.height {
        out.row_mut(y).copy_from_slice(&img.row(y)[..width * 3]);
    }
    out
}

fn mirror_x(img: &mut Image) {
    let w = img.width;
    for y in 0..img.height {
        let row = img.row_mut(y);
        for x in 0..w / 2 {
            for c in 0..3 {
                row.swap(x * 3 + c, (w - 1 - x) * 3 + c);
            }
        }
    }
}

#[cfg(test)]
mod timing {
    /// `cargo test --release -p opticfilm --lib assemble_timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn assemble_timing() {
        use crate::geometry::{Area, Sampling, ScanRequest, session};
        for (dpi, sampling) in [(3600, Sampling::Single), (3600, Sampling::Double), (600, Sampling::Single)] {
            let req = ScanRequest { dpi, area: Area::MAX, sampling, exposure: 1.0, black: Default::default(), infrared: None };
            let s = session(&req).unwrap();
            let raw: Vec<u8> = (0..s.raw_bytes()).map(|i| (i * 31 % 251) as u8).collect();
            let t = std::time::Instant::now();
            let img = super::assemble(&raw, &s);
            println!("{dpi} dpi {sampling:?}: {}x{} from {} MB raw in {:.2} s", img.width, img.height, raw.len() >> 20, t.elapsed().as_secs_f32());
        }
    }
}
