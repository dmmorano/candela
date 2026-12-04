//! Device state, boot, lamp and front end (gl128.cpp asic_boot(), set_fe(),
//! lamp helpers).

use std::time::Duration;

use crate::asic::Asic;
use crate::error::Result;
use crate::regs::*;
use crate::tables::{self, FE_INITIAL};
use crate::usb::Transport;

pub struct Device<T: Transport> {
    pub asic: Asic<T>,
    /// Analog front end registers 0x00-0x07 (gains at 2-4, offsets at 5-7).
    pub frontend: [u16; 8],
    /// A second lamp pulse train runs once per boot, before the first strip.
    pub lamp_boot_sequence_pending: bool,
    /// After a power cycle the lamp needs to warm up before calibration.
    pub lamp_warmup_pending: bool,
    /// The light `lamp_on` switches on.
    pub light: Light,
    /// The infrared front end's gains and offsets, once searched for.
    pub infrared_codes: Option<([u16; 3], [u16; 3])>,
}

/// Light source of a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Light {
    White,
    Infrared,
}

impl<T: Transport> Device<T> {
    pub fn new(usb: T) -> Self {
        Self {
            asic: Asic::new(usb),
            frontend: FE_INITIAL,
            lamp_boot_sequence_pending: false,
            lamp_warmup_pending: false,
            light: Light::White,
            infrared_codes: None,
        }
    }

    /// Power-on/open initialization (sanei_genesys_asic_init + asic_boot), then
    /// the front end boot values.
    pub fn init(&mut self) -> Result<()> {
        // PWRBIT-style check on 0x06: set once the scanner has been booted
        // since power-on.
        let cold = self.asic.read(0x06)? & 0x10 == 0;
        self.boot(cold)?;
        self.set_fe_initial()
    }

    fn boot(&mut self, cold: bool) -> Result<()> {
        for &(addr, value) in tables::BOOT_REGS {
            let value = if addr == REG_STEP_SELECT { tables::STEP_SELECT } else { value };
            self.asic.set(addr, value)?;
        }
        self.asic.shadow.insert(REG_01, 0x22);

        // Clock set-up, then start-up registers.
        // Without it every level is ~1.25x and the white strip clips.
        self.asic.write_0x8c(0x10, 0x0c)?;
        self.asic.write_0x8c(0x13, 0x0c)?;
        for (addr, value) in [(0x0b, 0x44), (0x13, 0x0f), (0x0b, 0x4c)] {
            self.asic.set(addr, value)?;
        }

        // First lamp pulse train, the front end boot values, the two boot
        // blobs, depth writes, then 55 ms after the lamp went off the rest of
        // the train. Without it 0x03=0x20 does not switch the lamp off after
        // a power cycle and the dark reference is lit.
        self.lamp_pulses(&[0x10, 0x00])?;
        let lamp_off_at = self.asic.now();
        for (addr, &value) in FE_INITIAL.iter().enumerate() {
            self.asic.write_fe(addr as u8, value)?;
        }
        let blob_a = [0u8; 34];
        let mut blob_b = [0u8; 34];
        blob_b[32] = 0x33;
        self.asic.write_ahb(0x000f_ff00, &blob_a)?;
        self.asic.write_ahb(0x000f_ff01, &blob_b)?;
        self.asic.write(REG_DEPTH_A, 0x07)?;
        self.asic.write(REG_DEPTH_A, 0x07)?;
        self.asic.sleep(Duration::from_millis(23));
        self.asic.write(REG_DEPTH_A, 0x17)?;
        self.asic.write(REG_DEPTH_A, 0x1f)?;
        let until = lamp_off_at + Duration::from_millis(55);
        let now = self.asic.now();
        if until > now {
            self.asic.sleep(until - now);
        }
        self.lamp_pulses(&[0x20, 0x30, 0x20, 0x30])?;

        // 65 ms later the clock set-up again, and 0x13 back to its boot value.
        self.asic.sleep(Duration::from_millis(65));
        self.asic.write_0x8c(0x10, 0x0c)?;
        self.asic.write_0x8c(0x13, 0x0c)?;
        self.asic.set(0x13, 0x08)?;

        self.lamp_boot_sequence_pending = true;
        self.lamp_warmup_pending = cold;
        Ok(())
    }

    /// Writes the front end registers 0x00-0x07.
    pub fn write_frontend(&mut self) -> Result<()> {
        for (addr, value) in self.frontend.into_iter().enumerate() {
            self.asic.write_fe(addr as u8, value)?;
        }
        Ok(())
    }

    pub fn set_fe_initial(&mut self) -> Result<()> {
        self.frontend = FE_INITIAL;
        self.write_frontend()
    }

    pub fn set_fe_codes(&mut self, gains: [u16; 3], offsets: [u16; 3]) -> Result<()> {
        self.frontend[2..5].copy_from_slice(&gains);
        self.frontend[5..8].copy_from_slice(&offsets);
        self.write_frontend()
    }

    /// The selected light on: the white lamp (0x03 LAMPPWR), or the infrared
    /// LED (0x37 bit 2) with the white lamp off.
    pub fn lamp_on(&mut self) -> Result<()> {
        match self.light {
            Light::White => {
                self.asic.set(REG_03, REG_03_XPASEL | REG_03_LAMPPWR)?;
                self.ir_led(false)
            }
            Light::Infrared => {
                self.asic.set(REG_03, REG_03_XPASEL)?;
                self.ir_led(true)
            }
        }
    }

    /// White lamp and infrared LED off. 0x37 is written only to clear the
    /// LED: writing it as well keeps the white lamp lit.
    pub fn lamp_off(&mut self) -> Result<()> {
        self.asic.set(REG_03, REG_03_XPASEL)?;
        self.ir_led(false)
    }

    /// Back to the white lamp after an infrared pass.
    pub fn select_white_light(&mut self) -> Result<()> {
        self.light = Light::White;
        self.ir_led(false)
    }

    /// Sets or clears the infrared LED bit of 0x37, writing only on a change.
    fn ir_led(&mut self, on: bool) -> Result<()> {
        let r37 = self.asic.shadow_get(REG_IR);
        let want = if on { r37 | REG_IR_LED } else { r37 & !REG_IR_LED };
        if want != r37 {
            self.asic.set(REG_IR, want)?;
        }
        Ok(())
    }

    /// Lamp control pulses on 0x03, 1.5 ms apart. The lamp driver keeps the
    /// state they set until the next power cycle.
    pub fn lamp_pulses(&mut self, values: &[u8]) -> Result<()> {
        for (i, &v) in values.iter().enumerate() {
            if i > 0 {
                self.asic.sleep(Duration::from_micros(1500));
            }
            self.asic.write(REG_03, v)?;
        }
        if let Some(&last) = values.last() {
            self.asic.shadow.insert(REG_03, last);
        }
        Ok(())
    }

    /// Sensor timing registers, except the per-pass ones; optionally shadowed.
    pub fn write_sensor_regs(&mut self, shadow: bool) -> Result<()> {
        for &(addr, value) in tables::SENSOR_REGS {
            if tables::is_per_pass_reg(addr) {
                continue;
            }
            if shadow {
                self.asic.set(addr, value)?;
            } else {
                self.asic.write(addr, value)?;
            }
        }
        Ok(())
    }

    /// Back to the default step types (single sampling uses half steps).
    pub fn restore_step_select(&mut self) -> Result<()> {
        self.asic.set(REG_STEP_SELECT, tables::STEP_SELECT)
    }

    /// Lamp off and release (sane_close()).
    pub fn close(&mut self) -> Result<()> {
        self.asic.write(REG_03, 0x00)
    }
}
