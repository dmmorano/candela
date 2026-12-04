//! candela-ir: infrared dust and scratch removal on 16-bit TIFFs.

use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use candela::frame;
use candela::ir::{Mode, Options, Plane, clean};
use clap::{Parser, ValueEnum};
use tiff::decoder::{Decoder, DecodingResult, Limits};
use tiff::encoder::{TiffEncoder, colortype};

#[derive(Parser)]
#[command(name = "candela-ir", version, about = "Remove dust and scratches from a film scan using its infrared channel.")]
struct Cli {
    /// 16-bit linear TIFF: RGBI (four channels), or RGB with --ir.
    input: PathBuf,
    /// 16-bit grayscale infrared TIFF of the same area, for an RGB input (it
    /// may be smaller, from a lower-resolution pass).
    #[arg(long)]
    ir: Option<PathBuf>,
    /// Output 16-bit RGB TIFF.
    #[arg(short, long, required_unless_present = "find_frame")]
    output: Option<PathBuf>,
    /// Print where the exposed frame is (inside the holder and any unexposed
    /// film) instead of removing dust; the infrared, if given, helps.
    #[arg(long)]
    find_frame: bool,
    #[arg(long, value_enum, default_value_t = ModeArg::Smart)]
    mode: ModeArg,
    /// Reduce the infrared by this factor first, as a quick low-resolution pass would.
    #[arg(long, default_value_t = 1)]
    ir_downscale: usize,
    /// Use the infrared as it is, without registering it to the color image.
    #[arg(long)]
    no_register: bool,
    /// Defect threshold, in standard deviations of clean film (higher finds fewer).
    #[arg(long, default_value_t = Options::default().threshold_sigma)]
    threshold: f32,
    /// Also write the infrared transmission as a 16-bit grayscale TIFF (clean film at 80%).
    #[arg(long)]
    transmission: Option<PathBuf>,
}

/// Prints the exposed frame's bounds in pixels and as fractions.
fn find_frame(cli: &Cli, input: Tiff) -> Result<()> {
    let (width, height) = (input.width, input.height);
    let rgb: Vec<u16> = match input.samples {
        3 => input.data,
        4 => input.data.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect(),
        n => bail!("expected an RGB or RGBI TIFF (input has {n} channels)"),
    };
    let ir = cli.ir.as_ref().map(|p| read_tiff(p)).transpose()?;
    let ir = ir.as_ref().map(|t| (&t.data[..], t.width, t.height));
    let start = std::time::Instant::now();
    let b = frame::find_reduced(&rgb, width, height, ir, 1400);
    println!(
        "frame: left {:.1} top {:.1} right {:.1} bottom {:.1} px of {width}x{height} ({:.3} {:.3} {:.3} {:.3}), {:.2} s",
        b.left,
        b.top,
        b.right,
        b.bottom,
        b.left / width as f32,
        b.top / height as f32,
        b.right / width as f32,
        b.bottom / height as f32,
        start.elapsed().as_secs_f32()
    );
    Ok(())
}

#[derive(Clone, Copy, ValueEnum)]
enum ModeArg {
    Attenuate,
    Fill,
    Smart,
}

struct Tiff {
    width: usize,
    height: usize,
    samples: usize,
    data: Vec<u16>,
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let cli = Cli::parse();
    let input = read_tiff(&cli.input)?;
    let (width, height) = (input.width, input.height);
    if cli.find_frame {
        return find_frame(&cli, input);
    }
    let (mut rgb, ir, ir_size) = match (input.samples, &cli.ir) {
        (4, None) => {
            let pixels = input.data.as_chunks::<4>().0;
            let rgb = pixels.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
            let ir = pixels.iter().map(|p| p[3]).collect();
            (rgb, ir, (width, height))
        }
        (3, Some(path)) => {
            let ir = read_tiff(path)?;
            if ir.samples != 1 || ir.width > width || ir.height > height {
                bail!("{}: expected a grayscale TIFF of at most {width}x{height}", path.display());
            }
            (input.data, ir.data, (ir.width, ir.height))
        }
        (4, Some(_)) => bail!("the input already has an infrared channel; drop --ir"),
        (n, _) => bail!("expected an RGBI TIFF, or an RGB TIFF with --ir (input has {n} channels)"),
    };

    let factor = cli.ir_downscale.max(1);
    let (iw, ih) = (ir_size.0 / factor, ir_size.1 / factor);
    let ir = if factor == 1 {
        ir
    } else {
        let plane = Plane { width: ir_size.0, height: ir_size.1, data: ir.iter().map(|&v| f32::from(v)).collect() };
        plane.downsample(iw, ih).data.iter().map(|&v| v.round() as u16).collect()
    };

    let options = Options {
        mode: match cli.mode {
            ModeArg::Attenuate => Mode::Attenuate,
            ModeArg::Fill => Mode::Fill,
            ModeArg::Smart => Mode::Smart,
        },
        register: !cli.no_register,
        threshold_sigma: cli.threshold,
        keep_transmission: cli.transmission.is_some(),
        ..Default::default()
    };
    let start = Instant::now();
    let report = clean(&mut rgb, width, height, &ir, iw, ih, &options)?;
    eprintln!("{:.2} s", start.elapsed().as_secs_f32());
    if report.degenerate {
        eprintln!(
            "the image itself blocks infrared (silver black-and-white film or Kodachrome; crosstalk {:.2?}): left unchanged",
            report.crosstalk
        );
    } else {
        eprintln!(
            "infrared {iw}x{ih} (1/{:.2}), shift ({:.2}, {:.2}) px from {:?}, noise {:.4}, onset {:.3}, crosstalk {:.3?}, gamma {:.2?}, infrared blur {:.1} px",
            report.ir_scale, report.shift.0, report.shift.1, report.registered_on, report.noise, report.onset, report.crosstalk, report.gamma, report.blur
        );
        eprintln!(
            "{} defects repaired, {} px repaired, {} filled; left alone: {} too large, {} not in the color image, {} image detail",
            report.defects,
            report.repaired_pixels,
            report.filled_pixels,
            report.skipped,
            report.infrared_only,
            report.image_detail
        );
    }

    let output = cli.output.as_ref().expect("required without --find-frame");
    write_rgb(output, width, height, &rgb)?;
    if let (Some(path), Some(t)) = (&cli.transmission, &report.transmission) {
        let gray: Vec<u16> = t.data.iter().map(|&v| (v.clamp(0.0, 1.25) * 52428.0).round() as u16).collect();
        let file = BufWriter::new(File::create(path).with_context(|| format!("creating {}", path.display()))?);
        TiffEncoder::new(file)?.write_image::<colortype::Gray16>(t.width as u32, t.height as u32, &gray)?;
    }
    Ok(())
}

fn read_tiff(path: &Path) -> Result<Tiff> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut decoder = Decoder::new(BufReader::new(file))?.with_limits(Limits::unlimited());
    let (width, height) = decoder.dimensions()?;
    let color = decoder.colortype()?;
    if color.bit_depth() != 16 {
        bail!("{}: only 16-bit TIFFs are supported", path.display());
    }
    let DecodingResult::U16(data) = decoder.read_image()? else {
        bail!("{}: unexpected sample format", path.display());
    };
    Ok(Tiff { width: width as usize, height: height as usize, samples: usize::from(color.num_samples()), data })
}

fn write_rgb(path: &Path, width: usize, height: usize, data: &[u16]) -> Result<()> {
    let file = BufWriter::new(File::create(path).with_context(|| format!("creating {}", path.display()))?);
    TiffEncoder::new(file)?.write_image::<colortype::RGB16>(width as u32, height as u32, data)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_four_channel_tiff() {
        let path = std::env::temp_dir().join(format!("candela-ir-test-{}.tif", std::process::id()));
        let data: Vec<u16> = (0..32 * 24 * 4).map(|i| i as u16).collect();
        let file = BufWriter::new(File::create(&path).unwrap());
        TiffEncoder::new(file).unwrap().write_image::<colortype::RGBA16>(32, 24, &data).unwrap();
        let tiff = read_tiff(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!((tiff.width, tiff.height, tiff.samples), (32, 24, 4));
        assert_eq!(tiff.data, data);
    }
}
