//! Candela: scan with a Plustek OpticFilm 8200i SE.

mod cache;
mod display;
mod help;
mod settings;
mod stream;
mod tone;
mod worker;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use opticfilm::{Area, EXPOSURE_RANGE, Image, OVERSCAN_TOP_MM, RESOLUTIONS};

use candela::ir::{Plane, Registration};

use crate::display::Look;
use crate::settings::{ButtonAction, CropMode, DustRemoval, NAME_HELP, OutputFile, Settings, Source, clamp_area};
use crate::tone::Tone;
use crate::worker::{Alignment, Command, Event, ScanResult};

const SETTINGS_KEY: &str = "settings";
/// The scan area, drawn on the image.
const SCAN_AREA: Color32 = Color32::from_rgb(255, 150, 40);
const MIN_CROP_MM: f32 = 2.0;

fn main() -> eframe::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1360.0, 900.0])
            .with_title("Candela")
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/candela-logo.png")).expect("the app icon is a PNG"),
            ),
        ..Default::default()
    };
    eframe::run_native("Candela", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

#[derive(PartialEq)]
enum Connection {
    Connecting,
    Connected,
    Disconnected(String),
}

/// What the viewer shows: a finished scan or the one coming in.
struct View {
    /// The processed scan, or the scan coming in.
    image: Image,
    /// The scan before infrared cleanup; the negative's levels come from it.
    raw: Option<Image>,
    /// The infrared pass, in gray.
    infrared: Option<Image>,
    area: Area,
    texture: Option<egui::TextureHandle>,
    /// What the texture holds: the image shown and how it is drawn.
    rendered: Option<(Source, Look)>,
    /// Set once the scan is saved.
    saved: Option<Saved>,
    /// The infrared pass coming in: shown linear, whatever is selected.
    streaming_infrared: bool,
    /// How dust removal laid the infrared over the color.
    alignment: Option<Alignment>,
    /// The processed file's crop, as fractions: left, top, right, bottom.
    output_crop: Option<[f32; 4]>,
    /// The infrared drawn over the color for aligning, and whether as red
    /// marks.
    overlay: Option<(egui::TextureHandle, bool)>,
}

/// A scan in the film strip.
struct StripItem {
    id: usize,
    thumbnail: Image,
    /// The thumbnail drawn, and how.
    texture: Option<(egui::TextureHandle, Look)>,
    files: Vec<PathBuf>,
}

/// Aligning the infrared over the color by hand.
struct Aligning {
    /// The offset shown, as `Alignment::shift`.
    shift: (f32, f32),
    /// When it was last changed, if not yet applied.
    changed: Option<Instant>,
    /// A drag: where it started, and the offset then.
    grab: Option<(Pos2, (f32, f32))>,
}

struct Saved {
    /// Files written, the processed scan first.
    files: Vec<PathBuf>,
    width: usize,
    height: usize,
    dpi: u32,
    exposure: f64,
    gamma: f64,
    dust: Option<String>,
    /// Dust removal can be changed after the scan.
    infrared: bool,
    seconds: f32,
}

/// A crop drag in progress, in mm.
/// A drag on the image, of the scan area or the crop.
struct Drag {
    crop: bool,
    kind: DragKind,
}

enum DragKind {
    /// Drawing a new rectangle from a corner.
    New { anchor: Pos2 },
    Move { grab: Pos2, start: [f32; 4] },
    Corner { opposite: Pos2 },
    /// One side (left, top, right, bottom) of `start`.
    Edge { side: usize, start: [f32; 4] },
}

struct App {
    settings: Arc<Mutex<Settings>>,
    commands: Sender<Command>,
    events: Receiver<Event>,
    connection: Connection,
    busy: Option<String>,
    progress: Option<f32>,
    countdown: Option<(u32, u32, Duration)>,
    /// The scanner is capturing a frame: Some(true) in a batch.
    capturing: Option<bool>,
    /// A batch is running, and it was asked to stop after this frame.
    in_batch: bool,
    stop_after_frame: bool,
    /// Tells the scanner to stop the scan in progress.
    stop: Arc<AtomicBool>,
    error: Option<String>,
    /// Not an error: e.g. that a scan was stopped.
    notice: Option<String>,
    view: Option<View>,
    drag: Option<Drag>,
    /// The help pane is open.
    help: bool,
    /// Aligning the infrared by hand.
    aligning: Option<Aligning>,
    /// The session's scans, oldest first, and the one shown.
    strip: Vec<StripItem>,
    selected: Option<usize>,
    help_cache: egui_commonmark::CommonMarkCache,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut settings: Settings = cc.storage.and_then(|s| eframe::get_value(s, SETTINGS_KEY)).unwrap_or_default();
        settings.migrate();
        let settings = Arc::new(Mutex::new(settings));
        let (commands, command_rx) = channel();
        let (event_tx, events) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        worker::spawn(settings.clone(), command_rx, event_tx, stop.clone(), cc.egui_ctx.clone());
        Self {
            settings,
            commands,
            events,
            connection: Connection::Connecting,
            busy: None,
            progress: None,
            countdown: None,
            capturing: None,
            in_batch: false,
            stop_after_frame: false,
            stop,
            error: None,
            notice: None,
            view: None,
            drag: None,
            help: false,
            aligning: None,
            strip: Vec::new(),
            selected: None,
            help_cache: Default::default(),
        }
    }

    fn handle_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Connected => self.connection = Connection::Connected,
                Event::Disconnected(e) => self.connection = Connection::Disconnected(e),
                Event::Busy(what) => {
                    self.busy = Some(what);
                    self.progress = None;
                    self.countdown = None;
                    self.error = None;
                    self.notice = None;
                }
                Event::Progress(f) => self.progress = Some(f),
                Event::Stream { image, area, infrared } => {
                    self.aligning = None;
                    self.show(image, None, None, area, None);
                    if let Some(v) = self.view.as_mut() {
                        v.streaming_infrared = infrared;
                    }
                }
                Event::Countdown { next_frame, frames, remaining } => {
                    self.countdown = Some((next_frame, frames, remaining));
                    self.busy = None;
                }
                Event::Scanned(r) => self.show_result(*r),
                Event::Capturing { batch } => {
                    self.capturing = Some(batch);
                    self.in_batch = batch;
                }
                Event::Captured => self.capturing = None,
                Event::Stopped(what) => self.notice = Some(what),
                Event::Error(e) => self.error = Some(e),
                Event::Idle => {
                    self.busy = None;
                    self.progress = None;
                    self.countdown = None;
                    self.capturing = None;
                    self.in_batch = false;
                    self.stop_after_frame = false;
                }
            }
        }
    }

    fn show(&mut self, image: Image, raw: Option<Image>, infrared: Option<Image>, area: Area, saved: Option<Saved>) {
        let texture = self.view.take().and_then(|v| v.texture);
        self.view = Some(View {
            image,
            raw,
            infrared,
            area,
            texture,
            rendered: None,
            saved,
            streaming_infrared: false,
            alignment: None,
            overlay: None,
            output_crop: None,
        });
    }

    fn show_result(&mut self, r: ScanResult) {
        let item = StripItem { id: r.id, thumbnail: r.thumbnail, texture: None, files: r.files.clone() };
        match self.strip.iter_mut().find(|i| i.id == r.id) {
            Some(i) => *i = item,
            None => self.strip.push(item),
        }
        self.selected = Some(r.id);
        // The dust removal setting shows the scan's.
        if r.infrared {
            self.settings.lock().unwrap().dust = DustRemoval::from_mode(r.mode);
        }
        let saved = Saved {
            files: r.files,
            width: r.width,
            height: r.height,
            dpi: r.dpi,
            exposure: r.exposure,
            gamma: r.gamma,
            dust: r.dust,
            infrared: r.infrared,
            seconds: r.seconds,
        };
        self.show(r.preview, Some(r.reference), r.infrared_preview, r.area, Some(saved));
        if let Some(v) = self.view.as_mut() {
            v.alignment = r.alignment;
            v.output_crop = r.output_crop;
        }
        // Follow the offset used, unless one is still being set.
        match (&mut self.aligning, r.alignment) {
            (Some(a), Some(used)) if a.changed.is_none() && a.grab.is_none() => a.shift = used.shift,
            (Some(_), None) => self.aligning = None,
            _ => {}
        }
    }

    /// A hand-set offset is applied once it has been left alone a moment.
    fn apply_alignment(&mut self, ctx: &egui::Context) {
        let idle = self.idle();
        let Some(a) = self.aligning.as_mut() else { return };
        let Some(changed) = a.changed else { return };
        if a.grab.is_none() && idle && changed.elapsed() >= ALIGN_APPLY_DELAY {
            a.changed = None;
            let _ = self.commands.send(Command::Align(Some(a.shift)));
        } else {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn idle(&self) -> bool {
        self.connection == Connection::Connected && self.busy.is_none() && self.countdown.is_none()
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let idle = self.idle();
            let (frames, scan_hint, batch_hint, stop_hint) = {
                let s = self.settings.lock().unwrap();
                (
                    s.batch_frames,
                    buttons_for(&s, ButtonAction::ScanOne),
                    buttons_for(&s, ButtonAction::Batch),
                    buttons_for(&s, ButtonAction::StopBatch),
                )
            };
            if ui.add_enabled(idle, egui::Button::new("Scan")).on_hover_text(&scan_hint).clicked() {
                self.send(Command::Scan);
            }
            if ui
                .add_enabled(idle, egui::Button::new(format!("Batch ({frames} frames)")))
                .on_hover_text(&batch_hint)
                .clicked()
            {
                self.send(Command::Batch);
            }
            if self.countdown.is_some() {
                if ui.button("Scan next now").on_hover_text(&batch_hint).clicked() {
                    self.send(Command::ScanNow);
                }
                if ui.button("Stop batch").on_hover_text(&stop_hint).clicked() {
                    self.send(Command::Stop);
                }
            } else if self.busy.is_some() {
                if self.in_batch && !self.stop_after_frame {
                    if ui.button("Stop batch after this frame").on_hover_text(&stop_hint).clicked() {
                        self.send(Command::Stop);
                        self.stop_after_frame = true;
                    }
                } else if self.capturing.is_some()
                    && ui
                        .button("Stop now")
                        .on_hover_text("Stop this scan: the scanner parks at once, and nothing is saved")
                        .clicked()
                {
                    self.stop.store(true, Ordering::Relaxed);
                    // Ends a batch too, should the frame finish first.
                    self.send(Command::Stop);
                }
            }

            ui.separator();
            match &self.connection {
                Connection::Connecting => {
                    ui.label("Connecting…");
                }
                Connection::Connected => {
                    ui.colored_label(Color32::from_rgb(60, 170, 90), "● Scanner ready");
                }
                Connection::Disconnected(e) => {
                    ui.colored_label(Color32::from_rgb(210, 80, 60), "● No scanner").on_hover_text(e);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.toggle_value(&mut self.help, "Help").on_hover_text("How to use Candela, and what every setting does");
            });
        });

        if let Some((next, frames, remaining)) = self.countdown {
            ui.label(
                egui::RichText::new(format!(
                    "Move the holder to frame {next}/{frames}: scanning in {:.0} s",
                    remaining.as_secs_f32().ceil()
                ))
                .size(18.0)
                .strong(),
            );
        } else if let Some(what) = &self.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(what);
            });
            if let Some(f) = self.progress {
                ui.add(egui::ProgressBar::new(f).show_percentage());
            }
        }
        if let Some(n) = &self.notice {
            ui.weak(n);
        }
        if let Some(e) = &self.error {
            ui.colored_label(Color32::from_rgb(210, 80, 60), e);
        }
    }

    fn settings_panel(&mut self, ui: &mut egui::Ui) {
        let idle = self.idle();
        let mut s = self.settings.lock().unwrap();
        ui.heading("Scan");
        ui.add_enabled_ui(idle, |ui| {
            egui::ComboBox::from_label("Resolution")
                .selected_text(format!("{} dpi", s.dpi))
                .show_ui(ui, |ui| {
                    for dpi in RESOLUTIONS {
                        ui.selectable_value(&mut s.dpi, dpi, format!("{dpi} dpi"));
                    }
                });
            switch(ui, &mut s.fast, "Fast mode")
                .on_hover_text("One CCD row per line: ~2x faster image pass, ~1.4x noise");

            ui.add_space(6.0);
            switch(ui, &mut s.auto_exposure, "Auto exposure")
                .on_hover_text("A quick preview picks the longest exposure that does not clip");
            if s.auto_exposure {
                ui.add(egui::Slider::new(&mut s.headroom, 0.5..=1.0).text("headroom"));
            } else {
                ui.add(egui::Slider::new(&mut s.exposure, EXPOSURE_RANGE).text("exposure"))
                    .on_hover_text("Relative to the default; scan time scales with it, noise falls ~1/sqrt");
            }
            switch(ui, &mut s.exact_black, "Exact black (experimental)");
        });

        ui.separator();
        ui.heading("Infrared cleanup");
        ui.add_enabled_ui(idle, |ui| {
            let dust_before = s.dust;
            egui::ComboBox::from_label("Mode")
                .selected_text(s.dust.label())
                .show_ui(ui, |ui| {
                    for d in DustRemoval::ALL {
                        ui.selectable_value(&mut s.dust, d, d.label()).on_hover_text(d.hint());
                    }
                })
                .response
                .on_hover_text(
                    "Dust and scratch removal from an infrared pass after each frame. Changing it \
                     re-applies to the last scan, if that had one, and saves its processed file again",
                );
            let last_has_infrared = self.view.as_ref().and_then(|v| v.saved.as_ref()).is_some_and(|v| v.infrared);
            if s.dust != dust_before && last_has_infrared {
                let _ = self.commands.send(Command::Reprocess);
            }
            if s.dust != DustRemoval::Off {
                let same = format!("Same as scan ({} dpi)", s.dpi);
                let selected = if s.ir_dpi.is_none_or(|d| d >= s.dpi) { same.clone() } else { format!("{} dpi", s.infrared_dpi()) };
                egui::ComboBox::from_label("Infrared pass")
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut s.ir_dpi, None, same);
                        let scan_dpi = s.dpi;
                        for &r in RESOLUTIONS.iter().rev().filter(|&&r| r < scan_dpi) {
                            ui.selectable_value(&mut s.ir_dpi, Some(r), format!("{r} dpi"));
                        }
                    })
                    .response
                    .on_hover_text(
                        "Resolution of the infrared pass. Lower is a shorter second pass, weaker on the smallest \
                         specks; the infrared is a few pixels blurrier than the color at 3600 dpi anyway",
                    );
            }
        });

        ui.separator();
        ui.heading("Processing");
        egui::ComboBox::from_label("Gamma")
            .selected_text(gamma_label(s.save_gamma))
            .show_ui(ui, |ui| {
                for g in [1.0, 1.8, 2.2] {
                    ui.selectable_value(&mut s.save_gamma, g, gamma_label(g));
                }
            })
            .response
            .on_hover_text(
                "Of the processed file: 1.0 is the linear scan data; 1.8 or 2.2 for tools that expect \
                 gamma-encoded scans. The raw scan stays linear",
            );

        ui.separator();
        ui.heading("Scan area");
        let mut area = s.scan_area;
        if area_fields(ui, "scan_area", &mut area).0 {
            s.scan_area = clamp_area(area, MIN_CROP_MM);
        }
        ui.horizontal(|ui| {
            let as_array = |a: Area| [a.left, a.top, a.width, a.height];
            if ui.button("Standard window").on_hover_text("The scanner's standard 36.6 x 25 mm window").clicked() {
                s.scan_area = as_array(Area::FULL_FRAME);
            }
            if ui
                .button("Maximum")
                .on_hover_text(format!("The window and {OVERSCAN_TOP_MM} mm above it: as far as the scanner safely reaches"))
                .clicked()
            {
                s.scan_area = as_array(Area::MAX);
            }
        });
        ui.label(egui::RichText::new("What the next scan reads. Drag on the image to set it.").small().weak());

        ui.separator();
        ui.heading("Crop");
        let mode_before = s.output_crop;
        ui.horizontal(|ui| {
            for mode in CropMode::ALL {
                ui.selectable_value(&mut s.output_crop, mode, mode.label()).on_hover_text(mode.hint());
            }
        });
        let mut settled = false;
        match s.output_crop {
            CropMode::Off => {}
            CropMode::Auto => {
                let margin = ui
                    .add(egui::Slider::new(&mut s.crop_margin_mm, CROP_MARGIN_MM).step_by(0.05).text("margin, mm"))
                    .on_hover_text(
                        "Positive: inside the frame's edge, for a clean edge; negative: outside it, keeping some border",
                    );
                settled = margin.drag_stopped() || (margin.changed() && !margin.dragged());
            }
            CropMode::Manual => {
                let mut crop = s.manual_crop;
                let (changed, done) = area_fields(ui, "manual_crop", &mut crop);
                if changed {
                    s.manual_crop = clamp_area(crop, MIN_CROP_MM);
                }
                settled = done;
                ui.label(egui::RichText::new("Drag inside the scan area to draw it; its corners and sides to adjust it.").small().weak());
            }
        }
        ui.label(egui::RichText::new("The processed file's edges; the raw scan keeps the whole area.").small().weak());
        // The crop applies to the scan shown too: at once when switched,
        // when a slider or number is let go.
        let has_scan = self.view.as_ref().is_some_and(|v| v.saved.is_some());
        if has_scan && (s.output_crop != mode_before || settled) {
            let _ = self.commands.send(Command::Reprocess);
        }

        ui.separator();
        ui.heading("Batch");
        ui.add_enabled_ui(idle, |ui| {
            ui.add(egui::Slider::new(&mut s.batch_frames, 1..=12).text("frames"));
            ui.add(egui::Slider::new(&mut s.batch_delay_s, 0.0..=60.0).text("s between frames"));
        });
        ui.horizontal(|ui| {
            switch(ui, &mut s.batch_tone, "Tone between frames")
                .on_hover_text("A short sound as soon as a frame is captured, while the scanner parks: move the carrier on");
            ui.add_enabled_ui(s.batch_tone, |ui| {
                let before = s.tone;
                egui::ComboBox::from_id_salt("tone").selected_text(s.tone.label()).show_ui(ui, |ui| {
                    for tone in Tone::ALL {
                        ui.selectable_value(&mut s.tone, tone, tone.label());
                    }
                });
                // Choosing one plays it.
                if s.tone != before {
                    s.tone.play();
                }
            });
        });
        ui.horizontal(|ui| {
            switch(ui, &mut s.done_tone, "Sound when done")
                .on_hover_text("A sound when a batch has scanned and saved all its frames");
            ui.add_enabled_ui(s.done_tone, |ui| {
                let before = s.done_sound;
                egui::ComboBox::from_id_salt("done_sound").selected_text(s.done_sound.label()).show_ui(ui, |ui| {
                    for tone in Tone::ALL {
                        ui.selectable_value(&mut s.done_sound, tone, tone.label());
                    }
                });
                if s.done_sound != before {
                    s.done_sound.play();
                }
            });
        });

        ui.separator();
        ui.heading("Scanner buttons");
        let st: &mut Settings = &mut s;
        for (label, action) in [("QuickScan", &mut st.quickscan), ("IntelliScan", &mut st.intelliscan)] {
            egui::ComboBox::from_label(label).selected_text(action.label()).show_ui(ui, |ui| {
                for a in ButtonAction::ALL {
                    ui.selectable_value(action, a, a.label());
                }
            });
        }

        ui.separator();
        let nothing = s.enabled_outputs().is_empty();
        let infrared_on = s.dust != DustRemoval::Off;
        let Settings { processed, raw, infrared, next_number, dpi, output_dir, .. } = &mut *s;
        ui.horizontal(|ui| {
            ui.heading("Output");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(egui::DragValue::new(next_number).range(1..=999_999))
                    .on_hover_text("{n} in the names; shared by a frame's files");
                ui.label("Next number");
            });
        });
        let (number, dpi) = (*next_number, *dpi);
        ui.horizontal(|ui| {
            ui.label("Folder");
            if ui.button("Browse…").on_hover_text("Choose the folder all output goes in").clicked()
                && let Some(dir) = rfd::FileDialog::new().set_directory(&*output_dir).pick_folder()
            {
                *output_dir = dir;
            }
            if ui.button("Open").on_hover_text("Show it in Finder").clicked() {
                let _ = std::fs::create_dir_all(&*output_dir);
                let _ = std::process::Command::new("open").arg(&*output_dir).spawn();
            }
        });
        ui.label(egui::RichText::new(output_dir.display().to_string()).small());
        output_ui(ui, processed, "Processed scan", "After infrared cleanup and processing", true, number, dpi);
        output_ui(ui, raw, "Raw scan", "As scanned: linear, before infrared cleanup", true, number, dpi);
        output_ui(ui, infrared, "Infrared", "The infrared pass", infrared_on, number, dpi);
        if nothing {
            ui.label(egui::RichText::new("Nothing will be saved").small().color(Color32::from_rgb(210, 140, 60)));
        }
    }

    /// The session's scans: click one to show and adjust it again;
    /// right-click to find its files.
    fn film_strip(&mut self, ui: &mut egui::Ui) {
        let idle = self.idle();
        let look = if self.settings.lock().unwrap().invert { Look::Negative } else { Look::Brightened };
        let mut select = None;
        ui.add_space(4.0);
        egui::ScrollArea::horizontal().stick_to_right(true).show(ui, |ui| {
            ui.horizontal(|ui| {
                for item in &mut self.strip {
                    if item.texture.as_ref().map(|t| t.1) != Some(look) {
                        let image = display::render(&item.thumbnail, look, None);
                        let name = format!("strip-{}", item.id);
                        item.texture = Some((ui.ctx().load_texture(name, image, egui::TextureOptions::LINEAR), look));
                    }
                    let Some((texture, _)) = &item.texture else { continue };
                    let aspect = item.thumbnail.width as f32 / item.thumbnail.height.max(1) as f32;
                    let size = Vec2::new(STRIP_HEIGHT * aspect, STRIP_HEIGHT);
                    let selected = self.selected == Some(item.id);
                    ui.vertical(|ui| {
                        let response = ui.add(egui::Image::new((texture.id(), size)).sense(Sense::click()));
                        let stroke = if selected {
                            Stroke::new(3.0, ui.visuals().selection.stroke.color)
                        } else {
                            Stroke::new(1.0, ui.visuals().weak_text_color())
                        };
                        ui.painter().rect_stroke(response.rect, 2.0, stroke, StrokeKind::Outside);
                        let name = item.files.first().map_or_else(|| format!("scan {} (not saved)", item.id + 1), |p| file_name(p));
                        ui.label(egui::RichText::new(name).small());
                        if response.clicked() && idle && !selected {
                            select = Some(item.id);
                        }
                        let response = if idle { response.on_hover_text("Show and adjust this scan") } else { response };
                        response.context_menu(|ui| {
                            if let Some(first) = item.files.first() {
                                if ui.button("Show in Finder").clicked() {
                                    let _ = std::process::Command::new("open").arg("-R").arg(first).spawn();
                                    ui.close();
                                }
                            } else {
                                ui.label("Not saved");
                            }
                        });
                    });
                }
            });
        });
        if let Some(id) = select {
            // A hand-set offset belongs to the scan it was set on.
            self.aligning = None;
            self.send(Command::Select(id));
        }
    }

    fn viewer(&mut self, ui: &mut egui::Ui) {
        // The panel's width, before anything above the image can widen it.
        let width = ui.available_width();
        let (source, invert, align_red) = {
            let mut s = self.settings.lock().unwrap();
            let has_infrared = self.view.as_ref().is_some_and(|v| v.infrared.is_some());
            ui.horizontal_wrapped(|ui| {
                for source in Source::ALL {
                    let available = source != Source::Infrared || has_infrared;
                    ui.add_enabled_ui(available, |ui| {
                        ui.selectable_value(&mut s.source, source, source.label())
                            .on_hover_text(match source {
                                Source::Raw => "As scanned",
                                Source::Processed => "After infrared cleanup",
                                Source::Infrared => "The infrared pass",
                            })
                            .on_disabled_hover_text("This scan has no infrared pass");
                    });
                }
                switch(ui, &mut s.invert, "Invert").on_hover_text("Negative preview: inverted, film base removed");
                if let Some(used) = self.view.as_ref().and_then(|v| v.alignment) {
                    ui.separator();
                    let mut on = self.aligning.is_some();
                    if switch(ui, &mut on, "Align IR")
                        .on_hover_text(
                            "Lay the infrared over the raw scan and move it by hand: drag it, or use the arrow \
                             keys (Shift: whole pixels). Dust removal follows when you stop.",
                        )
                        .changed()
                    {
                        self.aligning = on.then_some(Aligning { shift: used.shift, changed: None, grab: None });
                    }
                    if let Some(a) = &mut self.aligning {
                        switch(ui, &mut s.align_red, "Red marks")
                            .on_hover_text("The infrared's detections in red, rather than the infrared itself");
                        let manual = used.found_from == Registration::Given || a.changed.is_some();
                        let how = match used.found_from {
                            _ if manual => "by hand",
                            Registration::Edges => "from the picture",
                            Registration::Defects => "from the dust",
                            _ => "estimated",
                        };
                        ui.label(format!("{:+.2}, {:+.2} IR px ({how})", a.shift.0, a.shift.1));
                        if ui.add_enabled(manual, egui::Button::new("Auto")).on_hover_text("Estimate it again").clicked() {
                            a.changed = None;
                            let _ = self.commands.send(Command::Align(None));
                        }
                    }
                }
                ui.separator();
                if let Some(saved) = self.view.as_ref().and_then(|v| v.saved.as_ref()) {
                    if saved.files.is_empty() {
                        ui.strong("not saved");
                    } else {
                        ui.strong(saved.files.iter().map(|p| file_name(p)).collect::<Vec<_>>().join(", "));
                    }
                    ui.label(format!(
                        "{}x{} px, {} dpi, exposure {:.2}, gamma {:.1}, {:.1} s",
                        saved.width, saved.height, saved.dpi, saved.exposure, saved.gamma, saved.seconds
                    ));
                    if let Some(dust) = &saved.dust {
                        ui.label(dust);
                    }
                } else if self.view.is_some() {
                    ui.label("scanning…");
                }
            });
            (s.source, s.invert, s.align_red)
        };
        // Aligning shows the raw scan: its dust is what the infrared lines up with.
        let source = if self.aligning.is_some() { Source::Raw } else { source };

        let Some(view) = self.view.as_mut() else {
            ui.centered_and_justified(|ui| {
                ui.label("No scan yet. Press Scan, or the QuickScan button on the scanner.");
            });
            return;
        };
        // Color drawn at gamma 2.2 (linear data looks dark), the infrared
        // linear; inverted with the raw scan's levels for raw and processed
        // alike.
        let color = if invert { Look::Negative } else { Look::Brightened };
        let (source, look) = match source {
            _ if view.streaming_infrared => (Source::Processed, Look::Linear),
            Source::Infrared if view.infrared.is_some() => {
                (Source::Infrared, if invert { Look::Negative } else { Look::Linear })
            }
            Source::Raw if view.raw.is_some() => (Source::Raw, color),
            _ => (Source::Processed, color),
        };
        if view.rendered != Some((source, look)) || view.texture.is_none() {
            let (image, reference) = match source {
                Source::Raw => (view.raw.as_ref().unwrap_or(&view.image), view.raw.as_ref()),
                Source::Infrared => (view.infrared.as_ref().unwrap_or(&view.image), None),
                Source::Processed => (&view.image, view.raw.as_ref()),
            };
            let image = display::render(image, look, reference);
            match &mut view.texture {
                Some(t) if t.size() == image.size => t.set(image, egui::TextureOptions::LINEAR),
                t => *t = Some(ui.ctx().load_texture("view", image, egui::TextureOptions::LINEAR)),
            }
            view.rendered = Some((source, look));
        }

        // The whole scannable range, with the scan placed where it was
        // made, so the scan area can be dragged past the last scan.
        let max = Area::MAX;
        let avail = Vec2::new(ui.available_width().min(width), ui.available_height());
        let aspect = max.width / max.height;
        let size = if avail.x / avail.y.max(1.0) > aspect {
            Vec2::new(avail.y * aspect, avail.y)
        } else {
            Vec2::new(avail.x, avail.x / aspect)
        };
        let (canvas, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter_at(canvas);
        painter.rect_filled(canvas, 0.0, ui.visuals().extreme_bg_color);
        // Screen <-> mm in the holder's frame.
        let to_mm = |p: Pos2| {
            Pos2::new(
                max.left + (p.x - canvas.left()) / canvas.width() * max.width,
                max.top + (p.y - canvas.top()) / canvas.height() * max.height,
            )
        };
        let to_screen = |p: Pos2| {
            Pos2::new(
                canvas.left() + (p.x - max.left) / max.width * canvas.width(),
                canvas.top() + (p.y - max.top) / max.height * canvas.height(),
            )
        };
        let area = view.area;
        let rect = Rect::from_min_max(
            to_screen(Pos2::new(area.left, area.top)),
            to_screen(Pos2::new(area.left + area.width, area.top + area.height)),
        );
        let whole = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        if let Some(t) = &view.texture {
            painter.image(t.id(), rect, whole, Color32::WHITE);
        }

        if let (Some(a), Some(used), Some(ir)) = (self.aligning.as_mut(), view.alignment, view.infrared.as_ref()) {
            if view.overlay.as_ref().map(|o| o.1) != Some(align_red) {
                let image = overlay(ir, align_red);
                view.overlay = Some((ui.ctx().load_texture("overlay", image, egui::TextureOptions::LINEAR), align_red));
            }
            // Infrared pixels per screen point; the overlay sits at -shift.
            let (iw, ih) = used.infrared_size;
            let per_point = Vec2::new(iw as f32 / rect.width(), ih as f32 / rect.height());
            if let Some((t, _)) = &view.overlay {
                let offset = Vec2::new(-a.shift.0 / per_point.x, -a.shift.1 / per_point.y);
                painter.image(t.id(), rect.translate(offset), whole, Color32::WHITE);
            }
            if response.drag_started()
                && let Some(p) = response.interact_pointer_pos()
            {
                a.grab = Some((p, a.shift));
            }
            if response.dragged()
                && let (Some((p0, s0)), Some(p)) = (a.grab, response.interact_pointer_pos())
            {
                a.shift = (s0.0 - (p.x - p0.x) * per_point.x, s0.1 - (p.y - p0.y) * per_point.y);
                a.changed = Some(Instant::now());
            }
            if response.drag_stopped() {
                a.grab = None;
            }
            if ui.ctx().memory(|m| m.focused().is_none()) {
                let (step, keys) = ui.input(|i| {
                    let step = if i.modifiers.shift { 1.0 } else { ALIGN_STEP };
                    (step, [egui::Key::ArrowLeft, egui::Key::ArrowRight, egui::Key::ArrowUp, egui::Key::ArrowDown].map(|k| i.key_pressed(k)))
                });
                // Moving the overlay right lowers the shift.
                let moves = [(step, 0.0), (-step, 0.0), (0.0, step), (0.0, -step)];
                for (pressed, (dx, dy)) in keys.into_iter().zip(moves) {
                    if pressed {
                        a.shift = (a.shift.0 + dx, a.shift.1 + dy);
                        a.changed = Some(Instant::now());
                    }
                }
            }
            if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Move);
            }
            return;
        }

        let mut s = self.settings.lock().unwrap();
        // The crop shown, in mm: the manual one, or the one auto crop found.
        let crop_mm = match s.output_crop {
            CropMode::Off => None,
            CropMode::Auto => view.output_crop.map(|[l, t, r, b]| {
                [area.left + l * area.width, area.top + t * area.height, (r - l) * area.width, (b - t) * area.height]
            }),
            CropMode::Manual => Some(s.manual_crop),
        };
        let screen = |[l, t, w, h]: [f32; 4]| Rect::from_min_max(to_screen(Pos2::new(l, t)), to_screen(Pos2::new(l + w, t + h)));
        let scan_screen = screen(s.scan_area);
        let crop_screen = crop_mm.map(screen);

        // What a drag edits depends on where it starts: a corner or side of
        // the crop, then of the scan area, resizes it; inside the crop moves
        // it; elsewhere in the scan area draws a crop, outside it a scan area.
        if response.drag_started()
            && let Some(p) = response.interact_pointer_pos()
        {
            let mm = to_mm(p);
            let corner = |r: Rect| corners(r).iter().position(|c| c.distance(p) < GRAB);
            let side = |r: Rect| {
                let near = |a: f32, b: f32| (a - b).abs() < GRAB;
                let across = |lo: f32, hi: f32, v: f32| v > lo && v < hi;
                [
                    near(p.x, r.left()) && across(r.top(), r.bottom(), p.y),
                    near(p.y, r.top()) && across(r.left(), r.right(), p.x),
                    near(p.x, r.right()) && across(r.top(), r.bottom(), p.y),
                    near(p.y, r.bottom()) && across(r.left(), r.right(), p.x),
                ]
                .iter()
                .position(|&hit| hit)
            };
            let resize = |r: Rect, start: [f32; 4], crop: bool| {
                corner(r)
                    .map(|i| Drag { crop, kind: DragKind::Corner { opposite: to_mm(corners(r)[(i + 2) % 4]) } })
                    .or_else(|| side(r).map(|side| Drag { crop, kind: DragKind::Edge { side, start } }))
            };
            self.drag = crop_screen
                .zip(crop_mm)
                .and_then(|(r, c)| resize(r, c, true))
                .or_else(|| resize(scan_screen, s.scan_area, false))
                .or_else(|| {
                    crop_screen
                        .zip(crop_mm)
                        .filter(|(r, _)| r.contains(p))
                        .map(|(_, c)| Drag { crop: true, kind: DragKind::Move { grab: mm, start: c } })
                })
                .or(Some(Drag { crop: scan_screen.contains(p), kind: DragKind::New { anchor: mm } }));
        }
        if response.dragged()
            && let (Some(drag), Some(p)) = (&self.drag, response.interact_pointer_pos())
        {
            let mm = to_mm(p);
            let moved = match &drag.kind {
                DragKind::New { anchor } | DragKind::Corner { opposite: anchor } => rect_mm(*anchor, mm),
                DragKind::Move { grab, start } => {
                    let [l, t, w, h] = *start;
                    clamp_area([l + mm.x - grab.x, t + mm.y - grab.y, w, h], MIN_CROP_MM)
                }
                DragKind::Edge { side, start } => {
                    let [l, t, w, h] = *start;
                    let (r, b) = (l + w, t + h);
                    match side {
                        0 => rect_mm(Pos2::new(mm.x, t), Pos2::new(r, b)),
                        1 => rect_mm(Pos2::new(l, mm.y), Pos2::new(r, b)),
                        2 => rect_mm(Pos2::new(l, t), Pos2::new(mm.x, b)),
                        _ => rect_mm(Pos2::new(l, t), Pos2::new(r, mm.y)),
                    }
                }
            };
            if drag.crop {
                // Adjusting the crop by hand makes it the manual one.
                s.output_crop = CropMode::Manual;
                s.manual_crop = moved;
            } else {
                s.scan_area = moved;
            }
        }
        if response.drag_stopped()
            && let Some(drag) = self.drag.take()
            && drag.crop
            && view.saved.is_some()
        {
            // The crop applies to the scan shown.
            let _ = self.commands.send(Command::Reprocess);
        }

        let outline = |r: Rect, color: Color32| {
            painter.rect_stroke(r, 0.0, Stroke::new(2.0, color), StrokeKind::Middle);
            for c in corners(r) {
                painter.rect_filled(Rect::from_center_size(c, Vec2::splat(8.0)), 1.0, color);
            }
        };
        outline(scan_screen, SCAN_AREA);
        if s.output_crop == CropMode::Manual {
            outline(screen(s.manual_crop), CROP);
        } else if let Some(r) = crop_screen {
            outline(r, CROP);
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
    }
}

/// A rectangle's corners: left top, right top, right bottom, left bottom.
fn corners(r: Rect) -> [Pos2; 4] {
    [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()]
}

/// How near a corner or side, in points, a drag grabs it.
const GRAB: f32 = 10.0;

/// The processed file's crop, drawn on the scan.
const CROP: Color32 = Color32::from_rgb(60, 140, 255);
/// Range of the auto crop's margin.
const CROP_MARGIN_MM: std::ops::RangeInclusive<f32> = -2.0..=2.0;

/// Height of the film strip's thumbnails, in points.
const STRIP_HEIGHT: f32 = 84.0;

/// An arrow key moves the infrared this many of its pixels; with Shift, one.
const ALIGN_STEP: f32 = 0.25;
/// A hand-set offset is applied this long after the last change.
const ALIGN_APPLY_DELAY: Duration = Duration::from_millis(600);

/// The infrared for laying over the scan: its detections (darker than the
/// film around them) as bright red marks, or the infrared itself, its range
/// stretched and half transparent.
fn overlay(ir: &Image, red: bool) -> egui::ColorImage {
    let plane = Plane::from_fn(ir.width, ir.height, |x, y| f32::from(ir.data[3 * (y * ir.width + x)]));
    let around = plane.box_mean(OVERLAY_RADIUS);
    let rgba: Vec<u8> = plane
        .data
        .iter()
        .zip(&around.data)
        .flat_map(|(&v, &m)| {
            let t = v / m.max(1.0);
            if red {
                let a = ((OVERLAY_ONSET - t) / OVERLAY_RANGE).clamp(0.0, 1.0);
                [255, 0, 0, (a * 255.0) as u8]
            } else {
                let g = (((t - (1.0 - OVERLAY_RANGE * 3.0)) / (OVERLAY_RANGE * 3.0)).clamp(0.0, 1.0) * 255.0) as u8;
                [g, g, g, 150]
            }
        })
        .collect();
    egui::ColorImage::from_rgba_unmultiplied([ir.width, ir.height], &rgba)
}

/// Overlay: the film level from this many preview pixels around; marks
/// start this far below it and are full this much further.
const OVERLAY_RADIUS: usize = 12;
const OVERLAY_ONSET: f32 = 0.97;
const OVERLAY_RANGE: f32 = 0.06;

/// Left, top, width and height in mm as number fields. Whether they
/// changed, and whether a change is finished (not in the middle of a drag).
fn area_fields(ui: &mut egui::Ui, id: &str, v: &mut [f32; 4]) -> (bool, bool) {
    let (mut changed, mut done) = (false, false);
    egui::Grid::new(id).num_columns(4).show(ui, |ui| {
        for (i, label) in ["Left", "Top", "Width", "Height"].into_iter().enumerate() {
            ui.label(label);
            let r = ui.add(egui::DragValue::new(&mut v[i]).speed(0.05).fixed_decimals(1).suffix(" mm"));
            changed |= r.changed();
            done |= r.drag_stopped() || (r.changed() && !r.dragged());
            if i % 2 == 1 {
                ui.end_row();
            }
        }
    });
    (changed, done)
}

/// A rectangle from two opposite corners, limited to the scannable area.
fn rect_mm(a: Pos2, b: Pos2) -> [f32; 4] {
    let max = Area::MAX;
    let (x0, x1) = (a.x.min(b.x).max(max.left), a.x.max(b.x).min(max.left + max.width));
    let (y0, y1) = (a.y.min(b.y).max(max.top), a.y.max(b.y).min(max.top + max.height));
    [x0, y0, (x1 - x0).max(MIN_CROP_MM), (y1 - y0).max(MIN_CROP_MM)]
}

fn gamma_label(g: f64) -> String {
    if (g - 1.0).abs() < 1e-6 { "1.0 (linear)".into() } else { format!("{g:.1}") }
}

/// Hover text naming the scanner buttons set to `action`.
fn buttons_for(s: &Settings, action: ButtonAction) -> String {
    let names: Vec<&str> = [("QuickScan", s.quickscan), ("IntelliScan", s.intelliscan)]
        .into_iter()
        .filter(|(_, a)| *a == action)
        .map(|(n, _)| n)
        .collect();
    if names.is_empty() { "No scanner button".into() } else { format!("{} button", names.join(" / ")) }
}

/// One kind of output file: on or off, its name in the output folder, and
/// what the next one is called. Grayed out when off, or when `available`
/// is false (no infrared pass).
fn output_ui(ui: &mut egui::Ui, out: &mut OutputFile, title: &str, hint: &str, available: bool, number: u32, dpi: u32) {
    ui.group(|ui| {
        ui.set_width(ui.available_width());
        ui.add_enabled_ui(available, |ui| {
            switch(ui, &mut out.enabled, egui::RichText::new(title).strong())
                .on_hover_text(hint)
                .on_disabled_hover_text("Turn on infrared cleanup for an infrared pass");
            ui.add_enabled_ui(out.enabled, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Name");
                    ui.text_edit_singleline(&mut out.name).on_hover_text(NAME_HELP);
                });
                ui.label(egui::RichText::new(format!("→ {}", out.relative(number, 1, dpi))).small().weak());
            });
        });
    });
}

/// A labeled on/off switch; clicking the label flips it too.
fn switch(ui: &mut egui::Ui, on: &mut bool, label: impl Into<egui::WidgetText>) -> egui::Response {
    ui.horizontal(|ui| {
        let mut response = toggle(ui, on);
        let text = ui.add(egui::Label::new(label).sense(Sense::click()));
        if text.clicked() {
            *on = !*on;
            response.mark_changed();
        }
        response | text
    })
    .inner
}

/// An on/off switch.
fn toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = ui.spacing().interact_size.y * egui::vec2(1.8, 1.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(response.id, *on);
        let visuals = ui.style().interact_selectable(&response, *on);
        let rect = rect.expand(visuals.expansion);
        let radius = 0.5 * rect.height();
        ui.painter().rect(rect, radius, visuals.bg_fill, visuals.bg_stroke, StrokeKind::Inside);
        let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), t);
        ui.painter().circle(egui::pos2(x, rect.center().y), 0.75 * radius, visuals.bg_fill, visuals.fg_stroke);
    }
    response
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.handle_events();
        self.apply_alignment(ui.ctx());
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(4.0);
        });
        egui::Panel::left("settings").resizable(false).default_size(290.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.settings_panel(ui));
        });
        if !self.strip.is_empty() {
            egui::Panel::bottom("strip").resizable(false).show(ui, |ui| self.film_strip(ui));
        }
        if self.help {
            egui::Panel::right("help").resizable(true).default_size(340.0).show(ui, |ui| {
                self.help = help::show(ui, &mut self.help_cache);
            });
        }
        egui::CentralPanel::default_margins().show(ui, |ui| self.viewer(ui));
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &*self.settings.lock().unwrap());
    }
}
