# film_scan

Scanning with a Plustek OpticFilm 8200i SE (USB `07b3:1825`, Genesys GL128).

- `crates/opticfilm`: native Rust driver over USB ([nusb](https://github.com/kevinmehall/nusb),
  no libusb or SANE needed). Ported from SANE's genesys backend (GL128 support,
  sane-backends a749ae7f5, GPL-2.0-or-later), with the infrared pass ported
  from [pyopticfilm](https://github.com/jboneng/pyopticfilm) (GPL-3.0-or-later),
  so it is GPL-3.0-or-later, as is the app that links it. Also builds the
  `filmscan` command-line tool (the default `cli` feature).
- `crates/candela`: Candela, the desktop app (egui): settings, last-scan viewer,
  batches, scanner buttons. Its `ir` module removes dust and scratches using an
  infrared pass (divide by the infrared transmission, fill, or both), with the
  infrared at full or reduced resolution; the `candela-ir` tool runs it on RGBI
  TIFFs: `candela-ir scan.tif -o clean.tif [--mode smart|attenuate|fill] [--ir-downscale 3]`.
  The infrared comes from the driver's infrared pass.

## App

```sh
cargo build --release
target.nosync/release/candela
```

- Settings (resolution, fast mode, exposure or auto exposure, crop, output
  folder and name template) are kept between launches.
- **Scan** scans one frame; the image streams into the viewer as it is read.
- **Batch** scans N frames (default 6) with a countdown between them to move
  the holder; **Scan next now** skips the wait, **Stop batch** ends it after the
  current frame.
- **Scanner buttons** are configurable (scan one frame, start / advance batch,
  stop batch, nothing). Defaults: QuickScan scans one frame; IntelliScan starts
  a batch, and during the countdown scans the next frame now.
- **Crop:** drag on the image to draw one, inside it to move, at a corner to
  resize; the button toggles it (cyan: used, red: not). Without a crop the scan
  covers the standard 36.58 x 25 mm window, plus 2 mm above it with **Overscan**.
- **Display:** Linear (gamma 1.0), Gamma 2.2, or Negative preview (film base
  removed and stretched; a viewing aid only).
- **Names:** a template such as `roll12-{n:03}`; tokens `{n}`, `{n:04}`,
  `{frame}`, `{date}`, `{time}`, `{dpi}`. Files are 16-bit RGB TIFFs.
- **Infrared cleanup:** an infrared pass after each frame, then Smart
  (fill dust and scratches with the surrounding film's grain, correct faint
  marks), Fill (fill every infrared mark) or Attenuate (experimental: divide
  by the infrared only; opaque specks stay). Switching modes reprocesses the last scan
  without rescanning. **Infrared pass** picks that pass's resolution, from the
  scan's down to 150 dpi; the infrared is a few pixels blurrier than the
  color at 3600 dpi anyway, so a third of it loses little.
- **Output:** any of the processed scan (after infrared cleanup and
  processing), the raw scan (as scanned, linear) and the infrared pass, all in
  one output folder, each with its own name template (`scan-{n:04}`,
  `scan-raw-{n:04}`, `scan-ir-{n:04}` by default; a `/` makes subfolders,
  e.g. `raw/scan-raw-{n:04}` or `{date}/scan-{n:04}`, created when saving);
  a frame's files share its number. Changing the cleanup mode rewrites only the processed file.
- **Processing:** the gamma of the processed file: 1.0 by default (the linear
  scan data), or 1.8 / 2.2 for tools that expect gamma-encoded scans. Applied
  when the file is written; the scan itself is the same.

## Rust

```sh
brew install rustup && rustup default stable
cargo build --release          # binaries in target.nosync/ (kept out of iCloud sync)

target.nosync/release/filmscan scan                         # full frame, 1200 dpi, 16-bit TIFF
target.nosync/release/filmscan scan -r 3600 -o frame01.tif
target.nosync/release/filmscan scan --area 2 1 30 22        # left top width height, mm
target.nosync/release/filmscan scan -r 3600 --fast           # ~2x faster image pass, ~1.4x noise
target.nosync/release/filmscan scan -r 3600 -e auto          # longest exposure that does not clip (less noise)
target.nosync/release/filmscan scan -e 1.5                  # fixed exposure factor (0.75-4)
target.nosync/release/filmscan scan --exact-black          # experimental black reference
target.nosync/release/filmscan scan -r 3600 --ir 1200      # plus an infrared pass, saved as <output>-ir.tif
target.nosync/release/filmscan simulate -r 1200 --trace ops.trace   # no hardware
```

Resolutions: 150, 300, 600, 720, 900, 1200, 1440, 1800, 2400, 3600, 7200 dpi.
Output is 16-bit linear RGB (`--gamma 2.2` for gamma-encoded files); negatives come out un-inverted.

### Verifying against SANE
`cargo test` runs the driver against a simulated scanner (`opticfilm::sim`) and
checks that it sends exactly the USB ops SANE sent for the same scan
(`crates/opticfilm/tests/fixtures`, recorded with `SANE_DEBUG_GENESYS=8` and
normalized by `tools/sane_trace.py`; register reads are ignored since their
count depends on polling). On hardware, `filmscan scan --trace` records the same
format.

## Notes
- USB link: after a port reset (SANE resets on every close) the scanner
  sometimes comes back at USB 1.1 (~1.1 MB/s; high-dpi scans stall). The Rust
  driver resets the port until the link is USB 2.0 and refuses to scan on USB
  1.1; keep one `Scanner` open per session.
- Driver behavior and measurements: [docs/gl128-notes.md](docs/gl128-notes.md).
