//! Infrared dust and scratch removal for film scans.
//!
//! Film dyes pass infrared; dust, hair and scratches block it, so an infrared
//! pass of the frame maps the defects. Where a defect only dims the
//! infrared, the color pixel is divided by the infrared transmission, raised
//! to a per-channel exponent fitted to the dust around it, which recovers the
//! image under it. Where a defect blocks the infrared there is nothing to
//! recover, and the pixel is filled from the clean film around it, with grain
//! taken from nearby film. US 5,266,805 describes the division and the fill.
//!
//! The two passes are a few pixels apart; they are registered on the
//! defects, which are all the infrared shares with the color image. The
//! infrared is also blurrier than the color (its LED focuses differently),
//! by a few pixels at 3600 dpi. Where a defect is sharper than that, the
//! color image gives its exact shape: the smart mode fills the pixels that
//! are dark under an infrared mark, leaves the rest of the mark's blur alone,
//! and divides only marks broader than the blur.
//!
//! The infrared may be at a lower resolution than the color image (a quick
//! pass): it is measured at its own size and enlarged, which blurs it more.
//!
//! Not every infrared mark is in the color image: the infrared LED's light
//! shows fingerprints and smudges more than the lamp's does, and very dense
//! dye absorbs some infrared. Each mark's color loss is measured against
//! its infrared loss: marks that do not dim the color are left alone, and
//! the exponent follows the marks of each part of the frame.
//!
//! Silver black-and-white film and Kodachrome block infrared in the image
//! itself; the frame is then reported as degenerate and left unchanged.

mod plane;
mod register;
mod repair;
mod transmission;

pub use plane::Plane;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Divide by the infrared transmission only. Defects that block the
    /// infrared, and detail finer than the infrared's blur, stay partly
    /// visible.
    Attenuate,
    /// Fill every defect from the clean film around it, with its grain.
    Fill,
    /// Fill where the color is dark under an infrared mark, with the film's
    /// grain; divide faint, broad marks the color barely shows.
    #[default]
    Smart,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub mode: Mode,
    /// Estimate and remove the offset between the infrared and color passes.
    pub register: bool,
    /// Use this offset (as `Report::shift`) instead of estimating one.
    pub shift: Option<(f32, f32)>,
    /// Largest offset searched, as a fraction of the infrared's width.
    pub max_shift: f32,
    /// A pixel is a defect when its transmission is this many standard
    /// deviations of clean film below 1. Higher finds fewer, fainter defects.
    pub threshold_sigma: f32,
    /// A mark whose transmission falls below this is dust, however little it
    /// dims the color.
    pub opaque: f32,
    /// Largest factor the division brightens a pixel by.
    pub max_gain: f32,
    /// Defects larger than this fraction of the frame are left alone.
    pub max_defect: f32,
    /// Return the transmission map in the report.
    pub keep_transmission: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mode: Mode::Smart,
            register: true,
            shift: None,
            max_shift: 0.02,
            threshold_sigma: 4.0,
            opaque: 0.35,
            max_gain: 3.0,
            max_defect: 0.05,
            keep_transmission: false,
        }
    }
}

/// What the offset between the passes was found from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Registration {
    /// Not registered.
    #[default]
    None,
    /// Given in `Options::shift`.
    Given,
    /// The picture's edges, which the infrared shows too.
    Edges,
    /// The defects, where the picture's edges were too faint.
    Defects,
    /// Whole-frame correlation, as a last resort.
    Frame,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    /// Offset of the infrared from the color image, in infrared pixels.
    pub shift: (f32, f32),
    /// What the offset was found from.
    pub registered_on: Registration,
    /// Color pixels per infrared pixel.
    pub ir_scale: f32,
    /// Standard deviation of the transmission on clean film.
    pub noise: f32,
    /// Transmission below which a pixel counts as a defect.
    pub onset: f32,
    /// Per color channel, the image's dye density carried by the infrared.
    pub crosstalk: [f32; 3],
    /// The image itself blocks infrared: nothing was changed.
    pub degenerate: bool,
    /// Per channel, color loss relative to infrared loss over the dust
    /// (ln v / ln t).
    pub gamma: [f32; 3],
    /// How much blurrier the infrared is than the color: Gaussian standard
    /// deviation in color pixels.
    pub blur: f32,
    /// Defects repaired.
    pub defects: usize,
    /// Defects left alone: too large, or the holder at the image edge.
    pub skipped: usize,
    /// Infrared marks with no matching loss in the color image (fingerprints,
    /// smudges), left alone.
    pub infrared_only: usize,
    /// Infrared marks that are dense image detail, left alone.
    pub image_detail: usize,
    pub repaired_pixels: usize,
    pub filled_pixels: usize,
    /// Transmission at the infrared's size, after registration (with
    /// `Options::keep_transmission`).
    pub transmission: Option<Plane>,
}

#[derive(Debug)]
pub struct Error(String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// Removes dust and scratches from `rgb` (interleaved 16-bit linear RGB,
/// `width` x `height`) using `ir` (16-bit infrared of the same area,
/// `ir_width` x `ir_height`, at most the color image's size).
pub fn clean(
    rgb: &mut [u16],
    width: usize,
    height: usize,
    ir: &[u16],
    ir_width: usize,
    ir_height: usize,
    options: &Options,
) -> Result<Report, Error> {
    if rgb.len() != width * height * 3 || ir.len() != ir_width * ir_height {
        return Err(Error("image data does not match its size".into()));
    }
    if ir_width > width || ir_height > height || ir_width < 16 || ir_height < 16 {
        return Err(Error(format!("infrared {ir_width}x{ir_height} must be 16 px or more and no larger than {width}x{height}")));
    }
    let aspect = (ir_width as f32 / ir_height as f32) / (width as f32 / height as f32);
    if (aspect - 1.0).abs() > 0.03 {
        return Err(Error("infrared and color images cover different areas".into()));
    }

    let color = |c: usize| {
        let full = Plane::from_fn(width, height, |x, y| f32::from(rgb[3 * (y * width + x) + c]));
        if (ir_width, ir_height) == (width, height) { full } else { full.downsample(ir_width, ir_height) }
    };
    let low = [color(0), color(1), color(2)];
    let mut infrared = Plane { width: ir_width, height: ir_height, data: ir.iter().map(|&v| f32::from(v)).collect() };

    let mut report = Report { ir_scale: width as f32 / ir_width as f32, ..Default::default() };
    if let Some(shift) = options.shift {
        report.shift = shift;
        report.registered_on = Registration::Given;
        infrared = infrared.resample(ir_width, ir_height, shift.0, shift.1);
    } else if options.register {
        let ln = |v: f32| v.max(1.0).ln();
        let reach = options.max_shift * ir_width as f32;
        let color = Plane::from_fn(ir_width, ir_height, |x, y| ln((low[0].at(x, y) + low[1].at(x, y) + low[2].at(x, y)) / 3.0));
        let infrared_ln = infrared.map(ln);
        // The picture's edges first; the defects where those are too few;
        // the whole frame as a last resort.
        (report.shift, report.registered_on) = match register::estimate_edge_shift(&color, &infrared_ln, reach) {
            Some(shift) => (shift, Registration::Edges),
            None => match register::estimate_defect_shift(&color, &infrared_ln, reach) {
                Some(shift) => (shift, Registration::Defects),
                None => (register::estimate_shift(&low[0].map(ln), &infrared_ln, reach), Registration::Frame),
            },
        };
        if report.shift != (0.0, 0.0) {
            infrared = infrared.resample(ir_width, ir_height, report.shift.0, report.shift.1);
        }
    }
    let tr = transmission::measure(&infrared, &low);
    drop(low);
    report.noise = tr.noise;
    report.crosstalk = tr.crosstalk;
    report.degenerate = tr.degenerate;
    report.onset = (1.0 - options.threshold_sigma * tr.noise).clamp(0.75, 0.985);
    if options.keep_transmission {
        report.transmission = Some(tr.t.clone());
    }
    if tr.degenerate {
        return Ok(report);
    }

    let (t, dead) = if (ir_width, ir_height) == (width, height) {
        (tr.t, tr.dead.data.iter().map(|&d| d > 0.0).collect::<Vec<bool>>())
    } else {
        let dead = tr.dead.resample(width, height, 0.0, 0.0);
        (tr.t.resample(width, height, 0.0, 0.0), dead.data.iter().map(|&d| d > 0.01).collect())
    };
    let dilate = (report.ir_scale.ceil() as usize).max(1);
    let params = repair::Params {
        mode: options.mode,
        onset: report.onset,
        opaque: options.opaque,
        max_gain: options.max_gain,
        dilate,
        radius: dilate + 1,
        max_area: (options.max_defect * (width * height) as f32) as usize,
        border_area: (200.0 * report.ir_scale * report.ir_scale) as usize,
    };
    let stats = repair::repair(rgb, width, height, &t, &dead, &params);
    report.gamma = stats.gamma;
    report.blur = stats.blur;
    report.infrared_only = stats.infrared_only;
    report.image_detail = stats.image_detail;
    report.defects = stats.defects;
    report.skipped = stats.skipped;
    report.repaired_pixels = stats.repaired;
    report.filled_pixels = stats.filled;
    Ok(report)
}

#[cfg(test)]
mod tests;
