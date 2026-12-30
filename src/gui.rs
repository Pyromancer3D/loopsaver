//! The settings window.
use crate::config::{Config, Fit};
use crate::decoder::{Decoder, Info};
use eframe::egui::{self, Color32, RichText};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};

pub fn run(cfg: Config) -> anyhow::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("loopsaver")
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../packaging/windows/icon.png")).unwrap_or_default())
            .with_inner_size([520.0, 400.0])
            .with_min_inner_size([420.0, 360.0]),
        ..Default::default()
    };
    eframe::run_native("Loopsaver", opts, Box::new(|cc| Ok(Box::new(App::new(cfg, cc)))))
        .map_err(|e| anyhow::anyhow!("can't open the settings window: {e}"))
}

type Probe = (PathBuf, Result<Info, String>);

struct App {
    cfg: Config,
    saved: String,
    path_text: String,
    probe: Option<Result<Info, String>>,
    probing: Option<Receiver<Probe>>,
    picking: Option<Receiver<Option<PathBuf>>>,
    playing: Option<(Child, PathBuf)>,
    message: Option<String>,
}

fn json(c: &Config) -> String {
    serde_json::to_string(c).unwrap_or_default()
}

impl App {
    fn new(cfg: Config, cc: &eframe::CreationContext) -> App {
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        cc.egui_ctx.style_mut(|s| {
            s.visuals.override_text_color = Some(Color32::from_gray(225));
            s.spacing.item_spacing = egui::vec2(8.0, 10.0);
            s.spacing.button_padding = egui::vec2(12.0, 6.0);
        });
        let mut a = App {
            saved: json(&cfg),
            path_text: cfg.file.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            cfg, probe: None, probing: None, picking: None, playing: None, message: None,
        };
        if let Some(p) = a.cfg.file.clone() { a.check(p, &cc.egui_ctx) }
        a
    }

    fn check(&mut self, p: PathBuf, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        self.probe = None;
        self.message = None;
        self.probing = Some(rx);
        std::thread::spawn(move || {
            let r = Decoder::open(&p).map(|d| d.info()).map_err(|e| e.to_string());
            let _ = tx.send((p, r));
            ctx.request_repaint();
        });
    }

    fn choose(&mut self, p: PathBuf, ctx: &egui::Context) {
        self.path_text = p.display().to_string();
        self.cfg.file = Some(p.clone());
        self.check(p, ctx);
    }

    fn save(&mut self) -> bool {
        match self.cfg.save() {
            Ok(()) => { self.saved = json(&self.cfg); true }
            Err(e) => { self.message = Some(format!("Couldn't save settings: {e}")); false }
        }
    }

    fn start(&mut self) {
        if !self.save() { return }
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let log = dir.join("loopsaver.log");
        let r = std::fs::File::create(&log).map_err(anyhow::Error::from).and_then(|f| {
            let mut c = Command::new(std::env::current_exe()?);
            c.arg("--start").stdin(Stdio::null()).stdout(Stdio::null()).stderr(f);
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut c, 0);
            Ok(c.spawn()?)
        });
        // Let the player come to the front, so it hears the keyboard.
        #[cfg(windows)]
        if let Ok(c) = &r { crate::win32::allow_to_front(c.id()) }
        match r {
            Ok(c) => { self.playing = Some((c, log)); self.message = None }
            Err(e) => self.message = Some(format!("Couldn't start: {e}")),
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if let Some(r) = self.picking.as_ref().and_then(|r| r.try_recv().ok()) {
            self.picking = None;
            if let Some(p) = r { self.choose(p, ctx) }
        }
        if let Some((p, r)) = self.probing.as_ref().and_then(|r| r.try_recv().ok()) {
            self.probing = None;
            if self.cfg.file.as_ref() == Some(&p) { self.probe = Some(r) }
        }
        if let Some((c, log)) = &mut self.playing {
            if let Ok(Some(st)) = c.try_wait() {
                if !st.success() {
                    let t = std::fs::read_to_string(log).unwrap_or_default();
                    self.message = Some(match t.trim() { "" => "Playback stopped unexpectedly.".into(), t => t.to_string() });
                }
                self.playing = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(500));
            }
        }

        egui::TopBottomPanel::bottom("version").show_separator_line(false)
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin { left: 20, right: 20, top: 4, bottom: 10 }))
            .show(ctx, |ui| {
                ui.label(RichText::new(concat!("Version ", env!("CARGO_PKG_VERSION"))).color(Color32::from_gray(175)));
            });
        egui::CentralPanel::default().frame(egui::Frame::central_panel(&ctx.style()).inner_margin(20.0)).show(ctx, |ui| {
            ui.heading("Video or GIF to loop");
            ui.horizontal(|ui| {
                let busy = self.picking.is_some();
                if ui.add_enabled(!busy, egui::Button::new("Choose file…")).clicked() {
                    let (tx, rx) = channel();
                    self.picking = Some(rx);
                    let ctx = ctx.clone();
                    let dir = self.cfg.file.as_ref().and_then(|p| p.parent()).map(|p| p.to_path_buf());
                    std::thread::spawn(move || {
                        let mut d = rfd::FileDialog::new().set_title("Choose a video or GIF")
                            .add_filter("Videos and GIFs", &["gif", "mp4", "m4v", "mov", "webm", "mkv", "GIF", "MP4", "M4V", "MOV", "WEBM", "MKV"])
                            .add_filter("All files", &["*"]);
                        if let Some(p) = dir { d = d.set_directory(p) }
                        let _ = tx.send(d.pick_file());
                        ctx.request_repaint();
                    });
                }
                let e = ui.add(egui::TextEdit::singleline(&mut self.path_text)
                    .hint_text("or type a path and press Enter").desired_width(f32::INFINITY));
                if e.lost_focus() && !self.path_text.is_empty()
                    && self.cfg.file.as_ref().map(|p| p.display().to_string()).as_deref() != Some(self.path_text.as_str()) {
                    self.choose(PathBuf::from(self.path_text.trim()), ctx);
                }
            });
            match &self.probe {
                Some(Ok(i)) => {
                    ui.label(format!("{} × {}, {:.0} fps, {:.1} s loop, {}", i.width, i.height, i.fps, i.duration_ns as f64 / 1e9, i.codec));
                }
                Some(Err(e)) => { ui.colored_label(ui.visuals().error_fg_color, e); }
                None if self.probing.is_some() => { ui.label("Checking file…"); }
                None => { ui.label("No file chosen yet."); }
            }
            ui.add_space(4.0);
            ui.strong("Picture size");
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.cfg.fit, Fit::Fit, "Fit").on_hover_text("Show the whole picture, with black bars if needed");
                ui.radio_value(&mut self.cfg.fit, Fit::Fill, "Fill").on_hover_text("Fill the screen and crop the edges");
                ui.radio_value(&mut self.cfg.fit, Fit::Stretch, "Stretch").on_hover_text("Fill the screen, ignoring proportions");
            });
            ui.add_space(4.0);
            ui.checkbox(&mut self.cfg.clock_sync, "Sync to the clock");
            ui.label(RichText::new("PCs playing the same file line up by internet time, wherever they are. \
                BACKSPACE returns to the shared position instead of the first frame.").color(Color32::from_gray(175)));
            ui.separator();
            ui.horizontal(|ui| {
                let ok = matches!(self.probe, Some(Ok(_))) && self.playing.is_none();
                let b = egui::Button::new(RichText::new("Start").strong().color(Color32::WHITE))
                    .fill(Color32::from_rgb(0x1f, 0x6f, 0xb8)).min_size(egui::vec2(110.0, 34.0));
                if ui.add_enabled(ok, b).clicked() { self.start() }
                ui.label("While playing: ESC locks the PC, BACKSPACE restarts.");
            });
            if let Some(m) = &self.message {
                egui::ScrollArea::vertical().show(ui, |ui| ui.colored_label(ui.visuals().error_fg_color, m));
            }
        });
        if json(&self.cfg) != self.saved && self.message.is_none() { self.save(); }
    }
}
