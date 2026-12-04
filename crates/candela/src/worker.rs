//! Scanner thread: owns the scanner for the whole session (every open boots
//! the ASIC), runs single scans and batches, streams the image pass to the
//! viewer, and polls the front-panel buttons while idle.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use candela::ir;
use opticfilm::{Area, Image, InfraredImage, ScanProgress, Scanner};

use candela::frame;

use crate::cache;
use crate::settings::{ButtonAction, CropMode, OutputFile, Settings};
use crate::stream::StreamPreview;

pub enum Command {
    Scan,
    Batch,
    /// During a batch countdown: scan the next frame now.
    ScanNow,
    /// Stop a batch after the current frame.
    Stop,
    /// Apply the current dust removal setting to the last scan again (from
    /// its kept color and infrared), and save it again.
    Reprocess,
    /// Reprocess the selected scan with this offset of its infrared pass (as
    /// `ir::Report::shift`), or None to estimate it again.
    Align(Option<(f32, f32)>),
    /// Load a scan of this session (by `ScanResult::id`) to adjust it.
    Select(usize),
}

/// How the infrared pass was laid over the color.
#[derive(Clone, Copy)]
pub struct Alignment {
    /// infrared(x + dx, y + dy) is color(x, y), in infrared pixels.
    pub shift: (f32, f32),
    /// What it was found from: Given when set by hand.
    pub found_from: ir::Registration,
    pub infrared_size: (usize, usize),
}

pub enum Event {
    Connected,
    Disconnected(String),
    Busy(String),
    Progress(f32),
    /// The image pass so far (downscaled, linear), and the area it covers;
    /// for the infrared pass, gray.
    Stream { image: Image, area: Area, infrared: bool },
    Countdown { next_frame: u32, frames: u32, remaining: Duration },
    /// The scanner is capturing a frame (of a batch, or a single scan): the
    /// scan can be stopped now.
    Capturing { batch: bool },
    /// The frame is captured (or the capture ended); processing follows.
    Captured,
    /// The scan was stopped by hand; the scanner parked.
    Stopped(String),
    Scanned(Box<ScanResult>),
    Error(String),
    Idle,
}

pub struct ScanResult {
    /// The scan's place in the session, for selecting it again.
    pub id: usize,
    /// Files written for the frame, the processed scan first.
    pub files: Vec<PathBuf>,
    pub width: usize,
    pub height: usize,
    pub dpi: u32,
    pub exposure: f64,
    pub gamma: f64,
    /// What dust removal did, if it ran.
    pub dust: Option<String>,
    /// The scan has an infrared pass, so its dust removal can be changed.
    pub infrared: bool,
    pub seconds: f32,
    pub area: Area,
    /// Downscaled, linear.
    pub preview: Image,
    /// The preview before dust removal (the raw scan): display levels come
    /// from it, so switching dust removal compares like with like.
    pub reference: Image,
    /// The infrared pass, downscaled, in gray.
    pub infrared_preview: Option<Image>,
    /// How dust removal laid the infrared over the color, if it ran.
    pub alignment: Option<Alignment>,
    /// The dust removal it was developed with.
    pub mode: Option<ir::Mode>,
    /// For the film strip: the processed scan, small (cropped).
    pub thumbnail: Image,
    /// The processed file's crop, as fractions of the scan: left, top,
    /// right, bottom.
    pub output_crop: Option<[f32; 4]>,
}

pub const PREVIEW_WIDTH: usize = 1400;
pub const THUMBNAIL_WIDTH: usize = 240;
const STREAM_INTERVAL: Duration = Duration::from_millis(200);

struct Worker {
    settings: Arc<Mutex<Settings>>,
    commands: Receiver<Command>,
    events: Sender<Event>,
    ctx: egui::Context,
    scanner: Option<Scanner>,
    /// Set by the UI's Stop now: the scanner stops the scan in progress.
    stop: Arc<AtomicBool>,
    /// The session's scans, by id.
    frames: Vec<Frame>,
    /// The selected scan, loaded: Reprocess and Align apply to it.
    current: Option<Kept>,
    cache_dir: PathBuf,
}

/// A scan of this session: how it was made and developed, with its color
/// and infrared, as scanned, in the cache.
#[derive(Clone)]
struct Frame {
    id: usize,
    /// Written at scan time: the raw scan and infrared, as asked for.
    files: Vec<PathBuf>,
    /// Where the processed scan goes.
    path: PathBuf,
    gamma: f64,
    exposure: f64,
    seconds: f32,
    area: Area,
    /// The infrared's offset, set by hand; None: estimated.
    shift: Option<(f32, f32)>,
    /// The dust removal it was last developed with.
    mode: Option<ir::Mode>,
    cache: PathBuf,
}

/// A frame loaded: its scan before dust removal and gamma encoding.
struct Kept {
    frame: Frame,
    image: Image,
    /// `image` downscaled, for the display levels of every development.
    preview: Image,
    infrared: Option<InfraredImage>,
    /// `infrared` downscaled, in gray.
    infrared_preview: Option<Image>,
}

impl Kept {
    fn new(frame: Frame, image: Image, infrared: Option<InfraredImage>) -> Self {
        Self {
            frame,
            preview: image.downscaled(PREVIEW_WIDTH),
            infrared_preview: infrared.as_ref().map(infrared_preview),
            image,
            infrared,
        }
    }
}

pub fn spawn(
    settings: Arc<Mutex<Settings>>,
    commands: Receiver<Command>,
    events: Sender<Event>,
    stop: Arc<AtomicBool>,
    ctx: egui::Context,
) {
    std::thread::spawn(move || {
        let cache_dir = cache::session_dir();
        Worker { settings, commands, events, ctx, scanner: None, stop, frames: Vec::new(), current: None, cache_dir }
            .run();
    });
}

enum Countdown {
    Elapsed,
    Stopped,
}

impl Worker {
    fn send(&self, event: Event) {
        let _ = self.events.send(event);
        self.ctx.request_repaint();
    }

    fn run(mut self) {
        loop {
            if self.scanner.is_none() {
                match Scanner::open() {
                    Ok(mut s) => {
                        s.set_infrared_frontend(self.settings.lock().unwrap().infrared_frontend);
                        s.set_stop(self.stop.clone());
                        self.scanner = Some(s);
                        self.send(Event::Connected);
                    }
                    Err(e) => {
                        self.send(Event::Disconnected(e.to_string()));
                        // Adjusting earlier scans needs no scanner.
                        match self.commands.recv_timeout(Duration::from_secs(3)) {
                            Ok(command) => {
                                self.adjust(command);
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                            Err(RecvTimeoutError::Timeout) => {}
                        }
                        continue;
                    }
                }
            }
            match self.commands.recv_timeout(Duration::from_millis(100)) {
                Ok(command) => match self.adjust(command) {
                    Some(Command::Scan) => self.single(),
                    Some(Command::Batch) => self.batch(),
                    _ => {}
                },
                Err(RecvTimeoutError::Timeout) => match self.button() {
                    Some(ButtonAction::ScanOne) => self.single(),
                    Some(ButtonAction::Batch) => self.batch(),
                    Some(ButtonAction::StopBatch | ButtonAction::Nothing) | None => {}
                },
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if let Some(scanner) = self.scanner.take() {
            let _ = scanner.close();
        }
        cache::clear(&self.cache_dir);
    }

    /// Adjusting a scan of this session, which needs no scanner; any other
    /// command is handed back.
    fn adjust(&mut self, command: Command) -> Option<Command> {
        match command {
            Command::Reprocess => self.reprocess(),
            Command::Align(shift) => {
                if let Some(kept) = self.current.as_mut() {
                    kept.frame.shift = shift;
                }
                self.reprocess();
            }
            Command::Select(id) => self.select(id),
            other => return Some(other),
        }
        None
    }

    /// The configured action of a button pressed since the last poll. A failed
    /// poll means the scanner went away: drop it so the loop reopens it.
    fn button(&mut self) -> Option<ButtonAction> {
        match self.scanner.as_mut()?.poll_button() {
            Ok(button) => Some(self.settings.lock().unwrap().button_action(button?)),
            Err(e) => {
                log::warn!("scanner lost: {e}");
                self.scanner = None;
                self.send(Event::Disconnected(e.to_string()));
                None
            }
        }
    }

    fn single(&mut self) {
        let _ = self.scan_frame(1, None);
        self.send(Event::Idle);
    }

    fn batch(&mut self) {
        let (frames, delay) = {
            let s = self.settings.lock().unwrap();
            (s.batch_frames.max(1), Duration::from_secs_f64(s.batch_delay_s.max(0.0)))
        };
        let mut completed = false;
        for frame in 1..=frames {
            if self.scan_frame(frame, Some(frames)).is_err() || self.stop_requested() {
                break;
            }
            if frame < frames && matches!(self.countdown(frame + 1, frames, delay), Countdown::Stopped) {
                break;
            }
            completed = frame == frames;
        }
        // All of it scanned and saved, not stopped or failed.
        let (on, sound) = {
            let s = self.settings.lock().unwrap();
            (s.done_tone, s.done_sound)
        };
        if completed && on {
            sound.play();
        }
        self.send(Event::Idle);
    }

    /// Waits `delay` for the holder to be moved; ScanNow or a button set to
    /// "Start / advance batch" cut it short.
    fn countdown(&mut self, next_frame: u32, frames: u32, delay: Duration) -> Countdown {
        let deadline = Instant::now() + delay;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Countdown::Elapsed;
            }
            self.send(Event::Countdown { next_frame, frames, remaining });
            match self.commands.try_recv() {
                Ok(Command::ScanNow) => return Countdown::Elapsed,
                Ok(Command::Stop) | Err(TryRecvError::Disconnected) => return Countdown::Stopped,
                _ => {}
            }
            match self.button() {
                Some(ButtonAction::Batch) => return Countdown::Elapsed,
                Some(ButtonAction::StopBatch) => return Countdown::Stopped,
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// True if a Stop arrived while scanning (other commands queued then are dropped).
    fn stop_requested(&self) -> bool {
        self.commands.try_iter().any(|c| matches!(c, Command::Stop))
    }

    fn scan_frame(&mut self, frame: u32, frames: Option<u32>) -> Result<(), ()> {
        let settings = self.settings.lock().unwrap().clone();
        let label = frames.map_or(String::new(), |n| format!("frame {frame}/{n}: "));
        let req = settings.request();
        let start = Instant::now();

        // Progress and the live image go straight from the scan thread to the UI.
        let events = self.events.clone();
        let ctx = self.ctx.clone();
        let mut stream: Option<StreamPreview> = None;
        let mut last_sent = Instant::now();
        let mut infrared_started = false;
        let mut ir_stream: Option<StreamPreview> = None;
        let ir_dpi = req.infrared.map_or(req.dpi, |ir| ir.dpi);
        let ir_label = format!("{label}infrared pass…");
        // Between batch frames, the tone as the frame's last pass has all its
        // data: the carrier can be moved while the scanner parks.
        let last_pass_infrared = req.infrared.is_some();
        let mut tone = (frames.is_some_and(|n| frame < n) && settings.batch_tone).then_some(settings.tone);
        let progress = move |p: &ScanProgress| {
            if p.fraction >= 1.0
                && p.infrared == last_pass_infrared
                && let Some(t) = tone.take()
            {
                t.play();
            }
            if p.infrared {
                if !infrared_started {
                    infrared_started = true;
                    let _ = events.send(Event::Busy(ir_label.clone()));
                }
                let s = ir_stream.get_or_insert_with(|| StreamPreview::new(p, PREVIEW_WIDTH, ir_dpi));
                s.feed(p.rows);
                let _ = events.send(Event::Progress(p.fraction));
                if last_sent.elapsed() >= STREAM_INTERVAL || p.fraction >= 1.0 {
                    let _ = events.send(Event::Stream { image: gray(&s.image), area: req.area, infrared: true });
                    last_sent = Instant::now();
                }
                ctx.request_repaint();
                return;
            }
            let s = stream.get_or_insert_with(|| StreamPreview::new(p, PREVIEW_WIDTH, req.dpi));
            s.feed(p.rows);
            let _ = events.send(Event::Progress(p.fraction));
            if last_sent.elapsed() >= STREAM_INTERVAL || p.fraction >= 1.0 {
                let _ = events.send(Event::Stream { image: s.image.clone(), area: req.area, infrared: false });
                last_sent = Instant::now();
            }
            ctx.request_repaint();
        };

        self.stop.store(false, Ordering::Relaxed);
        self.send(Event::Capturing { batch: frames.is_some() });
        let scanner = self.scanner.as_mut().expect("connected");
        let result = if settings.auto_exposure {
            let _ = self.events.send(Event::Busy(format!("{label}auto exposure preview…")));
            self.ctx.request_repaint();
            scanner.scan_auto_exposure(&req, settings.headroom, progress).map(|(scan, _)| scan)
        } else {
            let _ = self.events.send(Event::Busy(format!("{label}scanning…")));
            self.ctx.request_repaint();
            scanner.scan(&req, progress)
        };
        self.send(Event::Captured);
        let scan = match result {
            Ok(scan) => scan,
            Err(opticfilm::Error::Stopped) => {
                self.send(Event::Stopped(format!("{label}scan stopped; nothing saved")));
                // The pass parked mid-read: reopen (and reboot the ASIC), as
                // after a failure, so the next scan starts clean.
                self.scanner = None;
                return Err(());
            }
            Err(e) => {
                self.send(Event::Error(format!("{label}scan failed: {e}")));
                // Reopen (and reboot the ASIC) before the next scan.
                self.scanner = None;
                return Err(());
            }
        };
        // Presses during the scan are not meant for what comes next.
        if let Some(s) = self.scanner.as_mut() {
            let _ = s.clear_buttons();
            if req.infrared.is_some() {
                self.settings.lock().unwrap().infrared_frontend = s.infrared_frontend();
            }
        }

        // The frame's number, and its files' paths, from the settings now.
        let (processed, raw, infrared) = {
            let mut s = self.settings.lock().unwrap();
            let (number, dpi, dir) = (s.take_number(frame), s.dpi, s.output_dir.clone());
            let path = |o: &OutputFile| o.path(&dir, number, frame, dpi);
            let enabled = |o: &OutputFile| o.enabled.then(|| path(o));
            (path(&s.processed), enabled(&s.raw), enabled(&s.infrared))
        };
        let mut files = Vec::new();
        if let Some(path) = raw
            && self.write(&path, |p| scan.image.save_tiff(p))
        {
            files.push(path);
        }
        if let (Some(path), Some(ir)) = (infrared, &scan.infrared)
            && self.write(&path, |p| ir.save_tiff(p))
        {
            files.push(path);
        }
        let id = self.frames.len();
        let frame = Frame {
            id,
            files,
            path: processed,
            gamma: settings.save_gamma,
            exposure: scan.exposure,
            seconds: start.elapsed().as_secs_f32(),
            area: req.area,
            shift: None,
            mode: None,
            cache: self.cache_dir.join(format!("frame-{id}.bin")),
        };
        if let Err(e) = cache::store(&frame.cache, &scan.image, scan.infrared.as_ref()) {
            log::warn!("caching frame {id}: {e}");
        }
        self.frames.push(frame.clone());
        let mut kept = Kept::new(frame, scan.image, scan.infrared);
        let saved = self.develop(&mut kept, settings.dust.mode(), &label, true);
        self.current = Some(kept);
        saved
    }

    /// The selected scan again, with the dust removal and crop settings now.
    fn reprocess(&mut self) {
        let Some(mut kept) = self.current.take() else { return };
        let mode = if kept.infrared.is_some() { self.settings.lock().unwrap().dust.mode() } else { None };
        let _ = self.develop(&mut kept, mode, "", true);
        self.send(Event::Idle);
        self.current = Some(kept);
    }

    /// Loads a scan of this session from the cache and shows it as it was
    /// last developed, without saving.
    fn select(&mut self, id: usize) {
        if self.current.as_ref().is_some_and(|k| k.frame.id == id) {
            return;
        }
        let Some(frame) = self.frames.get(id).cloned() else { return };
        self.send(Event::Busy("loading the scan…".into()));
        match cache::load(&frame.cache) {
            Ok((image, infrared)) => {
                let mode = frame.mode;
                let mut kept = Kept::new(frame, image, infrared);
                let _ = self.develop(&mut kept, mode, "", false);
                self.current = Some(kept);
            }
            Err(e) => self.send(Event::Error(format!("loading the scan: {e}"))),
        }
        self.send(Event::Idle);
    }

    /// Writes one output file, its folder first; errors go to the viewer.
    fn write(&self, path: &Path, save: impl FnOnce(&Path) -> std::io::Result<()>) -> bool {
        let result = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| save(path));
        if let Err(e) = &result {
            self.send(Event::Error(format!("writing {}: {e}", path.display())));
        }
        result.is_ok()
    }

    /// Dust removal with `mode` (if the scan has infrared), gamma, save if
    /// `save`, and the result to the viewer. The scan in `kept` stays as
    /// scanned; its frame records the mode.
    fn develop(&mut self, kept: &mut Kept, mode: Option<ir::Mode>, label: &str, save: bool) -> Result<(), ()> {
        kept.frame.mode = mode;
        if let Some(f) = self.frames.get_mut(kept.frame.id) {
            *f = kept.frame.clone();
        }
        let frame = &kept.frame;
        let mut image = kept.image.clone();
        let mut alignment = None;
        let dust = match (&kept.infrared, mode) {
            (Some(ir), Some(mode)) => {
                self.send(Event::Busy(format!("{label}removing dust…")));
                let options = ir::Options { mode, shift: frame.shift, ..Default::default() };
                let (w, h) = (image.width, image.height);
                let report = ir::clean(&mut image.data, w, h, &ir.data, ir.width, ir.height, &options);
                log::info!("dust removal {mode:?}: {report:?}");
                if let Ok(r) = &report {
                    alignment = Some(Alignment {
                        shift: r.shift,
                        found_from: r.registered_on,
                        infrared_size: (ir.width, ir.height),
                    });
                }
                Some(match report {
                    Ok(r) if r.degenerate => "dust: skipped, the film blocks infrared".to_string(),
                    Ok(r) => format!(
                        "dust: {} defects, {} px repaired, {} filled; {} infrared-only marks left alone",
                        r.defects, r.repaired_pixels, r.filled_pixels, r.infrared_only + r.image_detail
                    ),
                    Err(e) => format!("dust: not removed ({e})"),
                })
            }
            (Some(_), None) => Some("dust: off (infrared kept)".to_string()),
            _ => None,
        };
        let preview = image.downscaled(PREVIEW_WIDTH);
        let (crop_mode, margin_mm, manual) = {
            let s = self.settings.lock().unwrap();
            (s.output_crop, s.crop_margin_mm, s.manual_crop)
        };
        let output_crop = match crop_mode {
            CropMode::Off => None,
            CropMode::Auto => Some(output_crop(kept, margin_mm)),
            CropMode::Manual => manual_fraction(manual, frame.area),
        };
        let thumbnail = match output_crop {
            Some(c) => crop(&preview, c).downscaled(THUMBNAIL_WIDTH),
            None => preview.downscaled(THUMBNAIL_WIDTH),
        };
        if let Some(c) = output_crop {
            image = crop(&image, c);
        }
        let mut files = frame.files.clone();
        if save && self.settings.lock().unwrap().processed.enabled {
            self.send(Event::Busy(format!("{label}saving…")));
            image.encode_gamma(frame.gamma);
            if !self.write(&frame.path, |p| image.save_tiff(p)) {
                return Err(());
            }
            files.insert(0, frame.path.clone());
        } else if !save && frame.path.exists() {
            files.insert(0, frame.path.clone());
        }
        self.send(Event::Scanned(Box::new(ScanResult {
            id: frame.id,
            mode,
            thumbnail,
            output_crop,
            files,
            width: image.width,
            height: image.height,
            dpi: image.dpi,
            gamma: frame.gamma,
            dust,
            infrared: kept.infrared.is_some(),
            exposure: frame.exposure,
            seconds: frame.seconds,
            area: frame.area,
            preview,
            reference: kept.preview.clone(),
            infrared_preview: kept.infrared_preview.clone(),
            alignment,
        })));
        Ok(())
    }
}

/// The exposed frame of a scan, `margin_mm` inside it (outside, if
/// negative), as fractions of the scan; found on its previews.
fn output_crop(kept: &Kept, margin_mm: f32) -> [f32; 4] {
    let p = &kept.preview;
    let ir: Option<Vec<u16>> = kept.infrared_preview.as_ref().map(|i| i.data.iter().step_by(3).copied().collect());
    let ir = ir.as_deref().zip(kept.infrared_preview.as_ref()).map(|(d, i)| (d, i.width, i.height));
    let b = frame::find(&p.data, p.width, p.height, ir);
    let (w, h) = (p.width as f32, p.height as f32);
    // Margin in preview pixels.
    let m = margin_mm / 25.4 * kept.image.dpi as f32 * w / kept.image.width as f32;
    let (l, r) = ((b.left + m).clamp(0.0, w), (b.right - m).clamp(0.0, w));
    let (t, bo) = ((b.top + m).clamp(0.0, h), (b.bottom - m).clamp(0.0, h));
    // Nothing left: the whole scan.
    if r - l < 8.0 || bo - t < 8.0 {
        return [0.0, 0.0, 1.0, 1.0];
    }
    [l / w, t / h, r / w, bo / h]
}

/// A crop in mm (left, top, width, height, in the holder's frame) as
/// fractions of a scan of `area`; None when they do not overlap.
fn manual_fraction([l, t, w, h]: [f32; 4], area: Area) -> Option<[f32; 4]> {
    let fx = |x: f32| ((x - area.left) / area.width).clamp(0.0, 1.0);
    let fy = |y: f32| ((y - area.top) / area.height).clamp(0.0, 1.0);
    let c = [fx(l), fy(t), fx(l + w), fy(t + h)];
    (c[2] - c[0] > 0.01 && c[3] - c[1] > 0.01).then_some(c)
}

/// `img` cut to `c` (fractions: left, top, right, bottom).
fn crop(img: &Image, c: [f32; 4]) -> Image {
    let px = |f: f32, n: usize| ((f * n as f32).round() as usize).min(n);
    let (x0, y0, x1, y1) = (px(c[0], img.width), px(c[1], img.height), px(c[2], img.width), px(c[3], img.height));
    let (w, h) = (x1.saturating_sub(x0).max(1), y1.saturating_sub(y0).max(1));
    let mut data = Vec::with_capacity(w * h * 3);
    for y in y0..y0 + h {
        let row = &img.data[3 * (y.min(img.height - 1) * img.width)..];
        data.extend_from_slice(&row[3 * x0..3 * (x0 + w).min(img.width)]);
    }
    Image { width: w, height: h, dpi: img.dpi, data }
}

/// The infrared pass as a gray preview image.
fn infrared_preview(ir: &InfraredImage) -> Image {
    let data = ir.data.iter().flat_map(|&v| [v; 3]).collect();
    Image { width: ir.width, height: ir.height, dpi: ir.dpi, data }.downscaled(PREVIEW_WIDTH)
}

/// The mean of each pixel's channels in all three: the infrared pass's
/// channels are three readings of the same light.
fn gray(img: &Image) -> Image {
    let mut out = img.clone();
    for p in out.data.as_chunks_mut::<3>().0 {
        let m = ((p.iter().map(|&v| u32::from(v)).sum::<u32>() + 1) / 3) as u16;
        *p = [m; 3];
    }
    out
}
