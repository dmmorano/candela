//! Native driver for the Plustek OpticFilm 8200i SE (USB 07b3:1825, Genesys GL128).
//!
//! A port of SANE's genesys GL128 backend (sane-backends a749ae7f5: gl128.cpp
//! and its tables), which documents where its values come from, checked
//! against SANE's USB ops (tests/sane_parity.rs). The infrared pass is ported
//! from pyopticfilm (scan/calib_gl128.py, asic/gl128.py, scan/session.py).
//! GPL-3.0-or-later: pyopticfilm is GPL-3.0-or-later, SANE GPL-2.0-or-later.
//!
//! ```no_run
//! use opticfilm::{Area, Sampling, ScanRequest, Scanner};
//! let mut scanner = Scanner::open()?;
//! let req = ScanRequest {
//!     dpi: 1200,
//!     area: Area::FULL_FRAME,
//!     sampling: Sampling::Double,
//!     exposure: 1.0,
//!     black: Default::default(), // SANE's calibration
//!     infrared: None,
//! };
//! let scan = scanner.scan(&req, |_| {})?;
//! # Ok::<(), opticfilm::Error>(())
//! ```

mod asic;
mod calibration;
mod device;
mod error;
mod exposure;
mod geometry;
mod image;
mod motion;
mod regs;
mod scanner;
pub mod sim;
mod tables;
mod tables_gen;
pub mod trace;
pub mod usb;

pub use calibration::{BLACK_PEDESTAL, BlackReference, CalibrationReport};
pub use error::{Error, Result};
pub use exposure::{AutoExposure, auto_exposure};
pub use geometry::{Area, EXPOSURE_RANGE, Infrared, OVERSCAN_TOP_MM, Sampling, ScanRequest};
pub use image::{Image, InfraredImage};
pub use scanner::{Button, Scan, ScanProgress, Scanner};
pub use tables::RESOLUTIONS;
