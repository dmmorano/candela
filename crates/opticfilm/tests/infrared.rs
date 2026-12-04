//! A color + infrared scan against the simulated scanner: the color pass's
//! USB ops are those of a color-only scan, the infrared pass runs under the
//! LED without ASIC shading, and the LED is off afterward.

use std::io::Write;
use std::sync::{Arc, Mutex};

use opticfilm::sim::SimTransport;
use opticfilm::trace::Trace;
use opticfilm::{Area, Infrared, Sampling, ScanRequest, Scanner};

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

fn scan(infrared: Option<Infrared>) -> (opticfilm::Scan, Vec<String>) {
    let buf = SharedBuf::default();
    let mut scanner =
        Scanner::with_transport(SimTransport::default(), Trace::to(Box::new(buf.clone()))).unwrap();
    let req = ScanRequest {
        dpi: 1200,
        area: Area::FULL_FRAME,
        sampling: Sampling::Single,
        exposure: 1.0,
        black: Default::default(),
        infrared,
    };
    let scan = scanner.scan(&req, |_| {}).unwrap();
    scanner.close().unwrap();
    let ops = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    (scan, ops.lines().filter(|l| !l.starts_with("R ")).map(str::to_owned).collect())
}

#[test]
fn infrared_pass_follows_an_unchanged_color_pass() {
    let (color, color_ops) = scan(None);
    let (both, ops) = scan(Some(Infrared { dpi: 1200, sampling: Sampling::Single }));

    // Everything before close is the color pass, op for op.
    let before_close = color_ops.len() - 1;
    assert_eq!(ops[..before_close], color_ops[..before_close]);
    let ir_ops = &ops[before_close..];

    let ir = both.infrared.expect("infrared image");
    assert_eq!((ir.width, ir.height), (color.image.width, color.image.height));
    assert_eq!(both.image.data, color.image.data);

    let led_on = ir_ops.iter().position(|l| l == "W 0x37 0xc4").expect("LED on");
    let last_37 = ir_ops.iter().rposition(|l| l.starts_with("W 0x37 ")).unwrap();
    assert_eq!(ir_ops[last_37], "W 0x37 0xc0", "LED off at the end");
    assert!(led_on < last_37);
    // The white strip reads through the unity table (DVDSET); the image pass
    // after it starts without (SHDAREA | SCAN).
    let white = ir_ops.iter().rposition(|l| l == "W 0x01 0x23").expect("white strip with DVDSET");
    assert!(ir_ops[white..].iter().any(|l| l == "W 0x01 0x03"), "image pass without DVDSET");
}

#[test]
fn quick_infrared_pass_is_smaller() {
    let (both, _) = scan(Some(Infrared { dpi: 300, sampling: Sampling::Single }));
    let ir = both.infrared.unwrap();
    assert_eq!(ir.dpi, 300);
    assert!(ir.width * 4 <= both.image.width + 4 && ir.width * 4 + 8 >= both.image.width);
}

#[test]
fn second_infrared_pass_reuses_the_front_end() {
    let buf = SharedBuf::default();
    let mut scanner =
        Scanner::with_transport(SimTransport::default(), Trace::to(Box::new(buf.clone()))).unwrap();
    let req = ScanRequest {
        dpi: 600,
        area: Area::FULL_FRAME,
        sampling: Sampling::Single,
        exposure: 1.0,
        black: Default::default(),
        infrared: Some(Infrared { dpi: 600, sampling: Sampling::Single }),
    };
    let ops = || buf.0.lock().unwrap().len();
    scanner.scan(&req, |_| {}).unwrap();
    let first = ops();
    scanner.scan(&req, |_| {}).unwrap();
    let second = ops() - first;
    scanner.close().unwrap();
    // The second frame skips the infrared front end search.
    assert!(second < first, "first scan {first} bytes of ops, second {second}");
}
