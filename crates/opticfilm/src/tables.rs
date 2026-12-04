//! OpticFilm 8200i SE tables, from SANE's tables_sensor.cpp, tables_model.cpp,
//! tables_frontend.cpp and gl128.cpp (GL128_DEVICE_TABLES).

pub use crate::tables_gen::{BOOT_REGS, SLOPE_FAST, SLOPE_SLOW};

/// Native (optical) resolution of the CCD.
pub const OPTICAL_DPI: u32 = 7200;
pub const MM_PER_INCH: f32 = 25.4;

/// Transparency adapter geometry (tables_model.cpp).
pub const X_OFFSET_TA_MM: f32 = 0.43;
pub const X_SIZE_TA_MM: f32 = 36.58;
pub const Y_SIZE_TA_MM: f32 = 25.0;

/// Color line shift at 7200 dpi (R, G, B).
pub const LD_SHIFT: [u32; 3] = [0, 24, 48];

/// Step type codes for 0xa0 (FULL=0, HALF=1, QUARTER=2, EIGHTH=3).
pub const STEP_HALF: u8 = 1;
pub const STEP_QUARTER: u8 = 2;
/// Both motor profiles use quarter steps; 0xa0 = fast << 3 | scan.
pub const STEP_SELECT: u8 = (STEP_QUARTER << 3) | STEP_QUARTER;

/// Registers set before every acquisition.
/// 0xa5/0xab are the per-resolution pixel clock.
pub const SENSOR_REGS: &[(u16, u8)] = &[
    (0x04, 0x42), (0x05, 0x40), (0x06, 0xf0), (0x0b, 0x4c),
    (0x1c, 0x20), (0x1d, 0x80), (0x1e, 0x20),
    (0x3b, 0x01),
    (0x52, 0x0b), (0x53, 0x0d), (0x54, 0x0f), (0x55, 0x01),
    (0x56, 0x05), (0x57, 0x07),
    (0x5a, 0x31), (0x5b, 0x79),
    (0x70, 0x0a), (0x71, 0x0b), (0x72, 0x0c), (0x73, 0x0d),
    (0x81, 0x40),
    (0x8a, 0x00), (0x8b, 0x00), (0x8c, 0x00), (0x8d, 0x00),
    (0x8e, 0x00), (0x8f, 0x00),
    (0x90, 0x00), (0x91, 0x00), (0x92, 0x00),
    (0x114, 0x80), (0x115, 0x80),
];

/// Set per acquisition pass rather than with the sensor registers.
pub fn is_per_pass_reg(addr: u16) -> bool {
    matches!(addr, 0x03 | 0x37 | 0xa5 | 0xab)
}

/// Per-resolution sensor settings.
#[derive(Debug, Clone, Copy)]
pub struct SensorMode {
    pub dpi: u32,
    /// The ASIC scans at register_dpiset * 6 dpi.
    pub register_dpiset: u32,
    pub output_pixel_offset: u32,
    pub dummy: u8,
    pub lperiod: u32,
    pub pixel_clock: u8,
}

impl SensorMode {
    pub fn asic_dpi(&self) -> u32 {
        self.register_dpiset * 6
    }
    /// Below 600 dpi the ASIC runs at 600 and the host averages pixels.
    pub fn host_downsample(&self) -> u32 {
        (self.asic_dpi() / self.dpi).max(1)
    }
}

const fn mode(dpi: u32, dpiset: u32, offset: u32, dummy: u8, lperiod: u32, clock: u8) -> SensorMode {
    SensorMode {
        dpi,
        register_dpiset: dpiset,
        output_pixel_offset: offset,
        dummy,
        lperiod,
        pixel_clock: clock,
    }
}

pub const SENSOR_MODES: &[SensorMode] = &[
    mode(150, 100, 10, 0x01, 11064, 0x02),
    mode(300, 100, 10, 0x01, 11064, 0x02),
    mode(600, 100, 10, 0x01, 11064, 0x02),
    mode(720, 120, 12, 0x01, 11106, 0x02),
    mode(900, 150, 15, 0x01, 11170, 0x02),
    mode(1200, 200, 20, 0x02, 11277, 0x02),
    mode(1440, 240, 24, 0x02, 11362, 0x02),
    mode(1800, 300, 30, 0x02, 11206, 0x02),
    mode(2400, 400, 40, 0x03, 11703, 0x01),
    mode(3600, 600, 60, 0x04, 13407, 0x01),
    mode(7200, 1200, 120, 0x17, 15963, 0x01),
];

pub fn sensor_mode(dpi: u32) -> Option<&'static SensorMode> {
    SENSOR_MODES.iter().find(|m| m.dpi == dpi)
}

pub const RESOLUTIONS: [u32; 11] = [150, 300, 600, 720, 900, 1200, 1440, 1800, 2400, 3600, 7200];

/// Dummy pixel count and pixel clocks (0x2b, 0xa5, 0xab) of one pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassClocks {
    pub dummy: u8,
    pub clk_a: u8,
    pub clk_b: u8,
}

/// Line timing of one scan: LPERIOD shared by the dark, white and image passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    pub lperiod: u32,
    pub image: PassClocks,
    pub dark: PassClocks,
    pub white: PassClocks,
}

const fn clocks(dummy: u8, clk_a: u8, clk_b: u8) -> PassClocks {
    PassClocks { dummy, clk_a, clk_b }
}

/// Dark-strip clocks where they differ from the image pass, by ASIC dpi.
const DARK_CLOCKS: &[(u32, PassClocks)] = &[(1200, clocks(0x04, 0x01, 0x30)), (1800, clocks(0x04, 0x01, 0x30))];

/// 7200 dpi: line timing by window width (native pixels), LPERIOD = 10851 +
/// width / 2. Wider windows use the sensor entry.
const WIDTH_PROGRAM_DPI: u32 = 7200;
const WIDTH_PROGRAMS: &[(u32, Timing)] = &[
    (1416, Timing { lperiod: 11559, image: clocks(0x03, 1, 1), dark: clocks(0x04, 1, 0x30), white: clocks(0x02, 2, 2) }),
    (2832, Timing { lperiod: 12267, image: clocks(0x05, 1, 1), dark: clocks(0x07, 1, 0x30), white: clocks(0x03, 2, 2) }),
    (5664, Timing { lperiod: 13683, image: clocks(0x09, 1, 1), dark: clocks(0x0d, 1, 0x30), white: clocks(0x09, 1, 1) }),
    (10200, Timing { lperiod: 15951, image: clocks(0x17, 1, 1), dark: clocks(0x17, 1, 0x30), white: clocks(0x0f, 1, 1) }),
];

pub fn timing(mode: &SensorMode, width_native: u32) -> Timing {
    let asic_dpi = mode.asic_dpi();
    if asic_dpi == WIDTH_PROGRAM_DPI
        && let Some((_, t)) = WIDTH_PROGRAMS.iter().find(|(w, _)| width_native <= *w)
    {
        return *t;
    }
    let image = clocks(mode.dummy, mode.pixel_clock, mode.pixel_clock);
    let dark = DARK_CLOCKS
        .iter()
        .find(|(dpi, _)| *dpi == asic_dpi)
        .map_or(image, |(_, c)| *c);
    Timing { lperiod: mode.lperiod, image, dark, white: image }
}

// --- Calibration and motion (GL128_DEVICE_TABLES) --------------------------------

/// Stationary AFE strips: window in native pixels, DPISET, clocks and line period.
pub const AFE_STRPIXEL: u32 = 0x40;
pub const AFE_ENDPIXEL: u32 = 0x240;
pub const AFE_WIDE_ENDPIXEL: u32 = 0x40 + 62268 / 6;
pub const AFE_DPISET: u32 = 1200;
pub const AFE_CLOCKS: PassClocks = clocks(0x04, 0x01, 0x30);
pub const AFE_LPERIOD: u32 = 14000;

/// EXPOSURE (0x7d-0x7f) of every pass and of the calibration exposure tables.
pub const EXPOSURE: u32 = 14000;
/// Image exposure tables: entry 0 = body + this, except at 600 dpi.
pub const CHANNEL_FIRST_EXTRA: u32 = 16;
pub const CHANNEL_FIRST_OVERRIDE: (u32, u32) = (600, 3516);

/// Front end codes per channel: PGA gains (front end registers 2-4) and
/// offsets (5-7, 9-bit sign-magnitude: bit 8 negates).
pub type FeCodes = ([u16; 3], [u16; 3]);

/// Gains of the dark, white and lamp strips.
pub const SHADING_GAINS: [u16; 3] = [39, 32, 39];
/// Offsets of the lamp warm-up, relight and white strips.
pub const LAMP_OFFSETS: [u16; 3] = [56, 69, 61];
/// AFE probes with the lamp on; the third is read over the full width.
pub const PROBES: [FeCodes; 5] = [
    ([0, 0, 0], [128, 128, 128]),
    ([0, 0, 0], [255, 255, 255]),
    ([0, 0, 0], [310, 278, 293]),
    ([39, 32, 39], [128, 128, 128]),
    ([39, 32, 39], [255, 255, 255]),
];
pub const WIDE_PROBE_INDEX: usize = 2;
pub const AFE_PROBE_OFFSETS_AFTER: [u16; 3] = [19, 26, 24];
pub const DARK_OFFSETS: [u16; 3] = [50, 62, 55];
/// Image gains = shading gains + this.
pub const IMAGE_GAIN_DELTA: [u16; 3] = [2, 3, 3];

// --- Infrared pass (pyopticfilm scan/calib_gl128.py) ------------------------------

/// Largest PGA gain code (6 bits) and offset magnitude (8 bits plus sign).
pub const AFE_GAIN_MAX: u16 = 0x3f;
pub const AFE_OFFSET_MAX: i32 = 0xff;
/// Offset codes of the two-point optical-black probe.
pub const AFE_OFFSET_PROBE: [u16; 2] = [0x80, 0xff];
/// Below this many counts per offset step a probe is unusable and the
/// fallback codes stand in for that channel.
pub const AFE_MIN_COUNTS_PER_OFFSET: f64 = 4.0;
/// Shielded columns of the narrow AFE strip used as optical black (of 0-59).
pub const AFE_OPTICAL_BLACK: std::ops::Range<usize> = 2..56;
/// Optical black for the gain measurement (gains 0), and under the IR gains.
pub const IR_PRE_OFFSET_BLACK: f64 = 48.0;
pub const IR_BLACK_TARGET: f64 = 0.0;
/// Wide-strip level per channel that the IR gains aim for.
pub const IR_WHITE_TARGETS: [f64; 3] = [52313.0, 52639.0, 52515.0];
pub const IR_FALLBACK_PRE_OFFSETS: [i32; 3] = [-95, -82, -81];
pub const IR_FALLBACK_OFFSETS: [i32; 3] = [-31, -20, -28];
/// An IR white strip is usable with a mean of at least this, and fewer than
/// IR_WHITE_CLIP_FRACTION of its samples above IR_WHITE_CLIP_LEVEL.
pub const IR_WHITE_MEAN_MIN: f64 = 10000.0;
pub const IR_WHITE_CLIP_LEVEL: u32 = 60000;
pub const IR_WHITE_CLIP_FRACTION: f64 = 0.9;

/// Front end boot values (registers 0x00-0x07).
pub const FE_INITIAL: [u16; 8] = [0x00f8, 0x0080, 0, 0, 0, 0, 0, 0];

/// Motor steps per inch of carriage travel (quarter steps).
pub const STEPS_PER_INCH: u32 = 14400;

/// First positioning feed's set-up registers.
pub const FEED1_REGS: &[(u16, u8)] = &[
    (0x3b, 0x01), (0x04, 0x42), (0x05, 0x48),
    (0xa6, 0x00), (0xa7, 0x00), (0xa8, 0x00), (0xa9, 0x00),
    (0x80, 0x00), (0x81, 0x40), (0x1d, 0x80), (0x1c, 0x20),
    (0xa4, 0x00), (0xaa, 0x00), (0xae, 0x00), (0xaf, 0x7f),
];
pub const FEED2_REGS: &[(u16, u8)] = &[
    (0x1c, 0x20),
    (0x8a, 0x00), (0x8b, 0x00), (0x8c, 0x00), (0x8d, 0x00), (0x8e, 0x00),
    (0x8f, 0x00), (0x90, 0x00), (0x91, 0x00), (0x92, 0x00),
    (0xae, 0x00), (0xaf, 0xff),
];

pub fn reg_value(table: &[(u16, u8)], addr: u16) -> u8 {
    table.iter().find(|(a, _)| *a == addr).map_or(0, |(_, v)| *v)
}

/// Where feed 1 ends: it is cut short (FEEDL=1) when its ramp ends, at a
/// count that varies with USB timing (2294-2346 steps over eight passes).
/// Feed 2 makes up the difference from this, at most FEED2_CORRECTION_MAX
/// steps (~0.2 mm), so every pass reaches the same step.
pub const FEED1_NOMINAL_STEPS: u32 = 2310;
pub const FEED2_CORRECTION_MAX: u32 = 120;

/// Positioning, in motor steps: first feed, second feed to the window top,
/// the window's end, and the furthest line an image pass may end on.
pub const FEED1_STEPS: u32 = 28292;
pub const FEED2_STEPS: u32 = 13128;
pub const WINDOW_END_STEPS: u32 = 27636;
pub const MAX_IMAGE_END_STEPS: u32 = 13560 + 13752;
/// Height of the scan window from FEED2_STEPS to WINDOW_END_STEPS.
pub const WINDOW_HEIGHT_MM: f32 = 25.59;

/// Inactive native pixels at the end of the sensor, before the frame.
pub const OPTICAL_END_INACTIVE: u32 = 96;
