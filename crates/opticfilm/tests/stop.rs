//! Stopping a scan against the simulated scanner: during the image pass it
//! parks as a finished pass does; before the scan it touches nothing.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use opticfilm::sim::SimTransport;
use opticfilm::trace::Trace;
use opticfilm::{Area, Error, Infrared, Sampling, ScanRequest, Scanner};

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

impl SharedBuf {
    /// The ops so far, without register reads (their count depends on polling).
    fn ops(&self) -> Vec<String> {
        let ops = String::from_utf8(self.0.lock().unwrap().clone()).unwrap();
        ops.lines().filter(|l| !l.starts_with("R ")).map(str::to_owned).collect()
    }
}

fn request() -> ScanRequest {
    ScanRequest {
        dpi: 1200,
        area: Area::FULL_FRAME,
        sampling: Sampling::Single,
        exposure: 1.0,
        black: Default::default(),
        infrared: Some(Infrared { dpi: 600, sampling: Sampling::Single }),
    }
}

/// The ops after the last bulk read: the park.
fn park(ops: &[String]) -> Vec<String> {
    let last = ops.iter().rposition(|l| l.starts_with("BULK ")).expect("bulk reads");
    ops[last + 1..].to_vec()
}

#[test]
fn stop_during_the_image_pass_parks() {
    let buf = SharedBuf::default();
    let mut scanner = Scanner::with_transport(SimTransport::default(), Trace::to(Box::new(buf.clone()))).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    scanner.set_stop(stop.clone());

    // A whole color-only pass, for its park.
    let whole = scanner.scan(&ScanRequest { infrared: None, ..request() }, |_| {});
    assert!(whole.is_ok());
    let finished = buf.ops();
    let finished_park = park(&finished);

    let result = scanner.scan(&request(), |p| {
        if p.fraction > 0.3 {
            stop.store(true, Ordering::Relaxed);
        }
    });
    assert!(matches!(result, Err(Error::Stopped)), "{:?}", result.err());
    let ops = buf.ops()[finished.len()..].to_vec();
    assert_eq!(park(&ops), finished_park, "parks as a finished pass does");
    // No infrared pass: the LED never came on.
    assert!(!ops.iter().any(|l| l == "W 0x37 0xc4"), "infrared pass skipped");
    scanner.close().unwrap();
}

#[test]
fn stop_before_the_scan_does_nothing() {
    let buf = SharedBuf::default();
    let mut scanner = Scanner::with_transport(SimTransport::default(), Trace::to(Box::new(buf.clone()))).unwrap();
    let stop = Arc::new(AtomicBool::new(true));
    scanner.set_stop(stop.clone());
    let before = buf.ops().len();
    assert!(matches!(scanner.scan(&request(), |_| {}), Err(Error::Stopped)));
    assert_eq!(buf.ops().len(), before);

    // Cleared, the next scan runs.
    stop.store(false, Ordering::Relaxed);
    assert!(scanner.scan(&request(), |_| {}).is_ok());
    scanner.close().unwrap();
}
