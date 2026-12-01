use std::path::PathBuf;

use opticfilm::{Area, BlackReference, Sampling, ScanRequest};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Display {
    /// The linear scan values as they are.
    Linear,
    /// Gamma 2.2: how a gamma 2.2 file looks.
    Brightened,
    /// Quick negative inversion: film base removed per channel, density stretched.
    Negative,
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
    /// Scan above the standard window (OVERSCAN_TOP_MM) when not cropping.
    pub overscan: bool,
    pub use_crop: bool,
    /// left, top, width, height in mm, in the film holder's frame.
    pub crop: [f32; 4],
    pub display: Display,
    /// Gamma of the saved TIFFs: 1.0 (linear, the default), 1.8 or 2.2.
    pub save_gamma: f64,
    pub output_dir: PathBuf,
    /// File name template, see `NAME_HELP`.
    pub name: String,
    pub next_number: u32,
    pub batch_frames: u32,
    pub batch_delay_s: f64,
    pub quickscan: ButtonAction,
    pub intelliscan: ButtonAction,
}

pub const NAME_HELP: &str = "Tokens: {n} sequence number, {n:04} zero-padded, {frame} frame within a batch, \
{date} YYYY-MM-DD, {time} HHMMSS, {dpi}. \".tif\" is added.";

impl Default for Settings {
    fn default() -> Self {
        let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
        let f = Area::FULL_FRAME;
        Self {
            dpi: 3600,
            fast: true,
            auto_exposure: false,
            exposure: 1.0,
            headroom: 0.9,
            exact_black: false,
            overscan: true,
            use_crop: false,
            crop: [1.0, 0.5, f.width - 2.0, f.height - 1.0],
            display: Display::Linear,
            save_gamma: 1.0,
            output_dir: home.join("Pictures").join("Candela"),
            name: "scan-{n:04}".into(),
            next_number: 1,
            batch_frames: 6,
            batch_delay_s: 10.0,
            quickscan: ButtonAction::ScanOne,
            intelliscan: ButtonAction::Batch,
        }
    }
}

impl Settings {
    pub fn area(&self) -> Area {
        if self.use_crop {
            let [left, top, width, height] = self.crop;
            Area { left, top, width, height }
        } else if self.overscan {
            Area::MAX
        } else {
            Area::FULL_FRAME
        }
    }

    pub fn request(&self) -> ScanRequest {
        ScanRequest {
            dpi: self.dpi,
            area: self.area(),
            sampling: if self.fast { Sampling::Single } else { Sampling::Double },
            exposure: self.exposure,
            black: if self.exact_black { BlackReference::Exact } else { BlackReference::Standard },
        }
    }

    pub fn button_action(&self, button: opticfilm::Button) -> ButtonAction {
        match button {
            opticfilm::Button::QuickScan => self.quickscan,
            opticfilm::Button::IntelliScan => self.intelliscan,
        }
    }

    pub fn file_name(&self, number: u32, frame: u32) -> String {
        render_name(&self.name, number, frame, self.dpi)
    }

    /// Next free output path; advances the counter past existing files.
    pub fn take_output_path(&mut self, frame: u32) -> PathBuf {
        loop {
            let path = self.output_dir.join(format!("{}.tif", self.file_name(self.next_number, frame)));
            self.next_number += 1;
            if !path.exists() {
                return path;
            }
        }
    }
}

/// Expands `{n}`, `{n:0W}`, `{frame}`, `{frame:0W}`, `{date}`, `{time}`, `{dpi}`.
/// Unknown tokens are left as written.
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
    // No path separators in a file name.
    out.replace(['/', ':'], "-")
}

#[cfg(test)]
mod tests {
    use super::render_name;

    #[test]
    fn tokens() {
        assert_eq!(render_name("roll7-{n:03}", 5, 1, 3600), "roll7-005");
        assert_eq!(render_name("{dpi}dpi_{frame}_{n}", 12, 3, 1200), "1200dpi_3_12");
        assert_eq!(render_name("x{unknown}", 1, 1, 1), "x{unknown}");
    }
}
