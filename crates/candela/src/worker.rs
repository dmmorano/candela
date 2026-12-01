//! Scanner thread: owns the scanner for the whole session (every open boots
//! the ASIC), runs single scans and batches, streams the image pass to the
//! viewer, and polls the front-panel buttons while idle.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use opticfilm::{Area, Image, ScanProgress, Scanner};

use crate::settings::{ButtonAction, Settings};
use crate::stream::StreamPreview;

pub enum Command {
    Scan,
    Batch,
    /// During a batch countdown: scan the next frame now.
    ScanNow,
    /// Stop a batch after the current frame.
    Stop,
}

pub enum Event {
    Connected,
    Disconnected(String),
    Busy(String),
    Progress(f32),
    /// The image pass so far (downscaled, linear), and the area it covers.
    Stream { image: Image, area: Area },
    Countdown { next_frame: u32, frames: u32, remaining: Duration },
    Scanned(ScanResult),
    Error(String),
    Idle,
}

pub struct ScanResult {
    pub path: PathBuf,
    pub width: usize,
    pub height: usize,
    pub dpi: u32,
    pub exposure: f64,
    pub gamma: f64,
    pub seconds: f32,
    pub area: Area,
    /// Downscaled, linear.
    pub preview: Image,
}

pub const PREVIEW_WIDTH: usize = 1400;
const STREAM_INTERVAL: Duration = Duration::from_millis(200);

struct Worker {
    settings: Arc<Mutex<Settings>>,
    commands: Receiver<Command>,
    events: Sender<Event>,
    ctx: egui::Context,
    scanner: Option<Scanner>,
}

pub fn spawn(settings: Arc<Mutex<Settings>>, commands: Receiver<Command>, events: Sender<Event>, ctx: egui::Context) {
    std::thread::spawn(move || Worker { settings, commands, events, ctx, scanner: None }.run());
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
                    Ok(s) => {
                        self.scanner = Some(s);
                        self.send(Event::Connected);
                    }
                    Err(e) => {
                        self.send(Event::Disconnected(e.to_string()));
                        match self.commands.recv_timeout(Duration::from_secs(3)) {
                            Err(RecvTimeoutError::Disconnected) => return,
                            _ => continue,
                        }
                    }
                }
            }
            match self.commands.recv_timeout(Duration::from_millis(100)) {
                Ok(Command::Scan) => self.single(),
                Ok(Command::Batch) => self.batch(),
                Ok(Command::ScanNow | Command::Stop) => {}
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
    }

    /// The configured action of a button pressed since the last poll.
    fn button(&mut self) -> Option<ButtonAction> {
        let button = self.scanner.as_mut()?.poll_button().unwrap_or(None)?;
        Some(self.settings.lock().unwrap().button_action(button))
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
        for frame in 1..=frames {
            if self.scan_frame(frame, Some(frames)).is_err() || self.stop_requested() {
                break;
            }
            if frame < frames && matches!(self.countdown(frame + 1, frames, delay), Countdown::Stopped) {
                break;
            }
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
        let progress = move |p: &ScanProgress| {
            let s = stream.get_or_insert_with(|| StreamPreview::new(p, PREVIEW_WIDTH, req.dpi));
            s.feed(p.rows);
            let _ = events.send(Event::Progress(p.fraction));
            if last_sent.elapsed() >= STREAM_INTERVAL || p.fraction >= 1.0 {
                let _ = events.send(Event::Stream { image: s.image.clone(), area: req.area });
                last_sent = Instant::now();
            }
            ctx.request_repaint();
        };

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
        let scan = match result {
            Ok(scan) => scan,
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
        }

        self.send(Event::Busy(format!("{label}saving…")));
        let path = {
            let mut s = self.settings.lock().unwrap();
            if let Err(e) = std::fs::create_dir_all(&s.output_dir) {
                drop(s);
                self.send(Event::Error(format!("creating the output folder: {e}")));
                return Err(());
            }
            s.take_output_path(frame)
        };
        let preview = scan.image.downscaled(PREVIEW_WIDTH);
        let mut image = scan.image;
        image.encode_gamma(settings.save_gamma);
        if let Err(e) = image.save_tiff(&path) {
            self.send(Event::Error(format!("writing {}: {e}", path.display())));
            return Err(());
        }
        self.send(Event::Scanned(ScanResult {
            path,
            width: image.width,
            height: image.height,
            dpi: image.dpi,
            gamma: settings.save_gamma,
            exposure: scan.exposure,
            seconds: start.elapsed().as_secs_f32(),
            area: req.area,
            preview,
        }));
        Ok(())
    }
}
