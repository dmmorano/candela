//! Stationary strips and ASIC (hardware) shading (gl128.cpp
//! gl128_acquire_afe_strip(), gl128_acquire_shading_strip(),
//! gl128_run_asic_shading()). The ASIC applies the uploaded dark/gain table to
//! the image when 0x01 has DVDSET.

use std::time::Duration;

use crate::device::Device;
use crate::error::{Result, bail};
use crate::regs::*;
use crate::tables::{self, PassClocks, Timing};
use crate::usb::Transport;

const STATIONARY_IDLE_WAIT: Duration = Duration::from_secs(2);
const STATIONARY_START_RETRIES: usize = 1;
const CANCEL_REG01: u8 = 0x22;

pub const SHADING_LINES: u32 = 128;
const SHADING_BLOCK_DATA_PAIRS: usize = 126;
const SHADING_BLOCK_PAD_PAIRS: usize = 2;
const SHADING_GAIN_UNITY: u32 = 0x2000;
const SHADING_GAIN_TARGET: u32 = 0xffff;

type Rgb = [u32; 3];

/// Shading window: the image window at the ASIC's dpi.
#[derive(Debug, Clone, Copy)]
pub struct ShadingWindow {
    pub strpixel: u32,
    pub endpixel: u32,
    pub dpiset: u32,
    pub asic_dpi: u32,
    pub pixels: u32,
    pub timing: Timing,
}

/// How calibration measures black.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BlackReference {
    /// SANE's calibration: dark with the dark gains, white with the shading
    /// offsets. Black then sits ~1% of full scale up at exposure 1.0 and moves
    /// with exposure (1/k). Matches SANE op for op.
    #[default]
    Standard,
    /// Experimental: an extra dark reference with the image pass's front end
    /// codes; the table leaves black at BLACK_PEDESTAL output counts at every
    /// exposure. Exact in red and green; blue is not (docs/gl128-notes.md).
    Exact,
}

/// Output level of black with `BlackReference::Exact` (~7x the black noise at
/// exposure 1.0), so noise around black is not clipped at 0.
pub const BLACK_PEDESTAL: f64 = 512.0;

/// Levels measured by one calibration, for exposure decisions.
#[derive(Debug, Clone, Default)]
pub struct CalibrationReport {
    pub dark: Vec<[u32; 3]>,
    /// White strip per column (dark subtracted), at exposure 1.0.
    pub white: Vec<[u32; 3]>,
    pub black: BlackReference,
    /// Per channel: min, mean, max of the white strip (dark subtracted).
    pub white_min: [u32; 3],
    pub white_mean: [f64; 3],
    pub white_max: [u32; 3],
    /// Columns whose raw level (white + dark) is at the 16-bit ADC ceiling.
    pub clipped: [u32; 3],
    pub pixels: u32,
}

impl<T: Transport> Device<T> {
    /// Abort a leftover SCAN so stationary geometry writes stick.
    fn reset_stationary_scan_engine(&mut self) -> Result<()> {
        let a = &mut self.asic;
        a.write(REG_START, 0x00)?;
        a.write(REG_01, CANCEL_REG01)?;
        a.write(REG_02, 0x00)?;
        a.write(REG_CLRCNT, CLRCNT_ALL)?;
        let deadline = a.now() + STATIONARY_IDLE_WAIT;
        while a.now() < deadline {
            let r01 = a.read(REG_01)?;
            let r02 = a.read(REG_02)?;
            let status = a.status()?;
            let idle = status.at_home() && !status.motor_enabled();
            let fixed01 = (r01 | REG_01_SHDAREA) & !REG_01_SCAN & !REG_01_DVDSET;
            if r01 & REG_01_SCAN == 0 && r02 & REG_02_MOTOR_MASK == 0 && idle {
                a.shadow.insert(REG_01, r01);
                a.shadow.insert(REG_02, r02);
                if r01 & REG_01_DVDSET != 0 {
                    a.write(REG_01, fixed01)?;
                }
                return Ok(());
            }
            if r01 & REG_01_SCAN != 0 {
                a.write(REG_01, fixed01)?;
            }
            if r02 & REG_02_MOTOR_MASK != 0 {
                a.write(REG_02, 0x00)?;
            }
            a.sleep(Duration::from_millis(20));
        }
        // Not fatal: the caller retries the strip.
        Ok(())
    }

    fn setup_afe_strip_regs(&mut self, wide: bool) -> Result<()> {
        self.write_sensor_regs(false)?;
        let a = &mut self.asic;
        a.write(REG_DUMMY, tables::AFE_CLOCKS.dummy)?;
        a.write(REG_CLK_A, tables::AFE_CLOCKS.clk_a)?;
        a.write(REG_CLK_B, tables::AFE_CLOCKS.clk_b)?;
        a.write(REG_GPO_A3, 0x01)?;

        let end = if wide { tables::AFE_WIDE_ENDPIXEL } else { tables::AFE_ENDPIXEL };
        a.shadow_set24(REG_LINCNT, 1);
        a.shadow_set16(REG_DPISET, tables::AFE_DPISET);
        a.shadow_set24(REG_STRPIXEL, tables::AFE_STRPIXEL);
        a.shadow_set24(REG_ENDPIXEL, end);
        a.shadow_set24(REG_FEEDL, 1);
        a.shadow_set24(REG_LPERIOD, tables::AFE_LPERIOD);
        a.shadow_set24(REG_EXPOSURE, tables::EXPOSURE);
        a.write(REG_DEPTH_A, DEPTH16_A)?;
        a.write(REG_DEPTH_B, DEPTH16_B)?;

        // No motor.
        a.set(REG_02, 0x00)?;
        let r01 = (a.shadow_get(REG_01) | REG_01_SHDAREA) & !REG_01_SCAN & !REG_01_DVDSET;
        a.set(REG_01, r01)?;

        for (base, len) in [
            (REG_LINCNT, 3),
            (REG_DPISET, 2),
            (REG_STRPIXEL, 3),
            (REG_ENDPIXEL, 3),
            (REG_FEEDL, 3),
            (REG_LPERIOD, 3),
            (REG_EXPOSURE, 3),
        ] {
            for addr in base..base + len {
                let value = a.shadow_get(addr);
                a.write(addr, value)?;
            }
        }
        Ok(())
    }

    /// Start sequence: motor off, CLRCNT, 0x01 from the
    /// shadow (a read-modify-write can pick up SCAN/DVDSET left by the
    /// previous image pass, and then START never fills the buffer), START.
    fn start_stationary_strip(&mut self) -> Result<()> {
        let a = &mut self.asic;
        a.write(REG_02, 0x00)?;
        if a.read(REG_02)? & REG_02_MOTOR_MASK != 0 {
            a.write(REG_02, 0x00)?;
        }
        a.write(REG_CLRCNT, CLRCNT_ALL)?;
        let r01 = (a.shadow_get(REG_01) | REG_01_SHDAREA | REG_01_SCAN) & !REG_01_DVDSET;
        a.set(REG_01, r01)?;
        a.write(REG_START, START_GO)
    }

    /// Poll until strip data is ready. Stationary: HOME and not BUFEMPTY, or a
    /// known ready code. Motorized (white strip): any not-BUFEMPTY.
    fn wait_strip_data(&mut self, timeout: Duration, motorized: bool) -> Result<()> {
        let a = &mut self.asic;
        a.status()?;
        let deadline = a.now() + timeout;
        let mut last = 0xff;
        while a.now() < deadline {
            let status = a.status()?;
            last = a.read(REG_STATUS)?;
            let ready = if motorized {
                !status.buffer_empty()
            } else {
                Status(last).is_stationary_ready_code() || (!status.buffer_empty() && status.at_home())
            };
            if ready {
                return Ok(());
            }
            a.sleep(Duration::from_millis(10));
        }
        let kind = if motorized { "motorized" } else { "stationary" };
        bail!("no {kind} strip data within {timeout:?} (last status {last:#04x})")
    }

    /// One stationary 16-bit AFE strip (planar lines). Does not move the carriage.
    pub fn acquire_afe_strip(&mut self, wide: bool) -> Result<Vec<u8>> {
        let pixels = afe_strip_pixels(wide);
        self.reset_stationary_scan_engine()?;
        self.setup_afe_strip_regs(wide)?;

        let mut started = Err(crate::error::Error::Device("AFE strip start failed".into()));
        for attempt in 0..=STATIONARY_START_RETRIES {
            if attempt > 0 {
                self.reset_stationary_scan_engine()?;
            }
            self.start_stationary_strip()?;
            started = self.wait_strip_data(Duration::from_secs(5), false);
            if started.is_ok() {
                break;
            }
            self.reset_stationary_scan_engine()?;
        }
        started?;

        let data = self.asic.bulk_read(pixels as usize * 6)?;
        let r01 = self.asic.shadow_get(REG_01) & !REG_01_SCAN;
        self.asic.set(REG_01, r01)?;
        Ok(data)
    }

    /// Dark strip: stationary, lamp off. White strip: DVDSET, motor powered.
    fn acquire_shading_strip(&mut self, w: &ShadingWindow, white: bool) -> Result<Vec<u8>> {
        let clocks: PassClocks = if white { w.timing.white } else { w.timing.dark };
        if !white {
            self.reset_stationary_scan_engine()?;
        }
        let a = &mut self.asic;
        a.write(REG_DUMMY, clocks.dummy)?;
        a.write(REG_CLK_A, clocks.clk_a)?;
        a.write(REG_CLK_B, clocks.clk_b)?;
        a.write24(REG_LINCNT, SHADING_LINES)?;
        a.write(REG_DPISET, (w.dpiset >> 8) as u8)?;
        a.write(REG_DPISET + 1, w.dpiset as u8)?;
        a.write24(REG_STRPIXEL, w.strpixel)?;
        a.write24(REG_ENDPIXEL, w.endpixel)?;
        a.write24(REG_FEEDL, 1)?;
        a.write24(REG_LPERIOD, w.timing.lperiod)?;
        a.write24(REG_EXPOSURE, tables::EXPOSURE)?;
        a.write(REG_DEPTH_A, DEPTH16_A)?;
        a.write(REG_DEPTH_B, DEPTH16_B)?;

        let mut r01 = if white {
            // MTRPWR without AGOHOME: the carriage stays out and the
            // positioning feeds start from there.
            a.write(REG_02, REG_02_MTRPWR)?;
            a.write(0x3b, 0x00)?;
            a.write(REG_GPO_A3, 0x00)?;
            (0x22 | REG_01_SHDAREA | REG_01_DVDSET) & !REG_01_SCAN
        } else {
            a.write(REG_02, 0x00)?;
            a.write(REG_GPO_A3, 0x01)?;
            (0x22 | REG_01_SHDAREA) & !REG_01_SCAN & !REG_01_DVDSET
        };
        a.write(REG_01, r01)?;
        a.write(REG_CLRCNT, CLRCNT_ALL)?;
        r01 |= REG_01_SCAN;
        a.write(REG_01, r01)?;
        a.write(REG_START, START_GO)?;

        if let Err(e) = self.wait_strip_data(Duration::from_secs(30), white) {
            self.asic.write(REG_01, r01 & !REG_01_SCAN)?;
            if white {
                self.asic.write(REG_02, 0x00)?;
            }
            return Err(e);
        }
        let size = w.pixels as usize * SHADING_LINES as usize * 6;
        let data = self.asic.bulk_read(size)?;
        // Clear SCAN, then drop motor power (no park).
        self.asic.write(REG_01, r01 & !REG_01_SCAN)?;
        self.asic.write(REG_02, 0x00)?;
        Ok(data)
    }

    /// Per-channel exposure tables of the image pass: 256 u16 words of
    /// exposure / (7200 / asic_dpi), entry 0 from the device tables.
    pub fn upload_image_exposure_tables(&mut self, asic_dpi: u32, exposure: f64) -> Result<()> {
        let oversample = (tables::OPTICAL_DPI / asic_dpi).max(1);
        let body = scaled(tables::EXPOSURE, exposure) / oversample;
        let first = if asic_dpi == tables::CHANNEL_FIRST_OVERRIDE.0 {
            scaled(tables::CHANNEL_FIRST_OVERRIDE.1, exposure)
        } else {
            body + tables::CHANNEL_FIRST_EXTRA
        };
        let words: Vec<u16> = (0..256).map(|k| if k == 0 { first } else { body } as u16).collect();
        let bytes = le_bytes(&words);
        for addr in AHB_CHANNELS {
            self.asic.write_ahb(addr, &bytes)?;
        }
        Ok(())
    }

    /// Motor slope table to both slope slots.
    pub fn upload_slope(&mut self, slope: &[u16]) -> Result<()> {
        let bytes = le_bytes(slope);
        self.asic.write_ahb(AHB_SLOPE_SCAN, &bytes)?;
        self.asic.write_ahb(AHB_SLOPE_FAST, &bytes)
    }

    /// ASIC shading for a colour scan: AFE probes, dark strip, unity table,
    /// lamp on, white strip, measured table. The carriage must be at home.
    pub fn calibrate(&mut self, w: &ShadingWindow, black: BlackReference) -> Result<CalibrationReport> {
        if !self.asic.status_reliable()?.at_home() {
            bail!("calibration needs the carriage at home; power-cycle the scanner and retry");
        }
        self.write_sensor_regs(true)?;

        // Second lamp pulse train, once per boot.
        if self.lamp_boot_sequence_pending {
            self.asic.write(REG_03, REG_03_XPASEL)?;
            self.asic.write(REG_DEPTH_A, DEPTH16_A)?;
            self.set_fe_initial()?;
            self.asic.sleep(Duration::from_millis(190));
            self.asic.write(REG_03, 0x00)?;
            self.asic.sleep(Duration::from_micros(2300));
            self.lamp_pulses(&[0x20, 0x20, 0x30, 0x20, 0x30])?;
            self.lamp_boot_sequence_pending = false;
        }
        let declared = declared_shading_size(w.pixels);
        let level_offs = tables::SHADING_OFFSETS;
        let image_offs = [0, 1, 2].map(|c| (level_offs[c] + tables::IMAGE_OFFSET_DELTA[c]).min(255));
        // Front end codes of the dark and white references.
        // White is read with the standard codes (the image's reach the ADC
        // ceiling in blue on clear film).
        let white_codes = (level_offs, tables::LAMP_GAINS);

        // Cold start: read lamp-on strips once a second until the brightest
        // channel changes < 1% over three readings (5-60 s).
        if self.lamp_warmup_pending {
            self.lamp_on()?;
            self.set_fe_codes(level_offs, tables::LAMP_GAINS)?;
            let mut prev = 0.0;
            let mut stable = 0;
            for i in 0..60 {
                self.asic.sleep(Duration::from_secs(1));
                let peak = self.afe_strip_peak()?;
                log::info!("cold lamp warm-up {}s: peak={peak:.0}", i + 1);
                stable = if prev > 0.0 && (peak - prev).abs() < 0.01 * peak { stable + 1 } else { 0 };
                prev = peak;
                if i >= 4 && stable >= 3 {
                    break;
                }
            }
            self.lamp_warmup_pending = false;
        }

        // Fast slope, then calibration exposure tables (entries 0 and 1).
        self.upload_slope(tables::SLOPE_FAST)?;
        let mut cal = [0u16; 256];
        cal[0] = tables::EXPOSURE as u16;
        cal[1] = tables::EXPOSURE as u16;
        let cal = le_bytes(&cal);
        for addr in AHB_CHANNELS {
            self.asic.write_ahb(addr, &cal)?;
        }

        // AFE probes with the lamp on.
        self.lamp_on()?;
        self.asic.write(0xa7, 0x01)?;
        self.asic.write(0xa9, 0x01)?;
        for (i, &(offs, gains)) in tables::PROBES.iter().enumerate() {
            self.set_fe_codes(offs, gains)?;
            if i == tables::WIDE_PROBE_INDEX {
                self.acquire_afe_strip(true)?;
                continue;
            }
            let m = channel_means_planar(&self.acquire_afe_strip(false)?, afe_strip_pixels(false));
            log::debug!("AFE probe {offs:?} {gains:?}: means={m:.0?}");
        }
        self.set_fe_codes(level_offs, tables::AFE_PROBE_GAINS_AFTER)?;

        // Lamp off; the dark strip starts 0.34 s later.
        self.lamp_off()?;
        self.asic.sleep(Duration::from_millis(340));
        // Standard: one dark, with the dark gains, for both the white strip
        // and the image. Exact: a dark with the white strip's codes (so white
        // is measured exactly) and one with the image's (so black is exact).
        let (white_dark, image_dark) = match black {
            BlackReference::Standard => {
                let dark = self.dark_reference(w, (level_offs, tables::DARK_GAINS))?;
                (dark.clone(), dark)
            }
            BlackReference::Exact => {
                let white_dark = self.dark_reference(w, white_codes)?;
                (white_dark, self.dark_reference(w, (image_offs, tables::LAMP_GAINS))?)
            }
        };

        let unity = pack_shading_table(&white_dark, &vec![[SHADING_GAIN_UNITY; 3]; white_dark.len()], declared)?;

        // Wait for the lamp to be lit and steady (< 2%), at most 10 s; the
        // unity table goes up afterwards since strip data lands in the same RAM.
        self.lamp_on()?;
        self.set_fe_codes(level_offs, tables::LAMP_GAINS)?;
        let mut prev = 0.0;
        for i in 0..20 {
            let peak = self.afe_strip_peak()?;
            log::debug!("relight {i}: peak={peak:.0}");
            if peak > 30000.0 && prev > 0.0 && (peak - prev).abs() < 0.02 * peak {
                break;
            }
            prev = peak;
            self.asic.sleep(Duration::from_millis(500));
        }
        self.reset_stationary_scan_engine()?;
        self.asic.write_ahb(AHB_SHADING, &unity)?;
        self.set_fe_codes(white_codes.0, white_codes.1)?;
        self.upload_image_exposure_tables(w.asic_dpi, 1.0)?;
        let white_raw = self.acquire_shading_strip(w, true)?;
        let white = average_columns(&white_raw, w.pixels, SHADING_LINES);

        let gains = shading_gains(&white, 1.0);
        let report = calibration_report(&image_dark, &white_dark, &white, black);
        log::info!(
            "shading white mean={:.0?} max={:?} clipped={:?}/{}",
            report.white_mean,
            report.white_max,
            report.clipped,
            report.pixels
        );
        let measured = pack_shading_table(&table_dark(&image_dark, &white, black, 1.0), &gains, declared)?;
        self.asic.write_ahb(AHB_SHADING, &measured)?;
        self.asic.write(REG_02, 0x00)?;

        self.set_fe_codes(image_offs, tables::LAMP_GAINS)?;

        // Depth back to 8-bit registers before the feeds.
        self.asic.write(REG_DEPTH_A, 0x17)?;
        self.asic.write(REG_DEPTH_A, 0x1f)?;
        Ok(report)
    }

    /// Re-uploads the shading table for an image pass at `exposure` x the
    /// calibration's: the gains scale by 1/exposure, so output stays
    /// normalized to the clear-film white measured at 1.0.
    pub fn upload_shading_for_exposure(&mut self, cal: &CalibrationReport, exposure: f64) -> Result<()> {
        let gains = shading_gains(&cal.white, exposure);
        let dark = table_dark(&cal.dark, &cal.white, cal.black, exposure);
        let table = pack_shading_table(&dark, &gains, declared_shading_size(cal.pixels))?;
        self.asic.write_ahb(AHB_SHADING, &table)
    }

    /// Lamp-off dark strip with the given front end codes, averaged per column parity.
    fn dark_reference(&mut self, w: &ShadingWindow, codes: ([u16; 3], [u16; 3])) -> Result<Vec<Rgb>> {
        self.set_fe_codes(codes.0, codes.1)?;
        let raw = self.acquire_shading_strip(w, false)?;
        let dark = parity_dark(&average_columns(&raw, w.pixels, SHADING_LINES));
        log::info!("dark {codes:?}: even={:?} odd={:?}", dark[0], dark[dark.len().min(2) - 1]);
        Ok(dark)
    }

    fn afe_strip_peak(&mut self) -> Result<f64> {
        let m = channel_means_planar(&self.acquire_afe_strip(false)?, afe_strip_pixels(false));
        Ok(m.into_iter().fold(0.0, f64::max))
    }
}

pub fn afe_strip_pixels(wide: bool) -> u32 {
    let end = if wide { tables::AFE_WIDE_ENDPIXEL } else { tables::AFE_ENDPIXEL };
    end - tables::AFE_STRPIXEL
}

fn le_bytes(words: &[u16]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn u16_at(data: &[u8], offset: usize) -> u32 {
    u32::from(u16::from_le_bytes([data[offset], data[offset + 1]]))
}

/// Mean R/G/B of a planar 16-bit strip (RRR..GGG..BBB..).
fn channel_means_planar(strip: &[u8], pixels: u32) -> [f64; 3] {
    let plane = pixels as usize * 2;
    [0, 1, 2].map(|c| {
        let sum: u64 = (0..pixels as usize).map(|i| u64::from(u16_at(strip, c * plane + i * 2))).sum();
        sum as f64 / f64::from(pixels)
    })
}

/// Column means of chunky 16-bit RGB strip data.
fn average_columns(raw: &[u8], pixels: u32, lines: u32) -> Vec<Rgb> {
    let row = pixels as usize * 6;
    (0..pixels as usize)
        .map(|x| {
            [0, 1, 2].map(|c| {
                let sum: f64 =
                    (0..lines as usize).map(|y| f64::from(u16_at(raw, y * row + x * 6 + c * 2))).sum();
                (sum / f64::from(lines)).round() as u32
            })
        })
        .collect()
}

/// Dark level per column parity: the CCD's two staggered rows have their own
/// dark level, and a single mean leaves stripes in the shadows at 1440/2400/7200.
fn parity_dark(dark: &[Rgb]) -> Vec<Rgb> {
    let mut acc = [[0.0f64; 3]; 2];
    let mut n = [0usize; 2];
    for (x, px) in dark.iter().enumerate() {
        for c in 0..3 {
            acc[x % 2][c] += f64::from(px[c]);
        }
        n[x % 2] += 1;
    }
    let mean = [0, 1].map(|p| {
        let q = if n[p] > 0 { p } else { 1 - p };
        acc[q].map(|s| (s / n[q].max(1) as f64).round() as u32)
    });
    (0..dark.len()).map(|x| mean[x % 2]).collect()
}

/// Gain per column and channel that maps `white * exposure` to full scale.
fn shading_gains(white: &[Rgb], exposure: f64) -> Vec<Rgb> {
    white
        .iter()
        .map(|px| {
            px.map(|w| {
                let level = (f64::from(w) * exposure).max(1.0);
                let gain = (f64::from(SHADING_GAIN_TARGET) * f64::from(SHADING_GAIN_UNITY) / level).round();
                (gain as u32).clamp(SHADING_GAIN_UNITY / 4, SHADING_GAIN_UNITY * 4)
            })
        })
        .collect()
}

/// Dark values for the shading table. The ASIC outputs
/// (raw - dark) * gain, with gain = 65535 / (white * exposure); subtracting
/// BLACK_PEDESTAL * white * exposure / 65535 less than the true dark leaves
/// black at BLACK_PEDESTAL whatever the exposure.
fn table_dark(dark: &[Rgb], white: &[Rgb], black: BlackReference, exposure: f64) -> Vec<Rgb> {
    match black {
        BlackReference::Standard => dark.to_vec(),
        BlackReference::Exact => dark
            .iter()
            .zip(white)
            .map(|(d, w)| {
                [0, 1, 2].map(|c| {
                    let lift = BLACK_PEDESTAL * f64::from(w[c]) * exposure / 65535.0;
                    (f64::from(d[c]) - lift).round().max(0.0) as u32
                })
            })
            .collect(),
    }
}

/// A timing value scaled by an exposure factor.
pub fn scaled(value: u32, exposure: f64) -> u32 {
    (f64::from(value) * exposure).round() as u32
}

fn declared_shading_size(entries: u32) -> usize {
    let data = entries as usize * 3;
    4 * (data + SHADING_BLOCK_PAD_PAIRS * (data / SHADING_BLOCK_DATA_PAIRS))
}

/// (dark, gain) u16 LE pairs per pixel and channel, two (last dark, 0) pad
/// pairs after every 126 data pairs, zero-filled tail.
fn pack_shading_table(dark: &[Rgb], gain: &[Rgb], declared: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(declared);
    let mut pairs = 0usize;
    let mut last_dark = 0u16;
    for (d, g) in dark.iter().zip(gain) {
        for c in 0..3 {
            if pairs > 0 && pairs.is_multiple_of(SHADING_BLOCK_DATA_PAIRS) {
                for _ in 0..SHADING_BLOCK_PAD_PAIRS {
                    out.extend_from_slice(&last_dark.to_le_bytes());
                    out.extend_from_slice(&0u16.to_le_bytes());
                }
            }
            last_dark = d[c] as u16;
            out.extend_from_slice(&last_dark.to_le_bytes());
            out.extend_from_slice(&(g[c] as u16).to_le_bytes());
            pairs += 1;
        }
    }
    if out.len() > declared {
        bail!("shading payload {} exceeds declared size {declared}", out.len());
    }
    out.resize(declared, 0);
    Ok(out)
}

/// `dark` is the image's dark; `white_dark` the one the white strip was read against.
fn calibration_report(dark: &[Rgb], white_dark: &[Rgb], white: &[Rgb], black: BlackReference) -> CalibrationReport {
    let mut r = CalibrationReport {
        dark: dark.to_vec(),
        white: white.to_vec(),
        black,
        white_min: [u32::MAX; 3],
        pixels: white.len() as u32,
        ..Default::default()
    };
    for (x, px) in white.iter().enumerate() {
        for c in 0..3 {
            r.white_min[c] = r.white_min[c].min(px[c]);
            r.white_max[c] = r.white_max[c].max(px[c]);
            r.white_mean[c] += f64::from(px[c]);
            if px[c] + white_dark[x][c] >= 65500 {
                r.clipped[c] += 1;
            }
        }
    }
    let n = white.len().max(1) as f64;
    r.white_mean = r.white_mean.map(|s| s / n);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shading_size_matches_sane_1200_strip() {
        assert_eq!(declared_shading_size(1724), 21016);
    }
}
