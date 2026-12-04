<h1 align="center"><img src="crates/candela/assets/candela-logo.png" alt="Candela logo" width="64" align="absmiddle">&nbsp;Candela</h1>

<p align="center"><strong>High speed film scanning for single frame film scanners like the Plustek OpticFilm</strong></p>

![Candela's window: settings on the left, a scan with its infrared marks in red, and the session's film strip below](docs/images/ui.jpg)

Candela grew out of how slow and fiddly the scanning process can be with these scanners and their accompanying software. Candela consists of a driver for OpticFilm 8200 series scanners and a simple, powerful UI with just the features you need for fast and clean film processing.

It builds on the functionality discovered in other open source projects such as SANE, pyopticfilm, and NegPy, with a focus on getting IR corrected imagery out of a manually advanced film scanner as fast as possible without sacrificing quality. It's built in Rust.

## Why Candela

### It's built around features to make processing fast

- **Fast mode:** read one CCD row per output line instead of the factory standard averaging two, with no visible consequence.
  The image pass at 3600 dpi drops from 39.7 s to **19.9 s**. The cost is
  about 1.4x (√2) more noise, mostly in a negative's dense shadows. Side by side comparisons seemed identical to the human eye. Try it on your film; it's on by default, and can be disabled for default OpticFilm behavior.

- **Run batches without touching your computer:** Auto advancing batch mode with configurable repetition, timing and alerts, and control from the native scanner buttons.

- **Buttons! Buttons! Buttons!:** The hardware buttons actually do something and can be mapped to actual actions! Right now these are limited to starting, stopping, and batching scan operations.

- **IR cleanup, but FAST:** Finding dust doesn't need a full-resolution infrared pass for certain cleanup types, and can actually be more effective at lower resolutions, in addition to faster. A 600 dpi pass finds almost exactly the same dust and takes **about 9 seconds** vs ~30s at 3600 dpi. Improved cleanup has been observed at lower resolutions on some defect types. Even 150 dpi still catches hair and large dust.

- **Reusable calibrations:** Framing, positional, and exposure calibrations are re-used when possible within a scan batch, speeding up each individual scan.

- **Better USB:** It's built on `nusb`, and forces USB negotiation to 2.0, refusing to scan on USB 1.1. This allows scanning on modern MacOS machines without the flakiness seen in current commercial offerings, which often requries labs to keep around a windows PC just for scanning. A standard USB-C to USB-A cable can now be used in place of the factory cable and a USB-B hub. FYI This was tested with clip on ferrite noise filters on each end of the USB-C cable. 

### Batches you run from the scanner

Press **Batch** and Candela scans a frame, waits a moment while you advance
the holder, then scans the next, for as many frames as you set. The scanner's
own **QuickScan** and **IntelliScan** buttons can start a batch, skip the wait
or stop it, so a whole holder goes through without touching the computer.
A soft tone plays the moment a frame is captured, while the scanner is still
parking, and a short fanfare when the batch is done. Fewer trips between
holder and mouse means less handling of your film, your greasy keyboard, the cheetos on the side of your desk, and dusts and scratches in general.

### Infrared dust removal

Through some extensive testing, we found you don't need full resolution IR images for most software dust cleanup techniques. Find-and-fill only needs the location of a defect, which can be obtained from low resolution scans. Similar and sometimes better defect reduction was seen with 600dpi vs 3600dpi IR scans with a 3600dpi RGB image. Improved correction was noticed with lower resolution scans on defects like fingerprints, where the gaussian effects of a low res scan mask better than a fine scan. Large water spots and hairs are reducible even down to 150dpi IR scans.

**Cleanup Options shown with 600 dpi IR and 3600 dpi RBG**
| Raw | Smart | Fill |
|:---:|:---:|:---:|
| ![Raw scan](docs/images/frame-raw.jpg) | ![Smart cleanup](docs/images/frame-smart-ir600.jpg) | ![Fill cleanup](docs/images/frame-fill-ir600.jpg) |
| As scanned | Fills dust and hair with the film's own grain; leaves image detail alone | Fills every infrared mark |


**Cleanup compared between 600 and 3600 dpi IR**
| | 600 dpi infrared | 3600 dpi infrared |
|---|:---:|:---:|
| **Smart** | ![Smart cleanup, 600 dpi infrared](docs/images/frame-smart-ir600.jpg) | ![Smart cleanup, 3600 dpi infrared](docs/images/frame-smart-ir3600.jpg) |
| **Fill** | ![Fill cleanup, 600 dpi infrared](docs/images/frame-fill-ir600.jpg) | ![Fill cleanup, 3600 dpi infrared](docs/images/frame-fill-ir3600.jpg) |
| **Infrared pass** | 9 s | 26 s |
| **Whole frame** | 38 s | 55 s |

Candela aligns the IR pass automatically and also offers an **Align IR** function that lets you check
the alignment, or set it by dragging or with the arrow keys.

### Adjust without rescanning

Input images are buffered, and cleanup mode, crop and alignment all re-apply to the scan already in memory.
Flip the viewer between **Raw**, **Processed** and **Infrared**, and pick any
earlier scan of the session from the film strip to adjust it again.

## Candela is an intake tool

Candela is the intake step: it captures, cleans, crops and saves. Each frame
becomes a **linear 16-bit TIFF**, ready for the tools that do color work
best, such as Negative Lab Pro (NLP) or your negative converter of choice. If your converter (such as NLP) expects gamma-encoded scans, you can set **Gamma** to 1.8 or 2.2 under Processing.
Candela doesn't invert or color-grade your negatives. Its **Invert** view is
a preview to help you frame and check a scan, and never touches the files.

## Getting started

1. **Connect** the scanner. The toolbar shows *Scanner ready*, and Candela
   reconnects by itself if the scanner is unplugged or switched off.
2. **Load a frame** in the holder and push it in.
3. **Scan**, or press QuickScan on the scanner. The image streams into the
   viewer as it's read.
4. **For a whole holder**, set the frame count under *Batch* and press
   **Batch**.

The **Help** button (top right) documents every setting. Here are the main
ones:

- **Scan:** resolution (150–7200 dpi; 3600 suits 35 mm), fast mode, and
  fixed or auto exposure.
- **Infrared cleanup:** Smart (recommended), Fill, or Attenuate
  (experimental), and the infrared pass's resolution. Black-and-white silver
  film and Kodachrome block infrared, so those scans are left as they are.
- **Scan area and crop:** the scan area (orange) is what the scanner covers;
  a smaller one scans faster. The crop (blue) sets the saved file's edges:
  off, by hand, or auto, which finds the exposed frame inside the holder
  and any unexposed film.
- **Output:** any of the processed scan, the raw scan and the infrared
  pass, all in one folder, each with its own name template (`scan-{n:04}`,
  `scan-raw-{n:04}`, `scan-ir-{n:04}`). A `/` in a template makes
  subfolders, such as `{date}/scan-{n:04}`.
- **Batch:** frames per batch, seconds between frames, and the sounds.
- **Scanner buttons:** what QuickScan and IntelliScan do.

Settings are kept between launches.

## Under the hood

The project has two crates:

- **`opticfilm`** (`crates/opticfilm`): a native Rust USB driver for the
  OpticFilm 8200i SE (USB `07b3:1825`, Genesys GL128), built on
  [nusb](https://github.com/kevinmehall/nusb), with no libusb or SANE
  needed. It's ported from SANE's genesys backend (sane-backends a749ae7f5),
  with the infrared pass from
  [pyopticfilm](https://github.com/jboneng/pyopticfilm). It also builds the
  **`filmscan`** command-line tool.
- **`candela`** (`crates/candela`): the Candela app (egui), its infrared
  cleanup library, and the **`candela-ir`** tool, which runs the cleanup on
  saved TIFFs.

### filmscan

```sh
filmscan scan                         # full frame, 1200 dpi, 16-bit TIFF
filmscan scan -r 3600 -o frame01.tif
filmscan scan --area 2 1 30 22        # left top width height, mm
filmscan scan -r 3600 --fast          # ~2x faster image pass, ~1.4x noise
filmscan scan -r 3600 -e auto         # longest exposure that does not clip (less noise)
filmscan scan -e 1.5                  # fixed exposure factor (0.75-4)
filmscan scan --exact-black           # experimental black reference
filmscan scan -r 3600 --ir 600        # plus a 600 dpi infrared pass, saved as <output>-ir.tif
filmscan simulate -r 1200 --trace ops.trace  # no hardware
```

Resolutions: 150, 300, 600, 720, 900, 1200, 1440, 1800, 2400, 3600 and
7200 dpi. Output is 16-bit linear RGB (`--gamma 2.2` for gamma-encoded
files). Negatives are saved as scanned, not inverted.

### candela-ir

```sh
candela-ir scan.tif --ir scan-ir.tif -o clean.tif [--mode smart|attenuate|fill]
```

### Verified against SANE

`cargo test` runs the driver against a simulated scanner (`opticfilm::sim`)
and checks that it sends exactly the USB operations SANE sent for the same
scan. The reference traces are in `crates/opticfilm/tests/fixtures`,
recorded with `SANE_DEBUG_GENESYS=8` and normalized by
`tools/sane_trace.py`. Register reads are ignored, since their count depends
on polling. On hardware, `filmscan scan --trace` records the same format.

### Notes

- **USB link:** after a port reset (SANE resets on every close), the scanner
  sometimes comes back at USB 1.1 (~1.1 MB/s), and high-dpi scans stall. The
  `opticfilm` driver resets the port until the link is USB 2.0, and refuses
  to scan on USB 1.1. Keep one `Scanner` open per session.
- Driver behavior and measurements are in
  [docs/gl128-notes.md](docs/gl128-notes.md).

## License

GPL-3.0-or-later. The driver is ported from SANE (GPL-2.0-or-later) and
pyopticfilm (GPL-3.0-or-later), and Candela links the driver, so both crates
are GPL-3.0-or-later.
