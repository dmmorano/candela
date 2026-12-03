# OpticFilm 8200i SE (GL128): driver behaviour and measurements

The `opticfilm` crate is a port of SANE's genesys GL128 backend (sane-backends
a749ae7f5). Measurements below are from this scanner over USB 2.0.

## Scan time
- Fixed per scan: ASIC calibration ~3.6 s (every scan), positioning feeds
  ~2.3 s, park ~2.7 s.
- Image pass, default sampling: 4 line counts per output line (LINCNT 4/line),
  two CCD rows read and averaged per line. Below 7200 dpi the line time is set
  by EXPOSURE (14000 ticks, ~2.85 ms), which exceeds LPERIOD there.
- Full frame: 1200 dpi ~22 s, 3600 dpi ~49 s (fast mode ~29 s).

## USB link
After a port reset the scanner sometimes enumerates at full speed (USB 1.1,
~1.1 MB/s); a 3600 dpi frame then takes ~230 s and the carriage stops and
starts as the scanner's buffer fills. `NusbTransport::open` resets the port
until the link is USB 2.0, and selects configuration 1 when macOS leaves the
device unconfigured after a reset. One bulk-read header per 60 KB chunk is not
a bottleneck at USB 2.0.

## Positioning
Feed 1 is cut short with FEEDL=1 once the feed probe (0x21) reads 0x04, which
happens when its slow ramp ends (~2200 of 28292 steps); the carriage then
decelerates for ~100 ms (feed counter 0x108-0x10a rising, MOTORENB set). A
feed-2 START during that deceleration is sometimes dropped, which leaves the
image ~23 mm short, so feed 2 starts once MOTORENB clears. Frames then sit a
consistent 0.15-0.3 mm further along than SANE's.

Overscan: a scan may start up to 2 mm above the standard window
(`OVERSCAN_TOP_MM`); that only shortens feed 2. The bottom limit stays at the
end of the window SANE uses (~25 mm below its top).

## Verification against SANE
USB op sequence (register reads excluded) identical to SANE for full frames at
1200 and 3600 dpi and full-width strips at 2400 and 7200 dpi; images match
(aligned correlation 0.997-0.999, channel means within ~0.3%) at the same
speed. A cold start (after power-on) runs the lamp warm-up and scans normally.
`tests/sane_parity.rs` checks the sequence against a SANE trace in simulation.

## Fast mode (`Sampling::Single`, `--fast`)
One CCD row per output line: half steps in the image pass (0xa0 = 0x11),
LINCNT 2/line, no row-pair average; 0xa0 returns to 0x12 after the park.
IT8.7/1 transparency target, 3600 dpi full frame, two scans per mode:

| | Default | Fast |
|---|---|---|
| Image pass | 39.7 s | 19.9 s |
| Full scan | 48.8 s | 28.8 s |
| Noise (flat dark/mid patches, all channels) | 1x | 1.41-1.45x (sqrt 2) |
| Vertical scale / offset vs default | | 1.0000 / 0.035 mm |
| Colour registration, sharpness | | unchanged |

## Exposure (`ScanRequest::exposure`, `-e <k|auto>`)
Calibration runs at exposure 1.0. The image pass runs at k: EXPOSURE, LPERIOD
and the channel exposure tables x k, shading gains / k, so output stays
normalized to clear film and image-pass time scales with k. Time and signal are
proportional down to ~0.75 (the line-timing floor at 3600 dpi).

Noise in the 8 darkest grey-scale patches relative to k = 1 (3600 dpi, scan
pairs):

| k | 0.8 | 1.0 | 1.25 | 1.5 | 2.0 | 3.0 |
|---|---|---|---|---|---|---|
| noise R/G | 1.18/1.17 | 1 | 0.88/0.89 | 0.80/0.81 | 0.67/0.67 | 0.51/0.49 |

Highlights clip in the raw ADC, which after normalization is a plateau at
~65535/k: content at output level p clips for
k > (65535 - dark) * 65535 / (white * p).

Auto exposure: preview of the same area (300 dpi, fast, k = 1), 99.9th
percentile per channel ignoring 5% borders, k = headroom (0.9) x the lowest
clip point. On the grey scale it picks 1.46 (green clips at 1.62), with the
brightest 0.5% within 1-2% of the k = 1 scan.

Clear-film white after calibration: R/G/B means ~47k/53k/55k, max
~51k/57k/58k of 65535.

## Black reference (`BlackReference`)
- `Standard` (default, SANE's calibration): dark is measured with the dark
  offsets and shading gains, the image uses the lamp offsets and gains + 2/3/3.
  Black sits ~1% of full scale up at k = 1 and moves as 1/k (densest green
  patch: 919 at k = 1, 516 at k = 3). In the densest patches blue reads 0 at
  k <= 1: the dark reference is ~1400 output counts above blue's black.
- `Exact` (experimental): a dark reference with the image's codes (for the
  table) and one with the white strip's codes (for the white measurement); the
  table leaves black at `BLACK_PEDESTAL` (512). Red and green black are then
  constant across k (densest green patch 803-809 for k = 0.8-3); blue is not.
  The blue offset does not depend on the lamp-off settle time (0.34 s vs 2 s)
  or on which exposure tables are loaded during the dark strip.

## Timing registers
EXPOSURE and LPERIOD are always scaled together: EXPOSURE below the stationary
AFE strip's LPERIOD makes that strip hang (status 0xcd) until a power cycle.

## Infrared pass (`ScanRequest::infrared`)
Ported from pyopticfilm. After the colour pass parks:
1. The infrared LED (0x37 bit 2) on, white lamp off (0x03 = 0x20).
2. Front end search under the LED: gains 0 with offsets that put optical
   black (narrow strip columns 2-55) at 48; a wide strip, and per channel the
   gain code floor(75.6 - 75.6 x level / target) for targets ~52.3-52.6k;
   offsets that put optical black at 0 under those gains (two-point probe at
   offsets 0x80 and 0xff).
3. LED off, a dark strip (logged only), LED on, a white strip through a unity
   table with dark terms of 0, carriage moving, as the colour white strip.
4. Positioning feeds and an image pass under the LED without ASIC shading
   (DVDSET off), park, LED off (0x37 = 0xc0).
5. On the host: each buffer column divided by the white strip (box-smoothed
   over ~5% of the width), then the mean of the three channels.

The pass runs at exposure 1.0, at its own resolution and sampling.

On hardware (8200i SE, 3600 dpi): the front end strips read chunky, as the
colour strips (wide means ~48.7k / 41.8k / 44.8k before the gain search);
white strip ~52.5k, dark strip 0. The infrared image lands about 5.6 px
(3600 dpi) above the colour image and ~0.8 px across, and is blurrier, by a
Gaussian of sigma ~3.5 px at 3600 dpi; dust removal registers and allows for
both. Fingerprints show more in the infrared than in the colour.
