//! The driver must send the same USB ops as SANE's genesys backend.
//!
//! fixtures/sane-1200-strip.trace: `scanimage --mode Color --resolution 1200
//! -l 0 -t 0 -x 36.5 -y 3` on the 8200i SE (sane-backends a749ae7f5,
//! SANE_DEBUG_GENESYS=8, normalized by tools/sane_trace.py, register reads
//! dropped since their count depends on polling).

use std::io::Write;
use std::sync::{Arc, Mutex};

use opticfilm::sim::SimTransport;
use opticfilm::trace::Trace;
use opticfilm::{Area, BlackReference, Sampling, ScanRequest, Scanner};

#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn scan_ops_match_sane_1200_strip() {
    let buf = SharedBuf::default();
    let mut scanner =
        Scanner::with_transport(SimTransport::default(), Trace::to(Box::new(buf.clone()))).unwrap();
    let req = ScanRequest {
        dpi: 1200,
        area: Area { left: 0.0, top: 0.0, width: 36.5, height: 3.0 },
        sampling: Sampling::Double,
        exposure: 1.0,
        black: BlackReference::Standard,
        infrared: None,
    };
    let scan = scanner.scan(&req, |_| {}).unwrap();
    scanner.close().unwrap();
    assert_eq!((scan.image.width, scan.image.height), (1724, 133));

    let ours = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    let ours: Vec<&str> = ours.lines().filter(|l| !l.starts_with("R ")).collect();
    let sane: Vec<&str> = include_str!("fixtures/sane-1200-strip.trace").lines().collect();
    if let Some(i) = ours.iter().zip(&sane).position(|(a, b)| a != b) {
        panic!("op {i} differs: ours {:?}, SANE {:?}", ours[i], sane[i]);
    }
    assert_eq!(ours.len(), sane.len(), "op count differs");
}
