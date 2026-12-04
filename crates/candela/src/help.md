# Candela - **High speed film scanning with Plustek OpticFilm**

Candela was built out of apparent necessity to make the film processing
experience using an OpticFilm 6 frame carrier scanner faster, more fluid,
modern, and fun! It was built to ease the pain of an
arduous process with these scanners, with a simple, powerful UI and just
the features you need. 

Candela is built to be a companion and intake processor to the most commonly used downstream negative processors such as NLP. 

Our whole motto here is speed, so it's
built in Rust.

## Why Candela

### Batching with auto advance

No more moving between the frame carrier and the mouse or keyboard constantly
just to bring in each strip, which is awkward at least, and at the most
difficult for the physically impaired, and another opportunity to introduce
movement, dust, and scratches to your beautiful frames.

Press **Batch** and Candela scans a frame, pauses for a user defined moment
while you advance the carrier, and then scans and processes the next frame, to the
amount of frames you define.

The scanner's own **QuickScan** and **IntelliScan** buttons can start a batch,
skip the countdown or stop it, so a whole holder can go through by working the scanner alone. The batch is the groundwork for future planned work, a motorized roll
carrier, that may advance the film by itself.

### Twice the scan speed, when you want it

Existing software for running these scanners reads two CCD lines for every
output line and averages them. While this does reduce noise by about
sqrt(2), I found that it was seldom if ever noticeable in any of my output
scans, and doubles scan time.

**Fast mode** reads one CCD row per output line instead of averaging two:
the image pass takes about **half the time** at the expense of about
**1.4x** (sqrt(2)) more noise, most visible in dense shadows of a
negative. Experiment for yourself where you actually notice a difference.

### Infrared dust removal, but FAST

Most scanning solutions that do IR cleanup just find, mask, and fill. We don't need the same resolution IR
input just to do this. For all modes other than Attenuate, a lower resolution
IR image works just fine to find and mask imperfections. Testing has shown
almost identical results as low as 600 dpi on a 3600 dpi optical image, and
150 dpi catching hair and large dust.

IR cleaning no longer needs to take 2x as long in processing :)

Also included are tools to manually align the IR layer when auto alignment
doesn't quite work.

Attenuate is an experimental cleanup technique that attempts to negate detections on the IR exposure while amplying the optical pixels where they are not completely blocked, preserving original pixel data that was partially obscured.

### Compare without rescanning
Switching man of the settings including the cleanup mode re-applies them to the scanneed imagery in memory without requiring another scan. Flip
the viewer between **Raw** and **Processed** to see exactly what it changed,
and go back to any earlier scan of the session from the film strip.

## Getting started

1. **Connect** the scanner. The toolbar shows *● Scanner ready*; Candela
   reconnects by itself if the scanner is unplugged or switched off.
2. **Load a frame**: film in the holder, holder in until the frame sits in
   the scanner.
3. **Set up** on the left. The defaults scan at 3600 dpi in fast mode and
   save a 16-bit TIFF.
4. **Scan**, or press QuickScan on the scanner. Each scan calibrates first
   (the carriage moves to its white strip), then the image streams in.
5. **Scan area**: drag on the image; the next scans cover only that area.
   **Crop** sets the saved file's edges, by hand or automatically.
6. **A whole holder**: set the frames under *Batch* and press **Batch**.

## Toolbar

| | What it does |
|---|---|
| **Scan** | One frame, with the current settings. |
| **Batch (N frames)** | N frames, with a countdown between them to move the holder. |
| **Scan next now** | During the countdown: scan without waiting. |
| **Stop batch** | During the countdown at once; during a scan, after that frame. |
| **Stop now** | During a single scan, or once a batch is set to stop after its frame: stops the scan at once. The scanner parks and nothing is saved. A stop during calibration takes effect when the image pass begins. |
| **Status** | *Scanner ready*, *Connecting…* or *No scanner* (hover for why). |
| **Help** | This pane. |

## Viewer

The viewer only changes what you see, never the files.

| | What it does |
|---|---|
| **Raw** | The scan as it came off the scanner. |
| **Processed** | After infrared cleanup. |
| **Infrared** | The infrared pass: defects show dark. |
| **Invert** | A negative preview: inverted, film base removed, leveled on the raw scan so Raw and Processed compare like with like. A viewing aid, not a conversion. Off, color is shown at gamma 2.2 (linear data looks dark). |

The line beside it lists the files written, the scan's size, resolution,
exposure and time, and what cleanup did. While the infrared pass runs, it streams into the viewer in gray.

**On the image:** the scan area is orange, the crop blue. Drag a corner or
side of either to resize it, inside the crop to move it, elsewhere inside the
scan area to draw a new crop, and outside it to draw a new scan area.

### Film strip
Every scan of the session appears along the bottom, newest on the right.
**Click** one to show it again and adjust it: change its cleanup mode, align
its infrared, compare Raw and Processed; changes rewrite that scan's
processed file. **Right-click** for *Show in Finder*. The scans are kept, as
scanned, in a cache that is cleared when Candela quits.

### Aligning the infrared by hand
The infrared pass lands a few pixels off the color pass, by a different
amount each scan. Candela lines the two up on the picture itself: dense dye
absorbs a little infrared, so the infrared shows the picture's edges too.
Where those are too faint (a thin or flat frame), it lines them up on the
dust instead. **Align IR** shows which it used. If the alignment did not
work well, or you want to check:

1. Switch on **Align IR**. The raw scan shows, with the infrared laid over it:
   its detections as **red marks**, or (Red marks off) the infrared itself,
   half transparent.
2. Select **Manual** or **Drag** the overlay, or nudge it with the **arrow keys** (a quarter of an
   infrared pixel; with **Shift**, a whole one), until the red marks sit on
   the dust.
3. Stop for a moment: dust removal runs again with your offset. **Auto** goes
   back to the estimated one.

## Scan

| | What it does |
|---|---|
| **Resolution** | 3600 dpi suits 35 mm; higher is slower and larger, lower quicker. |
| **Fast mode** | About 2x faster, about 1.4x the noise (see above). |
| **Auto exposure** | A quick 300 dpi preview picks the longest exposure that does not clip. **Headroom** is how close to full scale the brightest part may come (0.9 = 90%). |
| **Exposure** | Without auto exposure, relative to the default. Scan time scales with it; noise falls with its square root. |
| **Exact black** | *Experimental.* Measures black with the image pass's own front-end settings, so black sits at the same level at every exposure. Exact in red and green, not yet in blue. |

## Infrared cleanup

With cleanup on, an infrared pass follows each frame.

| | What it does |
|---|---|
| **Off** | No infrared pass. |
| **Smart** | *Recommended.* Fills dust, hair and scratches with the film's grain where the color is dark under an infrared mark; corrects faint, broad marks; leaves fingerprints and image detail alone. |
| **Fill** | Fills every infrared mark from the film around it. |
| **Attenuate** | *Experimental.* Divides by the infrared only: recovers faint, translucent marks; opaque dust stays. |
| **Infrared pass** | Its resolution: the scan's, or lower for a shorter pass (see *Infrared dust removal, but FAST*). |

Color negative and slide film. Black-and-white silver film and Kodachrome
block infrared in the image itself; those scans are left unchanged. The film
holder's black edge is recognized and left out.

## Processing

**Gamma** of the processed file: 1.0 keeps the linear scan data; 1.8 or 2.2
for tools that expect gamma-encoded scans such as NLP. The raw scan always stays linear.

## Scan area

The bounds of the physical scan area performed by the scanner: a smaller area is a shorter, faster scan, infrared
pass included. Enter **Left**, **Top**, **Width** and **Height** in mm, or
drag on the image: the viewer shows everything the scanner can reach, with
the last scan in its place, so the area can go past it. **Standard window**
is the scanner's 36.6 x 25 mm window; **Maximum** uses the experimented maxiumum travel of the scanner.

## Crop

The processed file's edges; the raw scan always keeps the whole scan area.

| | What it does |
|---|---|
| **Off** | The whole scan area. |
| **Auto** | The exposed frame, found in the scan. **Margin** is how far inside its edge to crop (positive, for a clean edge) or outside it (negative, keeping some border). Dragging it switches to Manual. |
| **Manual** | A rectangle, entered in mm or drawn on the image. |

Changing the crop re-applies it to the scan shown. Auto finds the frame
inside the holder's black edge, and inside any unexposed film beside it,
where a camera spaced frames unevenly. That edge, between the film base and a
thin frame, can be faint: Candela follows the camera's straight frame edge
along its whole length, so even a faint one stands out from the picture's
detail. Scan an area a little larger than the frame, and let the crop do the
framing.

## Batch

**Frames** per batch, and **seconds between frames** for the countdown.
**Tone between frames** plays a short sound as soon as a frame's last pass
has all its data, while the scanner is still parking: the carrier can be
moved on from then, without watching the screen. **Sound when done** plays
once a batch has scanned and saved all its frames (Hero, a short fanfare, by
default); not when a batch is stopped or a scan fails. Choose either sound
beside its switch (choosing one plays it).
*Scan next now*, or a scanner button set to *Start / advance batch*, ends the
countdown early.

## Scanner buttons

What **QuickScan** and **IntelliScan** on the scanner do: *Scan one frame*,
*Start / advance batch* (starts a batch, or skips the countdown in one),
*Stop batch* or *Nothing*.

## Output

Each frame can write up to three 16-bit TIFFs, all in one output folder,
each with its own name as defined in the name template field.

| | What it does |
|---|---|
| **Next number** | The `{n}` of the next frame, shared by its files. Numbers whose files exist are skipped: nothing is overwritten. |
| **Processed scan** | After infrared cleanup and processing. |
| **Raw scan** | As scanned: linear, before cleanup. Keep it to reprocess later. |
| **Infrared** | The infrared pass, in gray. |
| **Folder** | Where all output goes: **Browse…** picks it, **Open** shows it in Finder. |
| **Name** | A template for each kind of file, in the folder; a `/` makes subfolders (`raw/scan-raw-{n:04}`, `{date}/scan-{n:04}`), created when saving. The line below shows the next file it makes. |

**Name tokens:** {name_tokens}

## Tips

- Most settings explain themselves when you hover over them.
- `candela-ir` runs infrared cleanup on saved files:
  `candela-ir scan-raw-0001.tif --ir scan-ir-0001.tif -o clean.tif`

## About

Candela and its driver are free software under the GPL, version 3 or later.
The scanner's protocol comes from the reverse engineering of the SANE
project's genesys backend and of pyopticfilm, whose infrared pass the driver
follows.
