//! Candela: scan with a Plustek OpticFilm 8200i SE.

mod display;
mod settings;
mod stream;
mod worker;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use opticfilm::{Area, EXPOSURE_RANGE, Image, OVERSCAN_TOP_MM, RESOLUTIONS};

use crate::settings::{ButtonAction, Display, NAME_HELP, Settings};
use crate::worker::{Command, Event, ScanResult};

const SETTINGS_KEY: &str = "settings";
const CROP_ON: Color32 = Color32::from_rgb(0, 200, 230);
const CROP_OFF: Color32 = Color32::from_rgb(230, 60, 50);
const MIN_CROP_MM: f32 = 2.0;

fn main() -> eframe::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1360.0, 900.0]).with_title("Candela"),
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
    image: Image,
    area: Area,
    texture: Option<egui::TextureHandle>,
    rendered: Option<Display>,
    /// Set once the scan is saved.
    saved: Option<Saved>,
}

struct Saved {
    path: PathBuf,
    width: usize,
    height: usize,
    dpi: u32,
    exposure: f64,
    gamma: f64,
    seconds: f32,
}

/// A crop drag in progress, in mm.
enum Drag {
    New { anchor: Pos2 },
    Move { grab: Pos2, start: [f32; 4] },
    Corner { opposite: Pos2 },
}

struct App {
    settings: Arc<Mutex<Settings>>,
    commands: Sender<Command>,
    events: Receiver<Event>,
    connection: Connection,
    busy: Option<String>,
    progress: Option<f32>,
    countdown: Option<(u32, u32, Duration)>,
    error: Option<String>,
    view: Option<View>,
    drag: Option<Drag>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let settings: Settings = cc.storage.and_then(|s| eframe::get_value(s, SETTINGS_KEY)).unwrap_or_default();
        let settings = Arc::new(Mutex::new(settings));
        let (commands, command_rx) = channel();
        let (event_tx, events) = channel();
        worker::spawn(settings.clone(), command_rx, event_tx, cc.egui_ctx.clone());
        Self {
            settings,
            commands,
            events,
            connection: Connection::Connecting,
            busy: None,
            progress: None,
            countdown: None,
            error: None,
            view: None,
            drag: None,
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
                }
                Event::Progress(f) => self.progress = Some(f),
                Event::Stream { image, area } => self.show(image, area, None),
                Event::Countdown { next_frame, frames, remaining } => {
                    self.countdown = Some((next_frame, frames, remaining));
                    self.busy = None;
                }
                Event::Scanned(r) => self.show_result(r),
                Event::Error(e) => self.error = Some(e),
                Event::Idle => {
                    self.busy = None;
                    self.progress = None;
                    self.countdown = None;
                }
            }
        }
    }

    fn show(&mut self, image: Image, area: Area, saved: Option<Saved>) {
        let texture = self.view.take().and_then(|v| v.texture);
        self.view = Some(View { image, area, texture, rendered: None, saved });
    }

    fn show_result(&mut self, r: ScanResult) {
        let saved = Saved {
            path: r.path,
            width: r.width,
            height: r.height,
            dpi: r.dpi,
            exposure: r.exposure,
            gamma: r.gamma,
            seconds: r.seconds,
        };
        self.show(r.preview, r.area, Some(saved));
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
            } else if self.busy.is_some() && ui.button("Stop batch after this frame").clicked() {
                self.send(Command::Stop);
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
            ui.checkbox(&mut s.fast, "Fast mode")
                .on_hover_text("One CCD row per line: ~2x faster image pass, ~1.4x noise");

            ui.add_space(6.0);
            ui.checkbox(&mut s.auto_exposure, "Auto exposure")
                .on_hover_text("A quick preview picks the longest exposure that does not clip");
            if s.auto_exposure {
                ui.add(egui::Slider::new(&mut s.headroom, 0.5..=1.0).text("headroom"));
            } else {
                ui.add(egui::Slider::new(&mut s.exposure, EXPOSURE_RANGE).text("exposure"))
                    .on_hover_text("Relative to the default; scan time scales with it, noise falls ~1/sqrt");
            }
            ui.checkbox(&mut s.exact_black, "Exact black (experimental)");
        });

        ui.separator();
        ui.heading("Area");
        let crop_label = if s.use_crop { "Crop: on" } else { "Crop: off" };
        let color = if s.use_crop { CROP_ON } else { CROP_OFF };
        if ui.add(egui::Button::new(egui::RichText::new(crop_label).color(color))).clicked() {
            s.use_crop = !s.use_crop;
        }
        let [l, t, w, h] = s.crop;
        ui.label(egui::RichText::new(format!("{w:.1} x {h:.1} mm at {l:.1}, {t:.1}")).small().weak())
            .on_hover_text("Drag on the image to draw a crop; drag inside it to move, at a corner to resize");
        ui.add_enabled(
            !s.use_crop,
            egui::Checkbox::new(&mut s.overscan, format!("Overscan (+{OVERSCAN_TOP_MM} mm at the top)")),
        )
        .on_hover_text("Without a crop: scan the full window plus a little above it");

        ui.separator();
        ui.heading("Batch");
        ui.add_enabled_ui(idle, |ui| {
            ui.add(egui::Slider::new(&mut s.batch_frames, 1..=12).text("frames"));
            ui.add(egui::Slider::new(&mut s.batch_delay_s, 0.0..=60.0).text("s between frames"));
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
        ui.heading("Output");
        ui.horizontal(|ui| {
            ui.label("Folder");
            if ui.button("Choose…").clicked()
                && let Some(dir) = rfd::FileDialog::new().set_directory(&s.output_dir).pick_folder()
            {
                s.output_dir = dir;
            }
            if ui.button("Open").clicked() {
                let _ = std::fs::create_dir_all(&s.output_dir);
                let _ = std::process::Command::new("open").arg(&s.output_dir).spawn();
            }
        });
        ui.label(egui::RichText::new(s.output_dir.display().to_string()).small());
        egui::ComboBox::from_label("File gamma")
            .selected_text(gamma_label(s.save_gamma))
            .show_ui(ui, |ui| {
                for g in [1.0, 1.8, 2.2] {
                    ui.selectable_value(&mut s.save_gamma, g, gamma_label(g));
                }
            })
            .response
            .on_hover_text("1.0 is the linear scan data; 1.8 or 2.2 for tools that expect gamma-encoded scans");
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.text_edit_singleline(&mut s.name).on_hover_text(NAME_HELP);
        });
        ui.horizontal(|ui| {
            ui.label("Next number");
            ui.add(egui::DragValue::new(&mut s.next_number).range(1..=999_999));
        });
        ui.label(egui::RichText::new(format!("→ {}.tif", s.file_name(s.next_number, 1))).small().weak());
    }

    fn viewer(&mut self, ui: &mut egui::Ui) {
        let mode = {
            let mut s = self.settings.lock().unwrap();
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("display")
                    .selected_text(display_label(s.display))
                    .show_ui(ui, |ui| {
                        for d in [Display::Linear, Display::Brightened, Display::Negative] {
                            ui.selectable_value(&mut s.display, d, display_label(d));
                        }
                    });
                if let Some(saved) = self.view.as_ref().and_then(|v| v.saved.as_ref()) {
                    ui.strong(file_name(&saved.path));
                    ui.label(format!(
                        "{}x{} px, {} dpi, exposure {:.2}, gamma {:.1}, {:.1} s",
                        saved.width, saved.height, saved.dpi, saved.exposure, saved.gamma, saved.seconds
                    ));
                    if ui.button("Show in Finder").clicked() {
                        let _ = std::process::Command::new("open").arg("-R").arg(&saved.path).spawn();
                    }
                } else if self.view.is_some() {
                    ui.label("scanning…");
                }
            });
            s.display
        };

        let Some(view) = self.view.as_mut() else {
            ui.centered_and_justified(|ui| {
                ui.label("No scan yet. Press Scan, or the QuickScan button on the scanner.");
            });
            return;
        };
        if view.rendered != Some(mode) || view.texture.is_none() {
            let image = display::render(&view.image, mode);
            match &mut view.texture {
                Some(t) if t.size() == image.size => t.set(image, egui::TextureOptions::LINEAR),
                t => *t = Some(ui.ctx().load_texture("view", image, egui::TextureOptions::LINEAR)),
            }
            view.rendered = Some(mode);
        }

        // Fit the image into the space left, keeping its aspect.
        let avail = ui.available_size();
        let aspect = view.image.width as f32 / view.image.height.max(1) as f32;
        let size = if avail.x / avail.y.max(1.0) > aspect {
            Vec2::new(avail.y * aspect, avail.y)
        } else {
            Vec2::new(avail.x, avail.x / aspect)
        };
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        if let Some(t) = &view.texture {
            painter.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }

        // Screen <-> mm in the frame of the scanned area.
        let area = view.area;
        let to_mm = |p: Pos2| {
            Pos2::new(
                area.left + (p.x - rect.left()) / rect.width() * area.width,
                area.top + (p.y - rect.top()) / rect.height() * area.height,
            )
        };
        let to_screen = |p: Pos2| {
            Pos2::new(
                rect.left() + (p.x - area.left) / area.width * rect.width(),
                rect.top() + (p.y - area.top) / area.height * rect.height(),
            )
        };

        let mut s = self.settings.lock().unwrap();
        let [l, t, w, h] = s.crop;
        let crop_screen = Rect::from_min_max(to_screen(Pos2::new(l, t)), to_screen(Pos2::new(l + w, t + h)));
        let corners = [crop_screen.left_top(), crop_screen.right_top(), crop_screen.right_bottom(), crop_screen.left_bottom()];

        if response.drag_started()
            && let Some(p) = response.interact_pointer_pos()
        {
            let mm = to_mm(p);
            self.drag = Some(if let Some(i) = corners.iter().position(|c| c.distance(p) < 12.0) {
                Drag::Corner { opposite: to_mm(corners[(i + 2) % 4]) }
            } else if crop_screen.contains(p) {
                Drag::Move { grab: mm, start: s.crop }
            } else {
                Drag::New { anchor: mm }
            });
        }
        if response.dragged()
            && let (Some(drag), Some(p)) = (&self.drag, response.interact_pointer_pos())
        {
            let mm = to_mm(p);
            s.crop = match drag {
                Drag::New { anchor } | Drag::Corner { opposite: anchor } => rect_mm(*anchor, mm),
                Drag::Move { grab, start } => {
                    let [l, t, w, h] = *start;
                    clamp_crop([l + mm.x - grab.x, t + mm.y - grab.y, w, h])
                }
            };
            s.use_crop = true;
        }
        if response.drag_stopped() {
            self.drag = None;
        }

        let color = if s.use_crop { CROP_ON } else { CROP_OFF };
        painter.rect_stroke(crop_screen, 0.0, Stroke::new(2.0, color), StrokeKind::Middle);
        for c in corners {
            painter.rect_filled(Rect::from_center_size(c, Vec2::splat(8.0)), 1.0, color);
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
    }
}

/// Crop from two opposite corners, limited to the scannable area.
fn rect_mm(a: Pos2, b: Pos2) -> [f32; 4] {
    let max = Area::MAX;
    let (x0, x1) = (a.x.min(b.x).max(max.left), a.x.max(b.x).min(max.left + max.width));
    let (y0, y1) = (a.y.min(b.y).max(max.top), a.y.max(b.y).min(max.top + max.height));
    [x0, y0, (x1 - x0).max(MIN_CROP_MM), (y1 - y0).max(MIN_CROP_MM)]
}

/// Keeps a moved crop inside the scannable area.
fn clamp_crop([l, t, w, h]: [f32; 4]) -> [f32; 4] {
    let max = Area::MAX;
    let l = l.clamp(max.left, max.left + max.width - w);
    let t = t.clamp(max.top, max.top + max.height - h);
    [l, t, w, h]
}

fn display_label(d: Display) -> &'static str {
    match d {
        Display::Linear => "Linear (gamma 1.0)",
        Display::Brightened => "Gamma 2.2",
        Display::Negative => "Negative preview",
    }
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

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.handle_events();
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(4.0);
        });
        egui::Panel::left("settings").resizable(false).default_size(290.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.settings_panel(ui));
        });
        egui::CentralPanel::default_margins().show(ui, |ui| self.viewer(ui));
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &*self.settings.lock().unwrap());
    }
}
