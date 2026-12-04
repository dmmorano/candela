//! Scan request -> scan session (gl128.cpp calculate_scan_session() and
//! genesys calculate_scan_settings()). Float types follow SANE so windows
//! round the same way.

use crate::calibration::BlackReference;
use crate::error::{Error, Result};
use crate::tables::{self, MM_PER_INCH, OPTICAL_DPI, SensorMode};

/// Scan area in mm, in the film holder's frame as the image is displayed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl Area {
    /// The standard scan window (36.58 x 25 mm).
    pub const FULL_FRAME: Area = Area {
        left: 0.0,
        top: 0.0,
        width: tables::X_SIZE_TA_MM,
        height: tables::Y_SIZE_TA_MM,
    };
    /// FULL_FRAME plus the overscan above it.
    pub const MAX: Area = Area {
        left: 0.0,
        top: -OVERSCAN_TOP_MM,
        width: tables::X_SIZE_TA_MM,
        height: tables::Y_SIZE_TA_MM + OVERSCAN_TOP_MM,
    };
}

/// How far above the standard window a scan may start. Starting higher only
/// shortens the second positioning feed; the bottom stays where SANE's
/// full-frame passes end.
pub const OVERSCAN_TOP_MM: f32 = 2.0;

impl Default for Area {
    fn default() -> Self {
        Self::FULL_FRAME
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScanRequest {
    pub dpi: u32,
    pub area: Area,
    pub sampling: Sampling,
    /// Exposure relative to the default (1.0). Scales the line time, so the
    /// image pass takes proportionally longer or shorter; output stays
    /// normalized to clear film, so only noise and clipping change.
    pub exposure: f64,
    pub black: BlackReference,
    /// An infrared pass of the same area after the color pass.
    pub infrared: Option<Infrared>,
}

/// An infrared pass, for dust and scratch removal: its own calibration and
/// image pass under the infrared LED. It may use a lower resolution than the
/// color pass, and always runs at exposure 1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Infrared {
    pub dpi: u32,
    pub sampling: Sampling,
}

pub const EXPOSURE_RANGE: std::ops::RangeInclusive<f64> = 0.75..=4.0;

/// How many CCD rows make one output line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sampling {
    /// Two rows per line (quarter steps), averaged: the default.
    #[default]
    Double,
    /// One row per line (half steps in the image pass): ~2x faster image
    /// pass, without the pair average.
    Single,
}

/// Everything the scan needs, in native (7200 dpi) units where it talks to the ASIC.
#[derive(Debug, Clone)]
pub struct Session {
    pub mode: &'static SensorMode,
    pub dpi: u32,
    /// Requested image size at `dpi`.
    pub pixels: u32,
    pub lines: u32,
    pub tl_y_mm: f32,
    /// Native window (STRPIXEL, ENDPIXEL).
    pub pixel_startx: u32,
    pub pixel_endx: u32,
    /// Pixels per buffer row, at the ASIC's dpi.
    pub row_pixels: u32,
    /// Lines at the ASIC's dpi (lines * host_downsample).
    pub asic_lines: u32,
    /// Buffer rows delivered: two per line, averaged in pairs.
    pub buffer_rows: u32,
    pub lincnt: u32,
    pub host_downsample: u32,
    pub color_shift: [u32; 3],
    /// CCD unstagger, in buffer rows, for even native columns (0 = none).
    pub stagger_rows: u32,
    pub sampling: Sampling,
    pub exposure: f64,
}

impl Session {
    pub fn row_bytes(&self) -> usize {
        self.row_pixels as usize * 6
    }
    pub fn raw_bytes(&self) -> usize {
        self.row_bytes() * self.buffer_rows as usize
    }
    /// USB read block: 64 buffer rows, as genesys compute_session().
    pub fn read_block_bytes(&self) -> usize {
        (self.row_bytes() * 64).next_multiple_of(2)
    }
    pub fn asic_dpi(&self) -> u32 {
        self.mode.asic_dpi()
    }
    pub fn window_width(&self) -> u32 {
        self.pixel_endx - self.pixel_startx
    }
}

pub fn session(req: &ScanRequest) -> Result<Session> {
    if !EXPOSURE_RANGE.contains(&req.exposure) {
        return Err(Error::InvalidRequest(format!(
            "exposure {} outside {EXPOSURE_RANGE:?}",
            req.exposure
        )));
    }
    let mode = tables::sensor_mode(req.dpi).ok_or_else(|| {
        Error::InvalidRequest(format!("{} dpi is not supported ({:?})", req.dpi, tables::RESOLUTIONS))
    })?;
    let a = req.area;
    if a.left < 0.0 || a.top < -OVERSCAN_TOP_MM - 1e-3 || a.width <= 0.0 || a.height <= 0.0
        || a.left + a.width > tables::X_SIZE_TA_MM + 1e-3
        || a.top + a.height > tables::Y_SIZE_TA_MM + 1e-3
    {
        return Err(Error::InvalidRequest(format!(
            "area {a:?} is outside the {}x{} mm frame (top may go to -{OVERSCAN_TOP_MM} mm)",
            tables::X_SIZE_TA_MM,
            tables::Y_SIZE_TA_MM
        )));
    }

    // calculate_scan_settings()
    let dpi = req.dpi;
    let mm = f64::from(MM_PER_INCH);
    let lines = (f64::from(a.height) * f64::from(dpi) / mm) as u32;
    let pixels = (f64::from(a.width) * f64::from(dpi) / mm) as u32;
    if lines == 0 || pixels == 0 {
        return Err(Error::InvalidRequest(format!("area {a:?} is empty at {dpi} dpi")));
    }

    // calculate_scan_session()
    let asic_dpi = mode.asic_dpi();
    let offset = mode.output_pixel_offset;
    let width_mm = (f64::from(pixels) * mm / f64::from(dpi)) as f32;
    let mirrored_tl_x = (tables::X_SIZE_TA_MM - (a.left + width_mm)).max(0.0);
    let tl_x_mm = tables::X_OFFSET_TA_MM + mirrored_tl_x;

    let origin_native = offset * OPTICAL_DPI / asic_dpi;
    let tlx_native = (f64::from(tl_x_mm * OPTICAL_DPI as f32) / mm).round() as u32;

    // Even and odd native columns are 4/7200 in apart in Y. An odd column
    // step alternates parity per output column: start on an even column.
    let column_step = (OPTICAL_DPI / asic_dpi).max(1);
    let staggered = column_step % 2 == 1;
    let mut pixel_startx = origin_native + tables::OPTICAL_END_INACTIVE + tlx_native;
    if staggered {
        pixel_startx -= pixel_startx % (2 * column_step);
    }

    // Native span: a multiple of lcm(4, 2 * step) so each USB line has an
    // even pixel count; the pipeline crops the surplus.
    let host_downsample = mode.host_downsample();
    let mut optical_pixels = (u64::from(pixels) * u64::from(OPTICAL_DPI) / u64::from(dpi)) as u32;
    let align = lcm(4, 2 * column_step);
    optical_pixels = optical_pixels.next_multiple_of(align);
    let pixel_endx = pixel_startx + optical_pixels;
    let row_pixels = (u64::from(optical_pixels) * u64::from(asic_dpi) / u64::from(OPTICAL_DPI)) as u32;

    let output_startx = pixel_startx * asic_dpi / OPTICAL_DPI;
    if output_startx < offset {
        return Err(Error::InvalidRequest("scan window starts left of the frame".into()));
    }

    let asic_lines = lines * host_downsample;
    let color_shift = tables::LD_SHIFT.map(|s| s * asic_dpi / OPTICAL_DPI);
    // LINCNT is 4 per line for double sampling, 2 for single; the scanner
    // returns LINCNT / 2 buffer rows. Even and odd native columns are 4/7200 in
    // apart: round(4 * rows_per_line * asic_dpi / 7200) buffer rows.
    let rows_per_line = match req.sampling {
        Sampling::Double => 2,
        Sampling::Single => 1,
    };
    let stagger_rows =
        if staggered { (4 * rows_per_line * asic_dpi + OPTICAL_DPI / 2) / OPTICAL_DPI } else { 0 };
    let lincnt = asic_lines * 2 * rows_per_line;
    let buffer_rows = lincnt / 2;

    Ok(Session {
        mode,
        dpi,
        pixels,
        lines,
        tl_y_mm: a.top,
        pixel_startx,
        pixel_endx,
        row_pixels,
        asic_lines,
        buffer_rows,
        lincnt,
        host_downsample,
        color_shift,
        stagger_rows,
        sampling: req.sampling,
        exposure: req.exposure,
    })
}

/// Second positioning feed: from the window top toward its end in
/// proportion to tl_y.
pub fn feed2_steps(tl_y_mm: f32) -> u32 {
    let y1 = (tl_y_mm / tables::WINDOW_HEIGHT_MM).clamp(-OVERSCAN_TOP_MM / tables::WINDOW_HEIGHT_MM, 1.0);
    (tables::FEED2_STEPS as f32 + y1 * (tables::WINDOW_END_STEPS - tables::FEED2_STEPS) as f32).round()
        as u32
}

/// Checks the image pass ends before the scan-window end (about 25 mm below
/// the top of the window).
pub fn check_travel(session: &Session) -> Result<()> {
    check_travel_from(session, feed2_steps(session.tl_y_mm))
}

/// Whether the image pass, after a second feed of `feed2` steps, still ends
/// before the scan-window end.
pub fn fits_travel(session: &Session, feed2: u32) -> bool {
    check_travel_from(session, feed2).is_ok()
}

fn check_travel_from(session: &Session, feed2: u32) -> Result<()> {
    let travel = i64::from(tables::MAX_IMAGE_END_STEPS) - i64::from(feed2);
    let max_lincnt = if travel <= 0 {
        0
    } else {
        ((travel as u32 * session.asic_dpi() * 4 / tables::STEPS_PER_INCH) / 4 * 4).max(4)
    };
    if session.asic_lines * 4 > max_lincnt {
        return Err(Error::InvalidRequest(format!(
            "{} lines at {} dpi would run past the scan-window end (max {})",
            session.lines,
            session.dpi,
            max_lincnt / 4 / session.host_downsample
        )));
    }
    Ok(())
}

fn lcm(a: u32, b: u32) -> u32 {
    let (mut x, mut y) = (a, b);
    while y != 0 {
        (x, y) = (y, x % y);
    }
    a / x * b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Window of SANE's 1200 dpi, 36.5 x 3 mm scan (tests/fixtures/sane-1200-strip.trace).
    #[test]
    fn matches_sane_1200_strip() {
        let s = session(&ScanRequest {
            dpi: 1200,
            area: Area { left: 0.0, top: 0.0, width: 36.5, height: 3.0 },
            sampling: Sampling::Double,
            exposure: 1.0,
            black: BlackReference::Standard,
            infrared: None,
        })
        .unwrap();
        assert_eq!((s.pixel_startx, s.pixel_endx), (0x16b, 0x29d3));
        assert_eq!(s.row_pixels, 1724);
        assert_eq!(s.lincnt, 0x234);
        assert_eq!(s.buffer_rows, 282);
        assert_eq!(feed2_steps(0.0), 0x3348);
    }
}
