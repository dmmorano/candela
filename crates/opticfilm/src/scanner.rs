//! Public API: open the scanner once per session and scan frames.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::calibration::{CalibrationReport, ShadingWindow, scaled};
use crate::device::Device;
use crate::error::{Result, bail};
use crate::exposure::{AutoExposure, auto_exposure};
use crate::geometry::{self, Infrared, Sampling, ScanRequest, Session};
use crate::image::{self, Image, InfraredImage};
use crate::regs::*;
use crate::tables;
use crate::trace::Trace;
use crate::usb::{LinkSpeed, NusbTransport, Transport};

const DATA_TIMEOUT: Duration = Duration::from_secs(70);

/// Progress of a scan's image pass, with the rows read since the last call,
/// so a viewer can show the image as it comes in.
pub struct ScanProgress<'a> {
    pub fraction: f32,
    /// New buffer rows: 16-bit little-endian RGB, `row_pixels` per row, in the
    /// scanner's order (mirrored in X relative to the saved image; color
    /// channels a few rows apart).
    pub rows: &'a [u8],
    pub row_pixels: usize,
    pub total_rows: usize,
    /// Buffer rows per image line and buffer columns per image pixel.
    pub rows_per_line: f32,
    pub columns_per_pixel: f32,
    /// The rows are the infrared pass's (its fraction counts that pass).
    pub infrared: bool,
}

pub struct Scan {
    pub image: Image,
    pub calibration: CalibrationReport,
    /// Exposure the image was scanned at.
    pub exposure: f64,
    /// The infrared pass, when the request asked for one.
    pub infrared: Option<InfraredImage>,
}

/// Front-panel buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    QuickScan,
    IntelliScan,
}

/// An open scanner. Keep one per session: every open boots the ASIC.
pub struct Scanner<T: Transport = NusbTransport> {
    dev: Device<T>,
    stop: Option<Arc<AtomicBool>>,
}

impl Scanner<NusbTransport> {
    /// Opens the first OpticFilm 8200i SE. Fails on a USB 1.1 link, where
    /// high-resolution scans stall: replug the scanner (or try another cable).
    pub fn open() -> Result<Self> {
        Self::open_traced(Trace::default())
    }

    /// As `open()`, recording every USB op from the boot on.
    pub fn open_traced(trace: Trace) -> Result<Self> {
        let usb = NusbTransport::open()?;
        if usb.link_speed() == Some(LinkSpeed::Full) {
            bail!("scanner is connected at USB 1.1 speed; replug it or try another cable/port");
        }
        Self::with_transport(usb, trace)
    }
}

impl<T: Transport> Scanner<T> {
    pub fn with_transport(usb: T, trace: Trace) -> Result<Self> {
        let mut dev = Device::new(usb);
        dev.asic.trace = trace;
        if !dev.asic.is_usb2()? {
            log::warn!("the scanner reports a USB 1.1 link");
        }
        dev.init()?;
        Ok(Self { dev, stop: None })
    }

    /// Scans one frame: calibrate, position, image pass, park; then the same
    /// for the infrared pass, if requested.
    ///
    /// A stop (`set_stop`) ends it at the next safe point: before it starts,
    /// during an image pass (which then parks at once), or before the
    /// infrared pass; calibration and the positioning feeds run to the end
    /// first, since only an image pass's park brings the carriage home.
    pub fn scan(&mut self, req: &ScanRequest, mut progress: impl FnMut(&ScanProgress)) -> Result<Scan> {
        self.check_stop()?;
        let mut scan = self.color_pass(req, &mut progress)?;
        if let Some(ir) = req.infrared {
            self.check_stop()?;
            scan.infrared = Some(self.infrared_pass(req, ir, &mut progress)?);
        }
        Ok(scan)
    }

    /// A flag that, once set, stops the scan in progress with
    /// `Error::Stopped` (see `scan`). The caller clears it before the next.
    pub fn set_stop(&mut self, stop: Arc<AtomicBool>) {
        self.stop = Some(stop);
    }

    fn check_stop(&self) -> Result<()> {
        match &self.stop {
            Some(stop) if stop.load(Ordering::Relaxed) => Err(crate::error::Error::Stopped),
            _ => Ok(()),
        }
    }

    fn color_pass(&mut self, req: &ScanRequest, progress: &mut impl FnMut(&ScanProgress)) -> Result<Scan> {
        let session = geometry::session(req)?;
        geometry::check_travel(&session)?;
        self.dev.asic.usb.pause_buttons();
        let dev = &mut self.dev;

        if !dev.asic.status_reliable()?.at_home() {
            bail!("the carriage is not at home; power-cycle the scanner");
        }
        dev.write_frontend()?;
        let start = std::time::Instant::now();
        let calibration = dev.calibrate(&shading_window(&session), req.black)?;
        let calibrated = start.elapsed();
        dev.position_for_image(&session, geometry::feed2_steps(session.tl_y_mm))?;

        // From here the image pass is armed to park; park on any error.
        // Calibration's table is for exposure 1.0.
        if session.exposure != 1.0 {
            self.dev.upload_shading_for_exposure(&calibration, session.exposure)?;
        }
        let raw = self.image_pass_and_park(&session, false, progress)?;
        log::info!(
            "color pass: calibration {:.1} s, positioning, image pass and park {:.1} s",
            calibrated.as_secs_f32(),
            (start.elapsed() - calibrated).as_secs_f32()
        );
        Ok(Scan { image: image::assemble(&raw, &session), calibration, exposure: session.exposure, infrared: None })
    }

    /// Infrared pass of the same area (pyopticfilm session_gl128 multi-pass
    /// with infrared): calibration under the LED, positioning, an image pass
    /// without ASIC shading, park. The white lamp is selected again after it.
    fn infrared_pass(
        &mut self,
        req: &ScanRequest,
        ir: Infrared,
        progress: &mut impl FnMut(&ScanProgress),
    ) -> Result<InfraredImage> {
        let ir_req = ScanRequest { dpi: ir.dpi, sampling: ir.sampling, exposure: 1.0, infrared: None, ..*req };
        let session = geometry::session(&ir_req)?;
        geometry::check_travel(&session)?;
        let result = self.infrared_image(&session, progress);
        let restore = self.dev.select_white_light();
        let image = result?;
        restore?;
        Ok(image)
    }

    fn infrared_image(&mut self, session: &Session, progress: &mut impl FnMut(&ScanProgress)) -> Result<InfraredImage> {
        if !self.dev.asic.status_reliable()?.at_home() {
            bail!("the carriage is not at home after the color pass; power-cycle the scanner");
        }
        let start = std::time::Instant::now();
        let white = self.dev.calibrate_infrared(&shading_window(session))?;
        let calibrated = start.elapsed();
        self.dev.position_for_image(session, geometry::feed2_steps(session.tl_y_mm))?;
        let raw = self.image_pass_and_park(session, true, progress)?;
        log::info!(
            "infrared pass: calibration {:.1} s, positioning, image pass and park {:.1} s",
            calibrated.as_secs_f32(),
            (start.elapsed() - calibrated).as_secs_f32()
        );
        Ok(image::assemble_infrared(&raw, session, &white))
    }

    /// The image pass, then park; on an error, park and return the error.
    fn image_pass_and_park(
        &mut self,
        s: &Session,
        infrared: bool,
        progress: &mut impl FnMut(&ScanProgress),
    ) -> Result<Vec<u8>> {
        let raw = match self.image_pass(s, infrared, progress) {
            Ok(raw) => raw,
            Err(e) => {
                if let Err(park) = self.end_image_pass(s) {
                    log::error!("park after failed scan also failed: {park}");
                }
                return Err(e);
            }
        };
        self.end_image_pass(s)?;
        Ok(raw)
    }

    /// Scans with auto exposure: a quick preview of the same area (300 dpi,
    /// fast, exposure 1.0) picks the longest exposure that does not clip.
    pub fn scan_auto_exposure(
        &mut self,
        req: &ScanRequest,
        headroom: f64,
        progress: impl FnMut(&ScanProgress),
    ) -> Result<(Scan, AutoExposure)> {
        let preview_req = ScanRequest { dpi: 300, sampling: Sampling::Single, exposure: 1.0, infrared: None, ..*req };
        let preview = self.scan(&preview_req, |_| {})?;
        let auto = auto_exposure(&preview.image, &preview.calibration, headroom, 0.05);
        let scan = self.scan(&ScanRequest { exposure: auto.exposure, ..*req }, progress)?;
        Ok((scan, auto))
    }

    /// The infrared front end's codes (gains, offsets) the last infrared
    /// calibration used: worth keeping, so a later session need not search
    /// for them again.
    pub fn infrared_frontend(&self) -> Option<([u16; 3], [u16; 3])> {
        self.dev.infrared_codes
    }

    /// Codes to start from, from an earlier session; the white strip checks
    /// they still fit, and they are searched for again if not.
    pub fn set_infrared_frontend(&mut self, codes: Option<([u16; 3], [u16; 3])>) {
        self.dev.infrared_codes = codes;
    }

    /// A front-panel button press since the last poll, if any (non-blocking).
    pub fn poll_button(&mut self) -> Result<Option<Button>> {
        Ok(match self.dev.asic.usb.poll_button()? {
            Some(b) if b & 0x40 != 0 => Some(Button::QuickScan),
            Some(b) if b & 0x08 != 0 => Some(Button::IntelliScan),
            _ => None,
        })
    }

    /// Discards button presses queued during a scan.
    pub fn clear_buttons(&mut self) -> Result<()> {
        while self.poll_button()?.is_some() {}
        Ok(())
    }

    /// Park, and for single sampling put the scan step type back.
    fn end_image_pass(&mut self, s: &Session) -> Result<()> {
        self.dev.stop_motor()?;
        if s.sampling == Sampling::Single {
            self.dev.restore_step_select()?;
        }
        Ok(())
    }

    /// Without ASIC shading for infrared: the host flattens that pass.
    fn image_pass(&mut self, s: &Session, infrared: bool, progress: &mut impl FnMut(&ScanProgress)) -> Result<Vec<u8>> {
        let stop = self.stop.clone();
        let dev = &mut self.dev;
        setup_image_regs(dev, s, !infrared);
        dev.upload_image_exposure_tables(s.asic_dpi(), s.exposure)?;
        dev.asic.write_shadow()?;

        // begin_scan(): 0x0d=0x07, 0x01 |= SCAN, 0x0f=0x01.
        dev.asic.write(REG_CLRCNT, CLRCNT_ALL)?;
        let r01 = dev.asic.shadow_get(REG_01) | REG_01_SCAN;
        dev.asic.set(REG_01, r01)?;
        dev.asic.write(REG_START, START_GO)?;

        dev.asic.status()?;
        let deadline = dev.asic.now() + DATA_TIMEOUT;
        while dev.asic.valid_words()? == 0 {
            if dev.asic.now() >= deadline {
                bail!("no image data within {DATA_TIMEOUT:?}");
            }
            dev.asic.sleep(Duration::from_millis(10));
        }

        let total = s.raw_bytes();
        let mut raw = Vec::with_capacity(total);
        while raw.len() < total {
            // A stop parks from here, as on an error.
            if stop.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)) {
                log::info!("image pass stopped at {:.0}%; parking", raw.len() as f32 * 100.0 / total as f32);
                return Err(crate::error::Error::Stopped);
            }
            let block = (total - raw.len()).min(s.read_block_bytes());
            let start = raw.len();
            raw.extend(dev.asic.bulk_read(block)?);
            progress(&ScanProgress {
                fraction: raw.len() as f32 / total as f32,
                rows: &raw[start..],
                row_pixels: s.row_pixels as usize,
                total_rows: s.buffer_rows as usize,
                rows_per_line: s.buffer_rows as f32 / s.lines as f32,
                columns_per_pixel: s.row_pixels as f32 / s.pixels as f32,
                infrared,
            });
        }
        Ok(raw)
    }

    /// Lamp off; the scanner is released when dropped.
    pub fn close(mut self) -> Result<()> {
        self.dev.close()
    }
}

/// Shading window of a pass: its window at the ASIC's dpi.
fn shading_window(s: &Session) -> ShadingWindow {
    ShadingWindow {
        strpixel: s.pixel_startx,
        endpixel: s.pixel_endx,
        dpiset: s.mode.register_dpiset,
        asic_dpi: s.asic_dpi(),
        pixels: s.row_pixels.max(1),
        timing: tables::timing(s.mode, s.window_width()),
    }
}

/// Image pass registers into the shadow (init_regs_for_scan_session()).
/// `shading`: the ASIC applies the uploaded shading table (DVDSET).
fn setup_image_regs<T: Transport>(dev: &mut Device<T>, s: &Session, shading: bool) {
    let a = &mut dev.asic;
    for &(addr, value) in tables::SENSOR_REGS {
        a.shadow.insert(addr, value);
    }
    // SHDAREA, DVDSET when shading; SCAN set by begin.
    let r01 = (0x22 | REG_01_SHDAREA) & !REG_01_SCAN & !REG_01_STAGGER & !REG_01_DVDSET;
    let r01 = if shading { r01 | REG_01_DVDSET } else { r01 };
    a.shadow.insert(REG_01, r01);
    // Motor on, park at the end of the pass.
    a.shadow.insert(REG_02, REG_02_MTRPWR | REG_02_AGOHOME);
    a.shadow.insert(REG_DEPTH_A, DEPTH8_A);
    a.shadow.insert(REG_DEPTH_B, DEPTH8_B);
    let timing = tables::timing(s.mode, s.window_width());
    a.shadow_set24(REG_LINCNT, s.lincnt);
    a.shadow_set24(REG_LPERIOD, scaled(timing.lperiod, s.exposure));
    a.shadow_set16(REG_DPISET, s.mode.register_dpiset);
    a.shadow_set24(REG_STRPIXEL, s.pixel_startx);
    a.shadow_set24(REG_ENDPIXEL, s.pixel_endx);
    a.shadow_set24(REG_EXPOSURE, scaled(tables::EXPOSURE, s.exposure));
    a.shadow_set24(REG_FEEDL, 1);
    a.shadow.insert(REG_DUMMY, timing.image.dummy);
    a.shadow.insert(REG_CLK_A, timing.image.clk_a);
    a.shadow.insert(REG_CLK_B, timing.image.clk_b);
    // Single sampling: half steps in the image pass, so one row covers a line.
    // The feeds and the park use the fast step type (bits 5-3), unchanged.
    let scan_step = match s.sampling {
        Sampling::Double => tables::STEP_QUARTER,
        Sampling::Single => tables::STEP_HALF,
    };
    a.shadow.insert(REG_STEP_SELECT, (tables::STEP_QUARTER << 3) | scan_step);
}
