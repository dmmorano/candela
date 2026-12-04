//! Carriage motion: the positioning feed pair and the end-of-scan park
//! (gl128.cpp gl128_position_for_image(), gl128_wait_feed_done(),
//! gl128_stop_motor()). There is no standalone home seek: the carriage parks
//! with AGOHOME at the end of every image pass, and a power cycle homes it.

use std::time::Duration;

use crate::device::Device;
use crate::error::{Result, bail};
use crate::geometry::{self, Session};
use crate::regs::*;
use crate::tables::{self, reg_value};
use crate::usb::Transport;

const FEED_TIMEOUT: Duration = Duration::from_secs(30);
const PARK_TIMEOUT: Duration = Duration::from_secs(60);
const MOTOR_STOP_TIMEOUT: Duration = Duration::from_secs(2);

impl<T: Transport> Device<T> {
    /// Feeds the carriage from where the white strip left it to the top of
    /// the scan window (feed2_steps). Lamp on first: the feeds give it ~3 s.
    pub fn position_for_image(&mut self, session: &Session, feed2_steps: u32) -> Result<()> {
        log::debug!("positioning feeds {} then {feed2_steps} steps", tables::FEED1_STEPS);
        self.lamp_on()?;
        // Includes the system/motor clock (0x0b) and motor watchdog (0x1e).
        self.write_sensor_regs(true)?;
        self.asic.write(REG_01, 0x22)?;
        self.asic.write(REG_02, 0x78)?;

        let b = |v: u32, shift: u32| (v >> shift) as u8;
        let f1 = |addr| reg_value(tables::FEED1_REGS, addr);
        let f2 = |addr| reg_value(tables::FEED2_REGS, addr);
        let dpiset = session.mode.register_dpiset;
        let clock = session.mode.pixel_clock;
        let (start, end, steps, exp) =
            (session.pixel_startx, session.pixel_endx, tables::FEED1_STEPS, tables::EXPOSURE);

        // Feed 1.
        let feed1: [(u16, u8); 33] = [
            (0x3b, f1(0x3b)), (0x01, 0x22), (0x04, f1(0x04)), (0x05, f1(0x05)),
            (0x3d, b(steps, 16)), (0x3e, b(steps, 8)), (0x3f, b(steps, 0)),
            (0xa6, f1(0xa6)), (0xa7, f1(0xa7)), (0xa8, f1(0xa8)), (0xa9, f1(0xa9)),
            (0x7d, b(exp, 16)), (0x7e, b(exp, 8)), (0x7f, b(exp, 0)),
            (0x80, f1(0x80)), (0x81, f1(0x81)),
            (0x82, b(start, 16)), (0x83, b(start, 8)), (0x84, b(start, 0)),
            (0x85, b(end, 16)), (0x86, b(end, 8)), (0x87, b(end, 0)),
            (0x2c, b(dpiset, 8)), (0x2d, b(dpiset, 0)), (0x1d, f1(0x1d)), (0x1c, f1(0x1c)),
            (0xa4, f1(0xa4)), (0xa5, clock),
            (0xaa, f1(0xaa)), (0xab, clock),
            (0x02, 0x18), (0xae, f1(0xae)), (0xaf, f1(0xaf)),
        ];
        for (addr, value) in feed1 {
            self.asic.write(addr, value)?;
        }
        // Feed 2's motor registers, `steps` long.
        let feed2_regs = |steps: u32| -> [(u16, u8); 20] {
            [
                (0x02, 0x18),
                (0x3d, b(steps, 16)), (0x3e, b(steps, 8)), (0x3f, b(steps, 0)),
                (0x02, 0x18),
                (0x7d, b(exp, 16)), (0x7e, b(exp, 8)), (0x7f, b(exp, 0)),
                (0x1c, f2(0x1c)),
                (0x8a, f2(0x8a)), (0x8b, f2(0x8b)), (0x8c, f2(0x8c)), (0x8d, f2(0x8d)),
                (0x8e, f2(0x8e)), (0x8f, f2(0x8f)), (0x90, f2(0x90)), (0x91, f2(0x91)),
                (0x92, f2(0x92)),
                (0xae, f2(0xae)), (0xaf, f2(0xaf)),
            ]
        };
        self.upload_slope(tables::SLOPE_SLOW)?;
        self.asic.write(REG_START, START_GO)?;
        // The probe reports 0x04 when the slow ramp ends (~2200 steps in), not
        // when the feed is done; FEEDL=1 then cuts feed 1 short and the
        // carriage decelerates for ~100 ms.
        self.wait_feed_done(steps)?;
        let cut_at = self.asic.feed_steps()?;
        self.asic.write(REG_02, 0x08)?;
        self.asic.write24(REG_FEEDL, 1)?;
        // Feed 2 starts from rest: a START while the carriage is still
        // decelerating is sometimes dropped, and the image then lands ~23 mm
        // short.
        self.wait_motor_stopped()?;
        // Where feed 1 really ended varies with when FEEDL=1 lands; feed 2
        // makes up the difference, so the pass starts on the same step
        // whatever it was (and the infrared pass on the color pass's rows).
        let feed1 = self.asic.feed_steps()?;
        let correction = i64::from(tables::FEED1_NOMINAL_STEPS) - i64::from(feed1);
        let corrected = i64::from(feed2_steps) + correction;
        let feed2_steps = match u32::try_from(corrected) {
            Ok(steps) if correction.unsigned_abs() <= u64::from(tables::FEED2_CORRECTION_MAX)
                && geometry::fits_travel(session, steps) => steps,
            _ => {
                log::warn!("feed 1 ended at {feed1} steps, too far from {}: feed 2 not corrected", tables::FEED1_NOMINAL_STEPS);
                feed2_steps
            }
        };

        // Feed 2 to the top of the crop.
        for (addr, value) in feed2_regs(feed2_steps) {
            self.asic.write(addr, value)?;
        }
        self.upload_slope(tables::SLOPE_FAST)?;
        self.asic.write(REG_START, START_GO)?;
        self.wait_feed_done(feed2_steps)?;
        log::info!(
            "positioning: feed 1 {feed1} steps (cut at {cut_at} of {steps}), feed 2 {} of {feed2_steps} \
             (corrected by {:+})",
            self.asic.feed_steps()?,
            i64::from(feed2_steps) - (corrected - correction)
        );

        let end_status = self.asic.status_reliable()?;
        log::debug!("positioned (home={} motor={})", end_status.at_home(), end_status.motor_enabled());
        Ok(())
    }

    /// Wait for a feed: first MOTORENB, then after a minimum run time the feed
    /// probe reads 0x04 or FEEDFSH with MOTORENB clear.
    fn wait_feed_done(&mut self, steps: u32) -> Result<()> {
        let expected = f64::from(steps) / f64::from(tables::FEED1_STEPS) * 0.9;
        let min_motion = Duration::from_secs_f64(expected.clamp(0.05, 0.25));
        let t0 = self.asic.now();
        let deadline = t0 + FEED_TIMEOUT;
        let mut motion_at = None;
        while self.asic.now() < deadline {
            let probe = self.asic.feed_probe()?;
            let st = self.asic.status_reliable()?;
            match motion_at {
                None if st.motor_enabled() => motion_at = Some(self.asic.now()),
                Some(t) if self.asic.now() - t >= min_motion
                    && (probe == FEED_PROBE_DONE || (st.feeding_finished() && !st.motor_enabled())) =>
                {
                    return Ok(());
                }
                _ => {}
            }
            self.asic.sleep(Duration::from_millis(50));
        }
        // Timeout: clear SCAN and drop motor power (no park).
        let r01 = self.asic.read(REG_01)?;
        self.asic.write(REG_01, r01 & !REG_01_SCAN)?;
        let r02 = self.asic.read(REG_02)?;
        self.asic.write(REG_02, r02 & !REG_02_MTRPWR)?;
        bail!(
            "feed of {steps} steps did not finish within {FEED_TIMEOUT:?} (motion seen: {})",
            motion_at.is_some()
        )
    }

    fn wait_motor_stopped(&mut self) -> Result<()> {
        let t0 = self.asic.now();
        while self.asic.now() - t0 < MOTOR_STOP_TIMEOUT {
            if !self.asic.status()?.motor_enabled() {
                log::debug!("motor stopped after {:?}", self.asic.now() - t0);
                return Ok(());
            }
            self.asic.sleep(Duration::from_millis(5));
        }
        bail!("motor still running {MOTOR_STOP_TIMEOUT:?} after ending feed 1")
    }

    /// End or abort an image pass. With AGOHOME armed: lamp
    /// strobe, 0x01=0x22, second strobe, wait for the park. Without AGOHOME:
    /// clear SCAN only.
    pub fn stop_motor(&mut self) -> Result<()> {
        let r02 = self.asic.shadow_get(REG_02);
        if r02 & REG_02_AGOHOME != 0 {
            for v in [0x30, 0x20] {
                self.asic.write(REG_03, v)?;
            }
            self.asic.set(REG_01, 0x22)?;
            for v in [0x10, 0x00, 0x20, 0x30, 0x20, 0x30] {
                self.asic.write(REG_03, v)?;
            }
            self.wait_until_home()?;
            // Stops a second call from strobing and waiting again.
            self.asic.shadow.insert(REG_02, r02 & !REG_02_AGOHOME);
        } else {
            let r01 = self.asic.shadow_get(REG_01) & !REG_01_SCAN;
            self.asic.set(REG_01, r01)?;
        }
        Ok(())
    }

    fn wait_until_home(&mut self) -> Result<()> {
        let deadline = self.asic.now() + PARK_TIMEOUT;
        while self.asic.now() < deadline {
            let st = self.asic.status_reliable()?;
            if st.at_home() && !st.motor_enabled() {
                return Ok(());
            }
            self.asic.sleep(Duration::from_millis(50));
        }
        bail!("carriage did not reach home within {PARK_TIMEOUT:?}")
    }
}
