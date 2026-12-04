use std::path::{Path, PathBuf};

use candela::ir::Mode;
use opticfilm::{Area, BlackReference, Infrared, Sampling, ScanRequest};
use serde::{Deserialize, Serialize};

use crate::tone::Tone;

/// Which image of a scan the viewer shows.
#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Source {
    /// As scanned.
    Raw,
    /// After infrared cleanup.
    #[default]
    Processed,
    /// The infrared pass.
    Infrared,
}

impl Source {
    pub const ALL: [Source; 3] = [Self::Raw, Self::Processed, Self::Infrared];

    pub fn label(self) -> &'static str {
        match self {
            Self::Raw => "Raw",
            Self::Processed => "Processed",
            Self::Infrared => "Infrared",
        }
    }
}

/// The viewer setting of earlier versions.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
enum OldDisplay {
    Linear,
    Brightened,
    Negative,
}

/// Infrared dust and scratch removal.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DustRemoval {
    Off,
    /// Divide by the infrared transmission only.
    Attenuate,
    /// Fill every defect from the film around it.
    Fill,
    /// Divide where infrared gets through, fill where it does not.
    Smart,
}

impl DustRemoval {
    pub const ALL: [DustRemoval; 4] = [Self::Off, Self::Smart, Self::Fill, Self::Attenuate];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Attenuate => "Attenuate (experimental)",
            Self::Fill => "Fill",
            Self::Smart => "Smart",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Off => "No infrared pass",
            Self::Attenuate => "Divide out the dimming the infrared measures; opaque specks stay visible",
            Self::Fill => "Fill every infrared mark from the film around it",
            Self::Smart => "Fill dust and scratches with the film's grain; correct faint marks",
        }
    }

    /// The setting a scan was developed with: `mode`, or Off.
    pub fn from_mode(mode: Option<Mode>) -> Self {
        match mode {
            None => Self::Off,
            Some(Mode::Attenuate) => Self::Attenuate,
            Some(Mode::Fill) => Self::Fill,
            Some(Mode::Smart) => Self::Smart,
        }
    }

    pub fn mode(self) -> Option<Mode> {
        match self {
            Self::Off => None,
            Self::Attenuate => Some(Mode::Attenuate),
            Self::Fill => Some(Mode::Fill),
            Self::Smart => Some(Mode::Smart),
        }
    }
}

/// What a front-panel button does.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ButtonAction {
    /// Scan one frame (ignored during a batch).
    ScanOne,
    /// Start a batch; during a batch countdown, scan the next frame now.
    Batch,
    /// Stop a running batch.
    StopBatch,
    Nothing,
}

impl ButtonAction {
    pub const ALL: [ButtonAction; 4] = [Self::ScanOne, Self::Batch, Self::StopBatch, Self::Nothing];

    pub fn label(self) -> &'static str {
        match self {
            Self::ScanOne => "Scan one frame",
            Self::Batch => "Start / advance batch",
            Self::StopBatch => "Stop batch",
            Self::Nothing => "Nothing",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub dpi: u32,
    pub fast: bool,
    pub auto_exposure: bool,
    pub exposure: f64,
    pub headroom: f64,
    pub exact_black: bool,
    /// An infrared pass after each frame, and what to do with it.
    pub dust: DustRemoval,
    /// Resolution of the infrared pass; None for the scan's. Lower is
    /// faster and weaker on the smallest specks.
    pub ir_dpi: Option<u32>,
    /// The scanner's infrared front end codes from the last infrared pass,
    /// so the first one of a session skips their search.
    pub infrared_frontend: Option<([u16; 3], [u16; 3])>,
    /// What the scanner reads: left, top, width, height in mm, in the film
    /// holder's frame, within `Area::MAX`.
    pub scan_area: [f32; 4],
    /// The processed file's edges: the scan's, the exposed frame found in
    /// it (`crop_margin_mm` inside it; negative: outside, keeping some
    /// border), or `manual_crop` (as `scan_area`).
    pub output_crop: CropMode,
    pub crop_margin_mm: f32,
    pub manual_crop: [f32; 4],
    /// What the viewer shows, and whether inverted (a negative preview).
    pub source: Source,
    pub invert: bool,
    /// Aligning the infrared by hand: its detections as bright red marks
    /// rather than the infrared image itself.
    pub align_red: bool,
    /// Gamma of the processed file: 1.0 (linear, the default), 1.8 or 2.2.
    pub save_gamma: f64,
    /// Files written per frame: the scan after infrared cleanup (at
    /// `save_gamma`), the scan as scanned (linear) and the infrared pass.
    pub processed: OutputFile,
    pub raw: OutputFile,
    pub infrared: OutputFile,
    /// The folder all output goes in; each file's name may add subfolders.
    pub output_dir: PathBuf,
    /// The `{n}` of the next frame, shared by its files.
    pub next_number: u32,
    pub batch_frames: u32,
    pub batch_delay_s: f64,
    /// A sound as each frame of a batch is captured (before it parks), to
    /// move the carrier on.
    pub batch_tone: bool,
    pub tone: Tone,
    /// A sound when a batch has scanned all its frames.
    pub done_tone: bool,
    pub done_sound: Tone,
    pub quickscan: ButtonAction,
    pub intelliscan: ButtonAction,
    /// Settings of earlier versions, read once by `migrate`.
    #[serde(rename = "name", skip_serializing, deserialize_with = "present")]
    old_name: Option<String>,
    #[serde(rename = "save_infrared", skip_serializing, deserialize_with = "present")]
    old_save_infrared: Option<bool>,
    #[serde(rename = "display", skip_serializing, deserialize_with = "present")]
    old_display: Option<OldDisplay>,
    #[serde(rename = "use_crop", skip_serializing, deserialize_with = "present")]
    old_use_crop: Option<bool>,
    #[serde(rename = "crop", skip_serializing, deserialize_with = "present")]
    old_crop: Option<[f32; 4]>,
    #[serde(rename = "overscan", skip_serializing, deserialize_with = "present")]
    old_overscan: Option<bool>,
    #[serde(rename = "auto_crop", skip_serializing, deserialize_with = "present")]
    old_auto_crop: Option<bool>,
}

/// How the processed file is cropped.
#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CropMode {
    /// To the scan area.
    #[default]
    Off,
    /// To the exposed frame found in the scan.
    Auto,
    /// To a rectangle set by hand.
    Manual,
}

impl CropMode {
    pub const ALL: [CropMode; 3] = [Self::Off, Self::Auto, Self::Manual];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Auto => "Auto",
            Self::Manual => "Manual",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Off => "The processed file is the whole scan area",
            Self::Auto => "Crop to the exposed frame: inside the holder, and any unexposed film beside the frame",
            Self::Manual => "Crop to a rectangle drawn on the image or entered below",
        }
    }
}

/// `[left, top, width, height]` in mm as an `Area`, kept within `Area::MAX`
/// and at least `min` mm across.
pub fn clamp_area([l, t, w, h]: [f32; 4], min: f32) -> [f32; 4] {
    let max = Area::MAX;
    let (w, h) = (w.clamp(min, max.width), h.clamp(min, max.height));
    let l = l.clamp(max.left, max.left + max.width - w);
    let t = t.clamp(max.top, max.top + max.height - h);
    [l, t, w, h]
}

/// A field saved as a plain value, read as Some (absent: None, by default).
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// Where and under what name one kind of file is written.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputFile {
    pub enabled: bool,
    /// File name template, see `NAME_HELP`, in the output folder; ".tif"
    /// is added.
    pub name: String,
    /// Its own folder, in earlier versions: read once by `migrate`.
    #[serde(rename = "dir", skip_serializing, deserialize_with = "present")]
    old_dir: Option<PathBuf>,
}

impl Default for OutputFile {
    fn default() -> Self {
        Self { enabled: false, name: "scan-{n:04}".into(), old_dir: None }
    }
}

impl OutputFile {
    fn named(enabled: bool, kind: &str) -> Self {
        let mut out = Self { enabled, ..Default::default() };
        out.name = with_kind(&out.name, kind);
        out
    }

    /// The file's name for frame `frame` numbered `number`, relative to the
    /// output folder: a `/` in the template makes subfolders.
    pub fn relative(&self, number: u32, frame: u32, dpi: u32) -> String {
        format!("{}.tif", render_name(&self.name, number, frame, dpi).trim_start_matches('/'))
    }

    /// The file for frame `frame` numbered `number`, in `dir`. Subfolders
    /// are made when it is written.
    pub fn path(&self, dir: &Path, number: u32, frame: u32, dpi: u32) -> PathBuf {
        dir.join(self.relative(number, frame, dpi))
    }

    /// Whether the name changes with the number.
    fn numbered(&self) -> bool {
        self.name.contains("{n}") || self.name.contains("{n:")
    }
}

pub const NAME_HELP: &str = "Tokens: {n} sequence number, {n:04} zero-padded, {frame} frame within a batch, \
{date} YYYY-MM-DD, {time} HHMMSS, {dpi}. A / makes a subfolder (e.g. {date}/scan-{n:04}), created when \
saving. \".tif\" is added.";

/// `name` for another kind of file: `-kind` before the number, so each
/// kind sorts together (scan-{n:04} -> scan-raw-{n:04}); at the end when
/// there is no number.
fn with_kind(name: &str, kind: &str) -> String {
    if kind.is_empty() {
        return name.to_owned();
    }
    match name.find("{n") {
        Some(at) => {
            let (head, number) = name.split_at(at);
            match head.strip_suffix(['-', '_', ' ']) {
                Some(stem) => format!("{stem}-{kind}{}{number}", &head[stem.len()..]),
                None => format!("{head}{kind}-{number}"),
            }
        }
        None => format!("{name}-{kind}"),
    }
}

impl Default for Settings {
    fn default() -> Self {
        let f = Area::FULL_FRAME;
        Self {
            dpi: 3600,
            fast: true,
            auto_exposure: false,
            exposure: 1.0,
            headroom: 0.9,
            exact_black: false,
            dust: DustRemoval::Off,
            ir_dpi: None,
            infrared_frontend: None,
            scan_area: [Area::MAX.left, Area::MAX.top, Area::MAX.width, Area::MAX.height],
            output_crop: CropMode::Off,
            crop_margin_mm: 0.2,
            manual_crop: [1.0, 0.5, f.width - 2.0, f.height - 1.0],
            source: Source::Processed,
            invert: false,
            align_red: true,
            save_gamma: 1.0,
            processed: OutputFile::named(true, ""),
            raw: OutputFile::named(false, "raw"),
            infrared: OutputFile::named(false, "ir"),
            output_dir: std::env::var_os("HOME")
                .map_or_else(|| PathBuf::from("."), PathBuf::from)
                .join("Pictures")
                .join("Candela"),
            next_number: 1,
            batch_frames: 6,
            batch_delay_s: 10.0,
            batch_tone: true,
            tone: Tone::Glass,
            done_tone: true,
            done_sound: Tone::Hero,
            quickscan: ButtonAction::ScanOne,
            intelliscan: ButtonAction::Batch,
            old_name: None,
            old_save_infrared: None,
            old_display: None,
            old_use_crop: None,
            old_crop: None,
            old_overscan: None,
            old_auto_crop: None,
        }
    }
}

impl Settings {
    pub fn area(&self) -> Area {
        let [left, top, width, height] = clamp_area(self.scan_area, 0.0);
        Area { left, top, width, height }
    }

    pub fn request(&self) -> ScanRequest {
        ScanRequest {
            dpi: self.dpi,
            area: self.area(),
            sampling: if self.fast { Sampling::Single } else { Sampling::Double },
            exposure: self.exposure,
            black: if self.exact_black { BlackReference::Exact } else { BlackReference::Standard },
            infrared: self.dust.mode().map(|_| Infrared {
                dpi: self.infrared_dpi(),
                sampling: Sampling::Single,
            }),
        }
    }

    /// The infrared pass's resolution: `ir_dpi`, at most the scan's.
    pub fn infrared_dpi(&self) -> u32 {
        self.ir_dpi.map_or(self.dpi, |d| d.min(self.dpi))
    }

    pub fn button_action(&self, button: opticfilm::Button) -> ButtonAction {
        match button {
            opticfilm::Button::QuickScan => self.quickscan,
            opticfilm::Button::IntelliScan => self.intelliscan,
        }
    }

    /// Settings saved by earlier versions carried over: one name for all
    /// files; then a folder per kind of file, of which the processed
    /// scan's is kept for all.
    pub fn migrate(&mut self) {
        let dirs = [&mut self.processed, &mut self.raw, &mut self.infrared].map(|o| o.old_dir.take());
        if let [Some(dir), ..] = dirs {
            self.output_dir = dir;
        }
        if let Some(name) = self.old_name.take() {
            self.processed.name = name.clone();
            self.raw.name = with_kind(&name, "raw");
            self.infrared.name = with_kind(&name, "ir");
        }
        if let Some(on) = self.old_save_infrared.take() {
            self.infrared.enabled = on;
        }
        if let Some(display) = self.old_display.take() {
            self.invert = display == OldDisplay::Negative;
        }
        // A crop scanned only that area; without one, the window was
        // scanned, with or without the overscan.
        let old_crop = self.old_crop.take();
        match (self.old_use_crop.take(), old_crop, self.old_overscan.take()) {
            (Some(true), Some(crop), _) => self.scan_area = crop,
            (_, _, Some(false)) => {
                let f = Area::FULL_FRAME;
                self.scan_area = [f.left, f.top, f.width, f.height];
            }
            _ => {}
        }
        if let Some(crop) = old_crop {
            self.manual_crop = crop;
        }
        if self.old_auto_crop.take() == Some(true) {
            self.output_crop = CropMode::Auto;
        }
    }

    /// The outputs that will be written, with the infrared only when there
    /// is an infrared pass.
    pub fn enabled_outputs(&self) -> Vec<&OutputFile> {
        let infrared = self.dust != DustRemoval::Off;
        [(&self.processed, true), (&self.raw, true), (&self.infrared, infrared)]
            .into_iter()
            .filter(|(o, on)| o.enabled && *on)
            .map(|(o, _)| o)
            .collect()
    }

    /// The number for the next frame: `next_number`, advanced past numbers
    /// any enabled output's file exists for; the counter moves on past it.
    pub fn take_number(&mut self, frame: u32) -> u32 {
        let outputs = self.enabled_outputs();
        // Names without a number repeat for every frame: written over.
        let numbered = outputs.iter().any(|o| o.numbered());
        let mut number = self.next_number;
        while numbered && outputs.iter().any(|o| o.path(&self.output_dir, number, frame, self.dpi).exists()) {
            number += 1;
        }
        self.next_number = number + 1;
        number
    }
}

/// Expands `{n}`, `{n:0W}`, `{frame}`, `{frame:0W}`, `{date}`, `{time}`, `{dpi}`.
/// Unknown tokens are left as written; a `/` is kept, for subfolders.
pub fn render_name(template: &str, number: u32, frame: u32, dpi: u32) -> String {
    let now = chrono::Local::now();
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        let token = &rest[open + 1..open + close];
        let (name, width) = match token.split_once(":0") {
            Some((n, w)) => (n, w.parse::<usize>().ok()),
            None => (token, None),
        };
        let number_token = |v: u32| match width {
            Some(w) => format!("{v:0w$}"),
            None => v.to_string(),
        };
        match name {
            "n" => out.push_str(&number_token(number)),
            "frame" => out.push_str(&number_token(frame)),
            "date" => out.push_str(&now.format("%Y-%m-%d").to_string()),
            "time" => out.push_str(&now.format("%H%M%S").to_string()),
            "dpi" => out.push_str(&dpi.to_string()),
            _ => out.push_str(&rest[open..=open + close]),
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    // '/' separates subfolders; ':' is the separator Finder shows as '/'.
    out.replace(':', "-")
}

#[cfg(test)]
mod tests {
    use super::{Settings, render_name};

    #[test]
    fn infrared_is_at_most_the_scan_resolution() {
        let mut s = Settings { dpi: 3600, ir_dpi: None, ..Default::default() };
        assert_eq!(s.infrared_dpi(), 3600);
        s.ir_dpi = Some(600);
        assert_eq!(s.infrared_dpi(), 600);
        s.dpi = 300;
        assert_eq!(s.infrared_dpi(), 300);
    }

    #[test]
    fn earlier_output_settings_carry_over() {
        let mut s: Settings =
            ron::from_str(r#"(output_dir: "/x", name: "roll-{n}", save_infrared: true, display: Negative)"#).unwrap();
        s.migrate();
        assert_eq!(s.output_dir, std::path::Path::new("/x"));
        assert_eq!(s.infrared.name, "roll-ir-{n}");
        assert!(s.processed.enabled && !s.raw.enabled && s.infrared.enabled);
        assert!(s.invert);
        assert_eq!(s.processed.path(&s.output_dir, 7, 1, 3600), std::path::Path::new("/x/roll-7.tif"));
        // A folder per kind of file: the processed scan's for all.
        let mut dirs: Settings =
            ron::from_str(r#"(processed: (enabled: true, dir: "/p", name: "a"), raw: (dir: "/r"))"#).unwrap();
        dirs.migrate();
        assert_eq!(dirs.output_dir, std::path::Path::new("/p"));
        // A scanned crop becomes the scan area.
        let mut area: Settings =
            ron::from_str("(use_crop: true, crop: (2.0, 1.0, 30.0, 20.0), auto_crop: false)").unwrap();
        area.migrate();
        assert_eq!(area.scan_area, [2.0, 1.0, 30.0, 20.0]);
        assert!(area.output_crop == super::CropMode::Off);
    }

    #[test]
    fn kind_goes_before_the_number() {
        assert_eq!(super::with_kind("scan-{n:04}", "raw"), "scan-raw-{n:04}");
        assert_eq!(super::with_kind("roll7_{n}", "ir"), "roll7-ir_{n}");
        assert_eq!(super::with_kind("{n:04}", "raw"), "raw-{n:04}");
        assert_eq!(super::with_kind("frame", "ir"), "frame-ir");
        assert_eq!(super::with_kind("scan-{n}", ""), "scan-{n}");
    }

    #[test]
    fn names_can_make_subfolders() {
        let out = super::OutputFile { enabled: true, name: "/roll7/{dpi}/scan-{n:03}".into(), old_dir: None };
        assert_eq!(out.path(std::path::Path::new("/x"), 5, 1, 3600), std::path::Path::new("/x/roll7/3600/scan-005.tif"));
    }

    #[test]
    fn tokens() {
        assert_eq!(render_name("roll7-{n:03}", 5, 1, 3600), "roll7-005");
        assert_eq!(render_name("{dpi}dpi_{frame}_{n}", 12, 3, 1200), "1200dpi_3_12");
        assert_eq!(render_name("x{unknown}", 1, 1, 1), "x{unknown}");
    }
}
