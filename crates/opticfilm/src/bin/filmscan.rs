//! filmscan: scan with a Plustek OpticFilm 8200i SE.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use opticfilm::sim::SimTransport;
use opticfilm::trace::Trace;
use opticfilm::{Area, BlackReference, Infrared, Sampling, ScanRequest, Scanner};

#[derive(Parser)]
#[command(name = "filmscan", version, about = "Scan with a Plustek OpticFilm 8200i SE.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Scan a frame and save it as a 16-bit RGB TIFF.
    Scan(ScanArgs),
    /// Run the driver against a simulated scanner (no hardware) and write its USB op trace.
    Simulate(ScanArgs),
}

#[derive(Args)]
struct ScanArgs {
    /// Resolution in dpi.
    #[arg(short, long, default_value_t = 1200, value_parser = parse_dpi)]
    resolution: u32,
    /// Scan area in mm: LEFT TOP WIDTH HEIGHT (default: the full 36.58 x 25 mm frame).
    #[arg(long, num_args = 4, value_names = ["LEFT", "TOP", "WIDTH", "HEIGHT"])]
    area: Option<Vec<f32>>,
    /// Fast mode: one CCD row per line (~2x faster image pass, no row-pair average).
    #[arg(long)]
    fast: bool,
    /// Exposure relative to the default (0.75-4; scan time scales with it), or
    /// "auto": a quick preview picks the longest exposure that does not clip.
    #[arg(short, long, default_value = "1.0", value_parser = parse_exposure)]
    exposure: Exposure,
    /// Auto exposure: keep the brightest film content this far below the ADC ceiling.
    #[arg(long, default_value_t = 0.9)]
    headroom: f64,
    /// Experimental: exact black reference (fixed pedestal; exact in red and green, not blue).
    #[arg(long)]
    exact_black: bool,
    /// Gamma of the saved TIFF: 1.0 is the linear scan data; 1.8 or 2.2 for
    /// tools that expect gamma-encoded scans.
    #[arg(short, long, default_value_t = 1.0)]
    gamma: f64,
    /// Also scan infrared (for dust removal), at this resolution (default: the
    /// colour resolution), in fast mode; saved as <output>-ir.tif.
    #[arg(long, num_args = 0..=1, default_missing_value = "0", value_parser = parse_ir_dpi)]
    ir: Option<u32>,
    /// Output TIFF (default: ./scan-<timestamp>.tif).
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Write the USB op trace (format of tools/sane_trace.py) to this file.
    #[arg(long)]
    trace: Option<PathBuf>,
    /// Append each op's time (seconds since open) to the trace.
    #[arg(long, requires = "trace")]
    trace_times: bool,
}

impl ScanArgs {
    fn request(&self) -> ScanRequest {
        let area = match self.area.as_deref() {
            Some(&[left, top, width, height]) => Area { left, top, width, height },
            _ => Area::FULL_FRAME,
        };
        let sampling = if self.fast { Sampling::Single } else { Sampling::Double };
        let exposure = match self.exposure {
            Exposure::Fixed(k) => k,
            Exposure::Auto => 1.0,
        };
        let black = if self.exact_black { BlackReference::Exact } else { BlackReference::Standard };
        let infrared = self.ir.map(|dpi| Infrared { dpi: if dpi == 0 { self.resolution } else { dpi }, sampling: Sampling::Single });
        ScanRequest { dpi: self.resolution, area, sampling, exposure, black, infrared }
    }

    fn trace(&self) -> Result<Trace> {
        Ok(match &self.trace {
            Some(path) => {
                let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
                let out = Box::new(BufWriter::new(file));
                if self.trace_times { Trace::timed(out) } else { Trace::to(out) }
            }
            None => Trace::default(),
        })
    }
}

#[derive(Clone, Copy)]
enum Exposure {
    Fixed(f64),
    Auto,
}

fn parse_exposure(s: &str) -> Result<Exposure, String> {
    if s == "auto" {
        return Ok(Exposure::Auto);
    }
    let k: f64 = s.parse().map_err(|e| format!("{e}"))?;
    if opticfilm::EXPOSURE_RANGE.contains(&k) {
        Ok(Exposure::Fixed(k))
    } else {
        Err(format!("expected \"auto\" or a factor in {:?}", opticfilm::EXPOSURE_RANGE))
    }
}

/// A supported resolution, or 0 for the colour pass's.
fn parse_ir_dpi(s: &str) -> Result<u32, String> {
    if s == "0" { Ok(0) } else { parse_dpi(s) }
}

fn parse_dpi(s: &str) -> Result<u32, String> {
    let dpi: u32 = s.parse().map_err(|e| format!("{e}"))?;
    if opticfilm::RESOLUTIONS.contains(&dpi) {
        Ok(dpi)
    } else {
        Err(format!("supported: {:?}", opticfilm::RESOLUTIONS))
    }
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    match Cli::parse().command {
        Command::Scan(args) => {
            let mut scanner = Scanner::open_traced(args.trace()?).context("opening the scanner")?;
            let result = run_scan(&mut scanner, &args);
            scanner.close()?;
            result
        }
        Command::Simulate(args) => {
            let mut scanner = Scanner::with_transport(SimTransport::default(), args.trace()?)?;
            let scan = scanner.scan(&args.request(), |_| {})?;
            scanner.close()?; // also flushes the trace
            eprintln!("simulated {}x{} image", scan.image.width, scan.image.height);
            if let Some(ir) = &scan.infrared {
                eprintln!("simulated {}x{} infrared", ir.width, ir.height);
            }
            Ok(())
        }
    }
}

fn run_scan<T: opticfilm::usb::Transport>(scanner: &mut Scanner<T>, args: &ScanArgs) -> Result<()> {
    let start = Instant::now();
    let req = args.request();
    let progress = |p: &opticfilm::ScanProgress| {
        eprint!("\r  {}{:3.0}%", if p.infrared { "infrared " } else { "" }, p.fraction * 100.0);
        let _ = std::io::stderr().flush();
    };
    let scan = if let Exposure::Auto = args.exposure {
        let (scan, auto) = scanner.scan_auto_exposure(&req, args.headroom, progress)?;
        eprintln!(
            "auto exposure {:.2} (limited by {}; brightest content R/G/B {:.0}/{:.0}/{:.0} clips at {:.2}/{:.2}/{:.2})",
            auto.exposure,
            ["red", "green", "blue"][auto.limiting_channel],
            auto.brightest[0],
            auto.brightest[1],
            auto.brightest[2],
            auto.clip_at[0],
            auto.clip_at[1],
            auto.clip_at[2],
        );
        scan
    } else {
        scanner.scan(&req, progress)?
    };
    eprintln!();
    let path = args.output.clone().unwrap_or_else(default_output);
    let mut image = scan.image;
    image.encode_gamma(args.gamma);
    image.save_tiff(&path).with_context(|| format!("writing {}", path.display()))?;
    if let Some(ir) = &scan.infrared {
        let ir_path = path.with_file_name(format!(
            "{}-ir.tif",
            path.file_stem().map_or_else(|| "scan".into(), |s| s.to_string_lossy())
        ));
        ir.save_tiff(&ir_path).with_context(|| format!("writing {}", ir_path.display()))?;
        println!("Saved {} ({}x{}, {} dpi)", ir_path.display(), ir.width, ir.height, ir.dpi);
    }
    let c = &scan.calibration;
    println!(
        "Saved {} ({}x{}, {} dpi, exposure {:.2}) in {:.1}s; clear-film white R/G/B {:.0}/{:.0}/{:.0}, clipped {:?}",
        path.display(),
        image.width,
        image.height,
        image.dpi,
        scan.exposure,
        start.elapsed().as_secs_f32(),
        c.white_mean[0],
        c.white_mean[1],
        c.white_mean[2],
        c.clipped,
    );
    Ok(())
}

fn default_output() -> PathBuf {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    PathBuf::from(format!("scan-{secs}.tif"))
}
