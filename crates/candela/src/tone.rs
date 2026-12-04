//! Short sounds from the system's: between the frames of a batch, and when
//! it is done.

use serde::{Deserialize, Serialize};

/// One of the system's gentler sounds, or Hero, a short fanfare.
#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Tone {
    #[default]
    Glass,
    Hero,
    Ping,
    Pop,
    Purr,
    Tink,
}

/// Playback volume: present without being loud.
const VOLUME: &str = "0.6";

impl Tone {
    pub const ALL: [Tone; 6] = [Self::Glass, Self::Hero, Self::Ping, Self::Pop, Self::Purr, Self::Tink];

    pub fn label(self) -> &'static str {
        match self {
            Self::Glass => "Glass",
            Self::Hero => "Hero",
            Self::Ping => "Ping",
            Self::Pop => "Pop",
            Self::Purr => "Purr",
            Self::Tink => "Tink",
        }
    }

    /// Plays it without waiting for it to finish.
    pub fn play(self) {
        let path = format!("/System/Library/Sounds/{}.aiff", self.label());
        if let Err(e) = std::process::Command::new("afplay").args(["-v", VOLUME, &path]).spawn() {
            log::warn!("playing {path}: {e}");
        }
    }
}
