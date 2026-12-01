//! Deterministic exposure: the longest exposure at which the brightest film
//! content still fits the ADC.
//!
//! Output is normalized so clear film (the calibration's white, measured at
//! exposure 1.0) maps to 65535: output = raw_signal * 65535 / white. At
//! exposure k the raw signal is k times larger, and it clips at the ADC
//! ceiling (65535 minus the dark level). So for a preview at k = 1, content at
//! output level `p` clips once k > (65535 - dark) * 65535 / (white * p).
//! Longer exposure lowers shadow noise (at least as 1/sqrt(k)) and lengthens
//! the image pass in proportion.

use crate::calibration::CalibrationReport;
use crate::geometry::EXPOSURE_RANGE;
use crate::image::Image;

const ADC_MAX: f64 = 65535.0;

#[derive(Debug, Clone)]
pub struct AutoExposure {
    /// Chosen exposure factor, within EXPOSURE_RANGE.
    pub exposure: f64,
    /// Channel (0 = R) that limits it.
    pub limiting_channel: usize,
    /// Per channel: brightest film content in the preview (output units) and
    /// the exposure at which it would reach the ADC ceiling.
    pub brightest: [f64; 3],
    pub clip_at: [f64; 3],
}

/// Picks an exposure from a preview scanned at exposure 1.0.
///
/// `headroom` (e.g. 0.9) keeps the brightest content that far below the ADC
/// ceiling. `border` (fraction per side) is ignored, so holder gaps and frame
/// edges do not decide the exposure.
pub fn auto_exposure(preview: &Image, cal: &CalibrationReport, headroom: f64, border: f64) -> AutoExposure {
    let brightest = [0, 1, 2].map(|c| percentile(preview, c, 0.999, border));
    let clip_at = [0, 1, 2].map(|c| {
        // The column with the most light clips first.
        let white = f64::from(cal.white_max[c]).max(1.0);
        let dark = cal.dark.iter().map(|d| f64::from(d[c])).sum::<f64>() / cal.dark.len().max(1) as f64;
        (ADC_MAX - dark) * ADC_MAX / (white * brightest[c].max(1.0))
    });
    let limiting_channel = (0..3).min_by(|&a, &b| clip_at[a].total_cmp(&clip_at[b])).unwrap_or(0);
    let exposure = (clip_at[limiting_channel] * headroom).clamp(*EXPOSURE_RANGE.start(), *EXPOSURE_RANGE.end());
    AutoExposure { exposure, limiting_channel, brightest, clip_at }
}

fn percentile(img: &Image, channel: usize, q: f64, border: f64) -> f64 {
    let (bx, by) = ((img.width as f64 * border) as usize, (img.height as f64 * border) as usize);
    let mut values: Vec<u16> = (by..img.height.saturating_sub(by))
        .flat_map(|y| {
            (bx..img.width.saturating_sub(bx)).map(move |x| img.data[(y * img.width + x) * 3 + channel])
        })
        .collect();
    if values.is_empty() {
        return 0.0;
    }
    let k = ((values.len() - 1) as f64 * q) as usize;
    f64::from(*values.select_nth_unstable(k).1)
}
