//! Desktop GUI: edit the channel line-up and transmitter settings, then go on air.

use dvbt_tx::dvbt::params::Params;
use dvbt_tx::engine::{Engine, RunOptions, Target};
use dvbt_tx::hackrf::HackRf;
use dvbt_tx::mux::config::{self, Config, Kind, Service, AUDIO_CODECS, RESOLUTIONS, X264_PRESETS};
use dvbt_tx::mux::FfmpegInfo;
use std::sync::{Arc, Mutex};
use eframe::egui::{self, Color32, RichText};
use std::path::PathBuf;

const MODES: [&str; 2] = ["8k", "2k"];
const CONSTS: [&str; 3] = ["64qam", "16qam", "qpsk"];
const RATES: [&str; 5] = ["1/2", "2/3", "3/4", "5/6", "7/8"];
const GUARDS: [&str; 4] = ["1/32", "1/16", "1/8", "1/4"];

pub fn run() -> anyhow::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("dvbt-tx - DVB-T transmitter")
            .with_inner_size([1180.0, 780.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native("dvbt-tx", opts, Box::new(|_cc| Ok(Box::new(App::new()))))
        .map_err(|e| anyhow::anyhow!("could not open the window: {e}"))
}

struct App {
    cfg: Config,
    path: Option<PathBuf>,
    dirty: bool,
    selected: usize,
    engine: Option<Engine>,
    hackrf_info: Option<(bool, String)>,
    message: Option<(bool, String)>,
    log_seen: u64,
    /// line-up as last sent to the running engine (to enable "Apply changes")
    applied: String,
    ffmpeg: Arc<Mutex<Option<Result<FfmpegInfo, String>>>>,
}

fn probe_ffmpeg_bg(slot: Arc<Mutex<Option<Result<FfmpegInfo, String>>>>) {
    *slot.lock().unwrap() = None;
    std::thread::spawn(move || {
        let r = dvbt_tx::mux::probe_ffmpeg().map_err(|e| format!("{e:#}"));
        *slot.lock().unwrap() = Some(r);
    });
}

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf()))
}

impl App {
    fn new() -> Self {
        // load channels.toml from next to the exe, else the current folder, else a starter line-up
        let candidates: Vec<PathBuf> = [exe_dir(), std::env::current_dir().ok()]
            .into_iter()
            .flatten()
            .map(|d| d.join("channels.toml"))
            .collect();
        let mut app = App {
            cfg: Config::starter(),
            path: None,
            dirty: false,
            selected: 0,
            engine: None,
            hackrf_info: None,
            message: None,
            log_seen: 0,
            applied: String::new(),
            ffmpeg: Arc::new(Mutex::new(None)),
        };
        probe_ffmpeg_bg(app.ffmpeg.clone());
        for c in candidates {
            if c.exists() {
                app.load(c);
                break;
            }
        }
        app
    }

    fn load(&mut self, p: PathBuf) {
        match Config::load(&p) {
            Ok(c) => {
                self.cfg = c;
                self.message = Some((true, format!("Loaded {}", p.display())));
                self.path = Some(p);
                self.dirty = false;
                self.selected = 0;
            }
            Err(e) => self.message = Some((false, format!("{e:#}"))),
        }
    }

    fn save(&mut self, as_new: bool) {
        let path = if as_new || self.path.is_none() {
            let mut d = rfd::FileDialog::new().add_filter("Channel line-up", &["toml"]).set_file_name("channels.toml");
            if let Some(dir) = self.base_dir() {
                d = d.set_directory(dir);
            }
            d.save_file()
        } else {
            self.path.clone()
        };
        if let Some(p) = path {
            match self.cfg.save(&p) {
                Ok(()) => {
                    self.message = Some((true, format!("Saved {}", p.display())));
                    self.path = Some(p);
                    self.dirty = false;
                }
                Err(e) => self.message = Some((false, format!("{e:#}"))),
            }
        }
    }

    fn base_dir(&self) -> Option<PathBuf> {
        self.path.as_ref().and_then(|p| p.parent().map(|p| p.to_path_buf())).or_else(exe_dir)
    }

    fn running(&self) -> bool {
        self.engine.as_ref().map(|e| e.is_running()).unwrap_or(false)
    }

    fn start(&mut self, target: Target, seconds: Option<f64>) {
        self.engine = Some(Engine::start(self.cfg.clone(), target, RunOptions { seconds, base_dir: self.base_dir() }));
        self.applied = toml::to_string(&self.cfg).unwrap_or_default();
        self.message = None;
    }
}

fn combo(ui: &mut egui::Ui, id: &str, value: &mut String, options: &[&str]) -> bool {
    let mut changed = false;
    egui::ComboBox::new(id, "").selected_text(value.as_str()).width(90.0).show_ui(ui, |ui| {
        for o in options {
            changed |= ui.selectable_value(value, o.to_string(), *o).changed();
        }
    });
    changed
}

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Tv => "TV (SD)",
        Kind::Hd => "TV (HD)",
        Kind::Radio => "Radio",
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let running = self.running();
        if self.engine.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            if let Some(e) = &self.engine {
                e.request_stop();
            }
        }

        // ---------------- top bar
        egui::Panel::top("top").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("dvbt-tx");
                ui.separator();
                ui.add_enabled_ui(!running, |ui| {
                    if ui.button("New").clicked() {
                        self.cfg = Config::starter();
                        self.path = None;
                        self.selected = 0;
                        self.dirty = true;
                    }
                    if ui.button("Open…").clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("Channel line-up", &["toml"]).pick_file() {
                            self.load(p);
                        }
                    }
                });
                if ui.button("Save").clicked() {
                    self.save(false);
                }
                if ui.button("Save as…").clicked() {
                    self.save(true);
                }
                let name = self.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "(unsaved line-up)".into());
                ui.label(RichText::new(format!("{name}{}", if self.dirty { "  (unsaved changes)" } else { "" })).weak());
            });
        });

        // ---------------- bottom: controls, status, log
        egui::Panel::bottom("bottom").resizable(true).default_size(260.0).show(ui, |ui| {
            self.controls(ui);
        });

        // ---------------- left: transmitter
        egui::Panel::left("left").resizable(true).default_size(330.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.transmitter_ui(ui);
            });
        });

        // ---------------- centre: channels
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("centre").show(ui, |ui| self.channels_ui(ui));
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(e) = self.engine.take() {
            e.request_stop();
            drop(e);
        }
    }
}

impl App {
    fn transmitter_ui(&mut self, ui: &mut egui::Ui) {
        let mut ch = false;
        let t = &mut self.cfg.transmitter;
        ui.heading("Transmitter");
        egui::Grid::new("tx").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("UHF channel");
            let cur = ((t.frequency_mhz - 306.0) / 8.0).round() as i32;
            let on_raster = t.bandwidth_mhz == 8 && (t.frequency_mhz - (306.0 + 8.0 * cur as f64)).abs() < 1e-6;
            egui::ComboBox::new("uhf", "")
                .selected_text(if on_raster { format!("{cur}") } else { "custom".into() })
                .width(90.0)
                .show_ui(ui, |ui| {
                    for c in 21..=69 {
                        let f = 306.0 + 8.0 * c as f64;
                        if ui.selectable_label(on_raster && c == cur, format!("{c}  ({f:.0} MHz)")).clicked() {
                            t.frequency_mhz = f;
                            t.bandwidth_mhz = 8;
                            ch = true;
                        }
                    }
                });
            ui.end_row();
            ui.label("Frequency");
            ch |= ui.add(egui::DragValue::new(&mut t.frequency_mhz).range(1.0..=6000.0).speed(0.1).suffix(" MHz").max_decimals(3)).changed();
            ui.end_row();
            ui.label("Bandwidth");
            ui.horizontal(|ui| {
                for b in [6, 7, 8] {
                    ch |= ui.selectable_value(&mut t.bandwidth_mhz, b, format!("{b} MHz")).changed();
                }
            });
            ui.end_row();
            ui.label("Mode");
            ch |= combo(ui, "mode", &mut t.mode, &MODES);
            ui.end_row();
            ui.label("Constellation");
            ch |= combo(ui, "const", &mut t.constellation, &CONSTS);
            ui.end_row();
            ui.label("Code rate");
            ch |= combo(ui, "rate", &mut t.code_rate, &RATES);
            ui.end_row();
            ui.label("Guard interval");
            ch |= combo(ui, "guard", &mut t.guard, &GUARDS);
            ui.end_row();
        });
        if let Ok(p) = self.cfg.params() {
            ui.label(RichText::new(format!("Multiplex capacity: {:.3} Mbit/s", p.ts_bitrate() / 1e6)).strong());
        }

        ui.add_space(10.0);
        ui.heading("HackRF");
        let t = &mut self.cfg.transmitter;
        egui::Grid::new("rf").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("TX gain");
            ch |= ui.add(egui::Slider::new(&mut t.tx_gain_db, 0..=47).suffix(" dB")).changed();
            ui.end_row();
            ui.label("RF amp (+14 dB)");
            ch |= ui.checkbox(&mut t.amp, "on").changed();
            ui.end_row();
            ui.label("Digital level");
            ch |= ui.add(egui::Slider::new(&mut t.iq_rms, 8.0..=32.0).fixed_decimals(0)).on_hover_text("RMS of I/Q in DAC units. 22 ≈ no clipping.").changed();
            ui.end_row();
            ui.label("Oversample");
            ui.horizontal(|ui| {
                ch |= ui.selectable_value(&mut t.oversample, 1, "1×").changed();
                ch |= ui.selectable_value(&mut t.oversample, 2, "2× (cleaner)").changed();
            });
            ui.end_row();
        });
        if t.amp {
            ui.colored_label(Color32::from_rgb(230, 160, 40), "Warning: amp on: only with plenty of attenuation, never straight into a tuner.");
        }
        if ui.button("Check HackRF").clicked() {
            self.hackrf_info = Some(match HackRf::open(None) {
                Ok(h) => (true, h.describe()),
                Err(e) => (false, format!("{e:#}")),
            });
        }
        if let Some((ok, s)) = &self.hackrf_info {
            ui.colored_label(if *ok { Color32::LIGHT_GREEN } else { Color32::LIGHT_RED }, s);
        }

        ui.add_space(10.0);
        egui::CollapsingHeader::new("Network & provider (NIT / SDT)").default_open(true).show(ui, |ui| {
            let n = &mut self.cfg.network;
            egui::Grid::new("net").num_columns(2).show(ui, |ui| {
                ui.label("Country preset").on_hover_text("Sets the original network ID to the country's DVB-T value (0x2000 + ISO country code) and the matching channel-number format. Some TVs ignore networks from another country.");
                ui.horizontal(|ui| {
                    for (label, onid, lcn) in [("Ireland", 0x2174u16, None), ("UK", 0x233a, Some("uk")), ("Private", 0xff01, None)] {
                        if ui.selectable_label(n.original_network_id == onid, label).clicked() {
                            n.original_network_id = onid;
                            n.lcn_style = lcn.map(String::from);
                            ch = true;
                        }
                    }
                });
                ui.end_row();
                ui.label("Network name");
                ch |= ui.text_edit_singleline(&mut n.network_name).changed();
                ui.end_row();
                ui.label("Provider").on_hover_text("Default provider for every channel (each channel can override it)");
                ch |= ui.text_edit_singleline(&mut n.provider).changed();
                ui.end_row();
                ui.label("Channel numbers").on_hover_text("Which LCN format to put in the NIT. Pick the one your TV's region expects if it ignores the numbers.");
                let cur = n.lcn_style.clone().unwrap_or_else(|| "eacem".into());
                let label = config::LCN_STYLES.iter().find(|(k, _)| *k == cur).map(|(_, l)| *l).unwrap_or("?");
                egui::ComboBox::new("lcnstyle", "").selected_text(label).width(230.0).show_ui(ui, |ui| {
                    for (k, l) in config::LCN_STYLES {
                        if ui.selectable_label(cur == k, l).clicked() {
                            n.lcn_style = if k == "eacem" { None } else { Some(k.into()) };
                            ch = true;
                        }
                    }
                });
                ui.end_row();
                ui.label("Network ID");
                ch |= ui.add(egui::DragValue::new(&mut n.network_id).hexadecimal(4, false, true)).changed();
                ui.end_row();
                ui.label("Orig. network ID");
                ch |= ui.add(egui::DragValue::new(&mut n.original_network_id).hexadecimal(4, false, true)).changed();
                ui.end_row();
                ui.label("Transport stream ID");
                ch |= ui.add(egui::DragValue::new(&mut n.transport_stream_id)).changed();
                ui.end_row();
            });
            ui.label(RichText::new("Changes go out live with \"Apply changes to air\"; most TVs need a rescan to show new names.").weak().small());
        });
        ui.add_space(10.0);
        ui.heading("ffmpeg");
        let ff = self.ffmpeg.lock().unwrap().clone();
        match ff {
            None => {
                ui.label("checking…");
            }
            Some(Ok(info)) => {
                ui.label(RichText::new(&info.path).small());
                ui.label(format!("version {}", info.version));
                if info.has_x265 {
                    ui.colored_label(Color32::LIGHT_GREEN, "HEVC (x265) available");
                }
                if info.has_x264 {
                    ui.colored_label(Color32::LIGHT_GREEN, "H.264 (x264) available");
                } else {
                    ui.colored_label(Color32::from_rgb(230, 160, 40), "No libx264: channels use MPEG-2. Put the bundled ffmpeg.exe next to dvbt-tx.exe for H.264.");
                }
                if !info.has_https {
                    ui.colored_label(Color32::from_rgb(230, 160, 40), "No https support (HLS/https sources won't work)");
                }
            }
            Some(Err(e)) => {
                ui.colored_label(Color32::LIGHT_RED, e);
            }
        }
        if ui.button("Check again").clicked() {
            probe_ffmpeg_bg(self.ffmpeg.clone());
        }

        self.dirty |= ch;
    }

    fn channels_ui(&mut self, ui: &mut egui::Ui) {
        let mut ch = false;
        let payload = self.cfg.params().map(|p: Params| p.ts_bitrate()).unwrap_or(0.0);
        let plan = config::plan_rates(&self.cfg, payload);

        ui.horizontal(|ui| {
            ui.heading("Channels");
            if ui.button("+ Add channel").clicked() {
                let lcn = self.cfg.services.iter().map(|s| s.lcn).max().unwrap_or(0) + 1;
                let mut s = self.cfg.services.first().cloned().unwrap_or_else(|| Config::starter().services[0].clone());
                s.name = format!("Channel {lcn}");
                s.lcn = lcn;
                s.source = "test".into();
                s.slides = None;
                s.audio_source = None;
                s.service_id = None;
                s.video_kbps = None;
                s.kind = Kind::Tv;
                self.cfg.services.push(s);
                self.selected = self.cfg.services.len() - 1;
                ch = true;
            }
        });

        // capacity bar
        match &plan {
            Ok(pl) => {
                let used: u32 = pl.iter().map(|p| p.mux_bps).sum();
                let frac = used as f32 / payload.max(1.0) as f32;
                ui.add(egui::ProgressBar::new(frac).text(format!("{:.2} of {:.2} Mbit/s used", used as f64 / 1e6, payload / 1e6)));
            }
            Err(e) => {
                ui.colored_label(Color32::LIGHT_RED, format!("{e:#}"));
            }
        }
        ui.add_space(4.0);

        // list
        let mut action: Option<(usize, i32)> = None; // (index, -1 up, +1 down, 0 delete)
        egui::ScrollArea::vertical().id_salt("list").max_height(220.0).show(ui, |ui| {
            egui::Grid::new("svc").striped(true).num_columns(6).spacing([12.0, 4.0]).show(ui, |ui| {
                ui.strong("LCN");
                ui.strong("Name");
                ui.strong("Type");
                ui.strong("Source");
                ui.strong("Rate");
                ui.strong("");
                ui.end_row();
                let n = self.cfg.services.len();
                for (i, s) in self.cfg.services.iter().enumerate() {
                    ui.label(s.lcn.to_string());
                    if ui.selectable_label(self.selected == i, &s.name).clicked() {
                        self.selected = i;
                    }
                    ui.label(if s.slides.is_some() { "Radio + slides" } else { kind_name(s.kind) });
                    let src = if s.source == "test" { "test pattern".to_string() } else { s.source.clone() };
                    let short: String = if src.chars().count() > 46 { format!("{}…", src.chars().take(45).collect::<String>()) } else { src };
                    ui.label(short);
                    let rate = plan.as_ref().ok().and_then(|p| p.get(i)).map(|p| format!("{:.2} Mb/s", p.mux_bps as f64 / 1e6)).unwrap_or_default();
                    ui.label(rate);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(i > 0, egui::Button::new("Up").small()).clicked() {
                            action = Some((i, -1));
                        }
                        if ui.add_enabled(i + 1 < n, egui::Button::new("Down").small()).clicked() {
                            action = Some((i, 1));
                        }
                        if ui.add_enabled(n > 1, egui::Button::new("Remove").small()).clicked() {
                            action = Some((i, 0));
                        }
                    });
                    ui.end_row();
                }
            });
        });
        if let Some((i, a)) = action {
            match a {
                -1 => {
                    self.cfg.services.swap(i, i - 1);
                    self.selected = i - 1;
                }
                1 => {
                    self.cfg.services.swap(i, i + 1);
                    self.selected = i + 1;
                }
                _ => {
                    self.cfg.services.remove(i);
                    self.selected = self.selected.min(self.cfg.services.len() - 1);
                }
            }
            ch = true;
        }

        ui.separator();
        let base = self.base_dir();
        if let Some(s) = self.cfg.services.get_mut(self.selected) {
            ch |= service_editor(ui, s, base);
        }
        self.dirty |= ch;
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        let running = self.running();
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if running {
                let b = egui::Button::new(RichText::new("Stop").size(18.0).color(Color32::WHITE)).fill(Color32::from_rgb(170, 40, 40));
                if ui.add_sized([170.0, 36.0], b).clicked() {
                    if let Some(e) = &self.engine {
                        e.request_stop();
                    }
                }
                let now = toml::to_string(&self.cfg).unwrap_or_default();
                let pending = now != self.applied;
                let b = egui::Button::new(RichText::new("Apply changes to air").size(16.0)).fill(if pending { Color32::from_rgb(40, 90, 160) } else { Color32::TRANSPARENT });
                if ui
                    .add_enabled(pending, b)
                    .on_hover_text("Channel changes restart only that channel's encoder. Frequency/gain change instantly. Modulation changes restart the transmitter for a moment.")
                    .clicked()
                {
                    if let Some(e) = &self.engine {
                        e.update(self.cfg.clone());
                    }
                    self.applied = now;
                }
            } else {
                let b = egui::Button::new(RichText::new("Start transmitting").size(18.0).color(Color32::WHITE)).fill(Color32::from_rgb(30, 130, 60));
                if ui.add_sized([230.0, 36.0], b).clicked() {
                    // DVBT_IQ_OUT=file.cs8 writes the HackRF samples to a file instead (testing without a HackRF)
                    let target = match std::env::var("DVBT_IQ_OUT") {
                        Ok(f) if !f.is_empty() => Target::IqFile(f),
                        _ => Target::Hackrf(None),
                    };
                    self.start(target, None);
                }
                if ui.button("Record 30 s test .ts…").on_hover_text("Builds the multiplex without transmitting. Open the file in VLC to check every channel.").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("MPEG-TS", &["ts"]).set_file_name("test-mux.ts").save_file() {
                        self.start(Target::TsFile(p.to_string_lossy().to_string()), Some(30.0));
                    }
                }
            }
            if let Some(e) = &self.engine {
                let st = e.status.lock().unwrap().clone();
                ui.separator();
                if st.running {
                    ui.label(RichText::new(format!("{}  —  {:.0} s", st.what, st.seconds)).strong());
                    if st.underruns > 0 {
                        ui.colored_label(Color32::from_rgb(230, 160, 40), format!("USB underruns: {}", st.underruns));
                    }
                    if st.clipped_pct > 0.01 {
                        ui.colored_label(Color32::from_rgb(230, 160, 40), format!("clipping {:.3}% — lower the digital level", st.clipped_pct));
                    }
                } else if let Some(err) = &st.error {
                    ui.colored_label(Color32::LIGHT_RED, format!("Stopped: {err}"));
                } else {
                    ui.label(format!("Finished ({:.0} s)", st.seconds));
                }
            } else if let Some((ok, m)) = &self.message {
                ui.colored_label(if *ok { Color32::GRAY } else { Color32::LIGHT_RED }, m);
            }
        });
        if let Some(e) = &self.engine {
            let st = e.status.lock().unwrap().clone();
            if st.running && !st.channels.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for c in &st.channels {
                        let col = match c.state.as_str() {
                            "on air" => Color32::LIGHT_GREEN,
                            "waiting for data" => Color32::LIGHT_RED,
                            _ => Color32::from_rgb(230, 190, 60),
                        };
                        ui.label(RichText::new(&c.name).strong());
                        ui.colored_label(col, format!("{} ({:.1}s buffer)", c.state, c.buffered_s));
                        ui.add_space(12.0);
                    }
                });
            }
        }
        ui.separator();
        let lines = dvbt_tx::log::LINES.lock().unwrap().clone();
        let count = dvbt_tx::log::COUNT.load(std::sync::atomic::Ordering::Relaxed);
        let stick = count != self.log_seen;
        self.log_seen = count;
        egui::ScrollArea::vertical().id_salt("log").stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
            for l in lines.iter() {
                let col = if l.starts_with("[error]") || l.contains("rror") {
                    Color32::LIGHT_RED
                } else if l.starts_with("[ffmpeg") {
                    Color32::GRAY
                } else {
                    ui.visuals().text_color()
                };
                ui.label(RichText::new(l).monospace().color(col));
            }
            if stick {
                ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
            }
        });
    }
}

fn service_editor(ui: &mut egui::Ui, s: &mut Service, base: Option<PathBuf>) -> bool {
    let mut ch = false;
    ui.heading(format!("Channel: {}", s.name));
    egui::Grid::new("edit").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
        ui.label("Name");
        ch |= ui.add(egui::TextEdit::singleline(&mut s.name).desired_width(320.0)).changed();
        ui.end_row();
        ui.label("Channel number (LCN)");
        ui.horizontal(|ui| {
            ch |= ui.add(egui::DragValue::new(&mut s.lcn).range(1..=999)).changed();
            ch |= ui.checkbox(&mut s.hidden, "hidden").on_hover_text("Leave out of the TV's channel list").changed();
        });
        ui.end_row();
        ui.label("Teletext folder").on_hover_text(".tti pages (wxTED, edit.tf, VBIT format). Edits to the files go out within a few seconds.");
        ui.horizontal(|ui| {
            let mut text = s.teletext.clone().unwrap_or_default();
            if ui.add(egui::TextEdit::singleline(&mut text).desired_width(300.0).hint_text("(none)")).changed() {
                s.teletext = if text.trim().is_empty() { None } else { Some(text) };
                ch = true;
            }
            if ui.button("Choose…").clicked() {
                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                    s.teletext = Some(p.to_string_lossy().to_string());
                    ch = true;
                }
            }
            if s.teletext.is_some() && ui.button("Clear").clicked() {
                s.teletext = None;
                ch = true;
            }
        });
        ui.end_row();
        if s.teletext.is_some() {
            ui.label("Teletext header name").on_hover_text("Shown in green at the top of every page, before the date and clock (11 characters fit)");
            let mut t = s.teletext_name.clone().unwrap_or_default();
            if ui.add(egui::TextEdit::singleline(&mut t).desired_width(160.0).char_limit(11).hint_text(s.name.chars().take(11).collect::<String>())).changed() {
                s.teletext_name = if t.trim().is_empty() { None } else { Some(t) };
                ch = true;
            }
            ui.end_row();
        }
        ui.label("Provider");
        let mut prov = s.provider.clone().unwrap_or_default();
        if ui.add(egui::TextEdit::singleline(&mut prov).desired_width(320.0).hint_text("(network's provider)")).changed() {
            s.provider = if prov.trim().is_empty() { None } else { Some(prov) };
            ch = true;
        }
        ui.end_row();
        ui.label("Type");
        ui.horizontal(|ui| {
            for k in [Kind::Tv, Kind::Hd, Kind::Radio] {
                ch |= ui.selectable_value(&mut s.kind, k, kind_name(k)).changed();
            }
        });
        ui.end_row();

        ui.label("Source");
        ui.vertical(|ui| {
            ch |= ui
                .add(egui::TextEdit::singleline(&mut s.source).desired_width(460.0).hint_text("http://tvheadend:9981/stream/channel/… · https://…m3u8 · rtmp://… · file"))
                .changed();
            ui.horizontal(|ui| {
                if ui.button("Test pattern").clicked() {
                    s.source = "test".into();
                    ch = true;
                }
                if ui.button("Video/audio file…").clicked() {
                    let mut d = rfd::FileDialog::new();
                    if let Some(b) = &base {
                        d = d.set_directory(b);
                    }
                    if let Some(p) = d.pick_file() {
                        s.source = p.to_string_lossy().to_string();
                        ch = true;
                    }
                }
                ui.label(RichText::new("TVHeadend: copy a channel's stream link and add ?profile=pass").weak().small());
            });
        });
        ui.end_row();

        if s.kind == Kind::Radio {
            ui.label("Slideshow folder");
            ui.horizontal(|ui| {
                let mut text = s.slides.clone().unwrap_or_default();
                if ui.add(egui::TextEdit::singleline(&mut text).desired_width(300.0).hint_text("(none: audio only)")).changed() {
                    s.slides = if text.trim().is_empty() { None } else { Some(text) };
                    ch = true;
                }
                if ui.button("Choose…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        s.slides = Some(p.to_string_lossy().to_string());
                        ch = true;
                    }
                }
                if s.slides.is_some() && ui.button("Clear").clicked() {
                    s.slides = None;
                    ch = true;
                }
            });
            ui.end_row();
            if s.slides.is_some() {
                ui.label("Seconds per slide");
                ch |= ui.add(egui::DragValue::new(&mut s.slide_seconds).range(1..=600)).changed();
                ui.end_row();
            }
        }

        if s.kind != Kind::Radio || s.slides.is_some() {
            ui.label(if s.video_copy() { "Video bitrate (reserved)" } else { "Video bitrate" })
                .on_hover_text("With Copy, this is the space kept for the source's own bitrate: set it at or above what the source sends");
            ui.horizontal(|ui| {
                let mut auto = s.video_kbps.is_none();
                if ui.checkbox(&mut auto, "auto (share spare capacity)").changed() {
                    s.video_kbps = if auto { None } else { Some(if s.kind == Kind::Hd { 6000 } else { 2500 }) };
                    ch = true;
                }
                if let Some(v) = s.video_kbps.as_mut() {
                    ch |= ui.add(egui::DragValue::new(v).range(150..=20000).speed(50).suffix(" kbit/s")).changed();
                }
            });
            ui.end_row();
        }
        ui.label("Audio bitrate");
        egui::ComboBox::new("abr", "").selected_text(format!("{} kbit/s", s.audio_kbps)).show_ui(ui, |ui| {
            for r in [64, 96, 128, 160, 192, 224, 256, 320] {
                ch |= ui.selectable_value(&mut s.audio_kbps, r, format!("{r} kbit/s")).changed();
            }
        });
        ui.end_row();
    });
    let has_video = s.kind != Kind::Radio || s.slides.is_some();
    egui::CollapsingHeader::new("Encoding (codec, resolution, frame rate…)").id_salt("enc").default_open(true).show(ui, |ui| {
        egui::Grid::new("enc_g").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            if has_video {
                ui.label("Video codec");
                ui.horizontal(|ui| {
                    let cur = s.video_codec.clone().unwrap_or_else(|| "auto".into());
                    for (v, label) in [("auto", "Auto"), ("h264", "H.264"), ("mpeg2", "MPEG-2"), ("hevc", "HEVC"), ("copy", "Copy (no re-encode)")] {
                        if ui.selectable_label(cur == v, label).on_hover_text(match v {
                            "auto" => "H.264 if ffmpeg has x264, otherwise MPEG-2",
                            "h264" => "Best quality per bit (needs x264)",
                            "hevc" => "H.265 (needs x265). Only DVB-T2-era tuners decode it, and it uses several times the CPU of H.264",
                            "copy" => "Pass the source's video through untouched: almost no CPU. Best for channels from another DVB mux (TVHeadend). Resolution and frame rate stay as the source's.",
                            _ => "Works with any ffmpeg and every DVB-T tuner",
                        }).clicked() {
                            s.video_codec = if v == "auto" { None } else { Some(v.into()) };
                            ch = true;
                        }
                    }
                });
                ui.end_row();
                if s.video_copy() {
                    ui.label("");
                    ui.label(egui::RichText::new("Video passes through as-is (codec, size and frame rate from the source). Set the bitrate above to at least the source's.").weak());
                    ui.end_row();
                }
            }
            if has_video && !s.video_copy() {
                ui.label("Resolution");
                ui.horizontal(|ui| {
                    let auto = if s.kind == Kind::Hd { "auto (1920x1080)" } else { "auto (720x576)" };
                    let cur = s.resolution.clone().unwrap_or_default();
                    egui::ComboBox::new("res", "").selected_text(if cur.is_empty() { auto.to_string() } else { cur.clone() }).width(150.0).show_ui(ui, |ui| {
                        if ui.selectable_label(cur.is_empty(), auto).clicked() {
                            s.resolution = None;
                            ch = true;
                        }
                        for r in RESOLUTIONS {
                            if ui.selectable_label(cur == r, r).clicked() {
                                s.resolution = Some(r.into());
                                ch = true;
                            }
                        }
                    });
                    let mut text = cur.clone();
                    if ui.add(egui::TextEdit::singleline(&mut text).desired_width(90.0).hint_text("custom WxH")).changed() {
                        s.resolution = if text.trim().is_empty() { None } else { Some(text.trim().to_string()) };
                        ch = true;
                    }
                });
                ui.end_row();
                ui.label("Frame rate");
                ui.horizontal(|ui| {
                    let cur = s.fps.unwrap_or(25);
                    for f in [25, 50] {
                        if ui
                            .selectable_label(cur == f, format!("{f} fps"))
                            .on_hover_text(if f == 50 { "Smoother motion, roughly double the CPU" } else { "Standard for SD; lowest CPU" })
                            .clicked()
                        {
                            s.fps = if f == 25 { None } else { Some(f) };
                            ch = true;
                        }
                    }
                });
                ui.end_row();
                ui.label("Aspect ratio");
                ui.horizontal(|ui| {
                    let cur = s.aspect.clone().unwrap_or_else(|| "16:9".into());
                    for a in ["16:9", "4:3"] {
                        if ui.selectable_label(cur == a, a).clicked() {
                            s.aspect = if a == "16:9" { None } else { Some(a.into()) };
                            ch = true;
                        }
                    }
                });
                ui.end_row();
                if s.video_codec.as_deref() != Some("mpeg2") {
                    ui.label("Encoder speed");
                    let cur = s.x264_preset.clone().unwrap_or_else(|| "veryfast".into());
                    egui::ComboBox::new("preset", "").selected_text(cur.clone()).show_ui(ui, |ui| {
                        for p in X264_PRESETS {
                            if ui.selectable_label(cur == p, p).clicked() {
                                s.x264_preset = if p == "veryfast" { None } else { Some(p.into()) };
                                ch = true;
                            }
                        }
                    })
                    .response
                    .on_hover_text("Faster = less CPU, slightly worse picture");
                    ui.end_row();
                }
                ui.label("Keyframe interval");
                ui.horizontal(|ui| {
                    let mut auto = s.gop.is_none();
                    if ui.checkbox(&mut auto, "auto").changed() {
                        s.gop = if auto { None } else { Some(50) };
                        ch = true;
                    }
                    if let Some(g) = s.gop.as_mut() {
                        ch |= ui.add(egui::DragValue::new(g).range(1..=500).suffix(" frames")).changed();
                    }
                });
                ui.end_row();
            }
            ui.label("Audio codec");
            ui.horizontal(|ui| {
                let cur = s.audio_codec_name().to_string();
                for a in AUDIO_CODECS {
                    let label = match a {
                        "mp2" => "MP2",
                        "aac" => "AAC",
                        "copy" => "Copy",
                        _ => "AC-3",
                    };
                    if ui.selectable_label(cur == a, label).clicked() {
                        s.audio_codec = if a == "mp2" { None } else { Some(a.into()) };
                        ch = true;
                    }
                }
            });
            ui.end_row();
        });
    });
    egui::CollapsingHeader::new("Interactive pages (MHEG-5)").id_salt("mheg").show(ui, |ui| {
        ch |= mheg_editor(ui, s, base.clone());
    });
    egui::CollapsingHeader::new("Advanced").id_salt("adv").show(ui, |ui| {
        egui::Grid::new("adv_g").num_columns(2).show(ui, |ui| {
            ui.label("Separate audio source");
            let mut a = s.audio_source.clone().unwrap_or_default();
            if ui.add(egui::TextEdit::singleline(&mut a).desired_width(360.0).hint_text("(use the main source's audio)")).changed() {
                s.audio_source = if a.trim().is_empty() { None } else { Some(a) };
                ch = true;
            }
            ui.end_row();
            ui.label("Audio track");
            ch |= ui.add(egui::DragValue::new(&mut s.audio_track).range(0..=15)).changed();
            ui.end_row();
            ui.label("Service ID");
            let mut auto = s.service_id.is_none();
            ui.horizontal(|ui| {
                if ui.checkbox(&mut auto, "auto").changed() {
                    s.service_id = if auto { None } else { Some(0x100 + s.lcn) };
                    ch = true;
                }
                if let Some(v) = s.service_id.as_mut() {
                    ch |= ui.add(egui::DragValue::new(v).hexadecimal(4, false, true)).changed();
                }
            });
            ui.end_row();
        });
    });
    ch
}

fn colour_picker(ui: &mut egui::Ui, value: &mut String, allow_transparent: bool) -> bool {
    let mut ch = false;
    let transparent = value.trim().eq_ignore_ascii_case("transparent");
    let mut rgb = dvbt_tx::mux::mheg::parse_colour(value).map(|c| [c[0], c[1], c[2]]).unwrap_or([0, 0, 0]);
    ui.horizontal(|ui| {
        ui.add_enabled_ui(!transparent, |ui| {
            if ui.color_edit_button_srgb(&mut rgb).changed() {
                *value = format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
                ch = true;
            }
        });
        if allow_transparent {
            let mut t = transparent;
            if ui.checkbox(&mut t, "transparent (video shows through)").changed() {
                *value = if t { "transparent".into() } else { "#000040".into() };
                ch = true;
            }
        }
    });
    ch
}

/// Page builder for a channel's MHEG-5 app, with a preview of the selected page.
fn mheg_editor(ui: &mut egui::Ui, s: &mut Service, base: Option<PathBuf>) -> bool {
    use dvbt_tx::mux::mheg::{MhegApp, MhegPage};
    let mut ch = false;
    let mut on = s.mheg.is_some();
    if ui
        .checkbox(&mut on, "Broadcast an interactive app on this channel")
        .on_hover_text("Pages your TV shows with the red button (TV) or straight away (radio). Needs a TV with MHEG-5 (UK Freeview / Saorview).")
        .changed()
    {
        s.mheg = if on {
            let mut app = MhegApp::default();
            if s.kind == Kind::Radio {
                app.start = "immediate".into();
                app.pages[0].seconds = 10;
            }
            Some(app)
        } else {
            None
        };
        ch = true;
    }
    let Some(app) = s.mheg.as_mut() else { return ch };
    let sel_id = ui.make_persistent_id(("mheg_sel", s.service_id, s.lcn));
    let mut sel: usize = ui.data(|d| d.get_temp(sel_id)).unwrap_or(0);
    egui::Grid::new("mheg_app").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
        ui.label("Starts");
        ui.horizontal(|ui| {
            for (v, l) in [("red_button", "with a \"Press RED\" prompt over the video"), ("immediate", "straight away, full screen (radio)")] {
                if ui.selectable_label(app.start == v, l).clicked() {
                    app.start = v.into();
                    ch = true;
                }
            }
        });
        ui.end_row();
        if app.start != "immediate" {
            ui.label("Prompt");
            ui.horizontal(|ui| {
                ch |= ui.add(egui::TextEdit::singleline(&mut app.prompt).desired_width(160.0)).changed();
                ui.label("shown for");
                ch |= ui.add(egui::DragValue::new(&mut app.prompt_seconds).range(1..=600).suffix(" s")).changed();
            });
            ui.end_row();
        }
    });
    ui.add_space(4.0);
    let n = app.pages.len();
    ui.horizontal_wrapped(|ui| {
        ui.label("Pages:");
        for i in 0..n {
            let t = &app.pages[i].title;
            let label = if t.trim().is_empty() { format!("{}", i + 1) } else { format!("{} {}", i + 1, t.chars().take(12).collect::<String>()) };
            if ui.selectable_label(sel == i, label).clicked() {
                sel = i;
            }
        }
        if ui.button("+ Page").clicked() {
            app.pages.push(MhegPage { title: format!("Page {}", n + 1), text: String::new(), red: Some(1), ..MhegPage::default() });
            sel = app.pages.len() - 1;
            ch = true;
        }
    });
    sel = sel.min(app.pages.len().saturating_sub(1));
    if app.pages.is_empty() {
        app.pages.push(MhegPage::default());
        ch = true;
    }
    let n = app.pages.len();
    ui.horizontal(|ui| {
        if ui.add_enabled(sel > 0, egui::Button::new("Move left")).clicked() {
            app.pages.swap(sel, sel - 1);
            sel -= 1;
            ch = true;
        }
        if ui.add_enabled(sel + 1 < n, egui::Button::new("Move right")).clicked() {
            app.pages.swap(sel, sel + 1);
            sel += 1;
            ch = true;
        }
        if ui.add_enabled(n > 1, egui::Button::new("Delete page")).clicked() {
            app.pages.remove(sel);
            // keep key links pointing at the same pages
            for p in app.pages.iter_mut() {
                for k in [&mut p.red, &mut p.green, &mut p.yellow, &mut p.blue] {
                    *k = match *k {
                        Some(t) if t == sel + 1 => None,
                        Some(t) if t > sel + 1 => Some(t - 1),
                        x => x,
                    };
                }
            }
            sel = sel.min(app.pages.len() - 1);
            ch = true;
        }
    });
    let n = app.pages.len();
    let titles: Vec<String> = app.pages.iter().enumerate().map(|(i, p)| format!("{} {}", i + 1, p.title)).collect();
    let p = &mut app.pages[sel];
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            egui::Grid::new("mheg_page").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                ui.label("Title");
                ch |= ui.add(egui::TextEdit::singleline(&mut p.title).desired_width(300.0)).changed();
                ui.end_row();
                ui.label("Text");
                ch |= ui.add(egui::TextEdit::multiline(&mut p.text).desired_width(300.0).desired_rows(4)).changed();
                ui.end_row();
                ui.label("Picture");
                ui.horizontal(|ui| {
                    let mut t = p.image.clone().unwrap_or_default();
                    if ui.add(egui::TextEdit::singleline(&mut t).desired_width(180.0).hint_text("(none) png/jpg")).changed() {
                        p.image = if t.trim().is_empty() { None } else { Some(t) };
                        ch = true;
                    }
                    if ui.button("Choose…").clicked() {
                        let mut d = rfd::FileDialog::new().add_filter("Pictures", &["png", "jpg", "jpeg"]);
                        if let Some(b) = &base {
                            d = d.set_directory(b);
                        }
                        if let Some(f) = d.pick_file() {
                            p.image = Some(f.to_string_lossy().to_string());
                            ch = true;
                        }
                    }
                    if p.image.is_some() && ui.button("Clear").clicked() {
                        p.image = None;
                        ch = true;
                    }
                });
                ui.end_row();
                if let Some((ax, ay, aw, ah, _)) = picture_layout(ui.ctx(), p, base.as_deref()) {
                    ui.label("Picture place");
                    ui.horizontal(|ui| {
                        let mut manual = p.image_x.is_some() || p.image_y.is_some();
                        if ui
                            .checkbox(&mut manual, "set by hand")
                            .on_hover_text("Top-left corner on the 720x576 screen. You can also drag the picture in the preview.")
                            .changed()
                        {
                            (p.image_x, p.image_y) = if manual { (Some(ax as i32), Some(ay as i32)) } else { (None, None) };
                            ch = true;
                        }
                        if let (Some(x), Some(y)) = (p.image_x.as_mut(), p.image_y.as_mut()) {
                            ch |= ui.add(egui::DragValue::new(x).range(-700..=715).prefix("x ")).changed();
                            ch |= ui.add(egui::DragValue::new(y).range(-570..=570).prefix("y ")).changed();
                        } else {
                            ui.label(RichText::new("(automatic)").weak());
                        }
                    });
                    ui.end_row();
                    ui.label("Picture size");
                    ui.horizontal(|ui| {
                        let mut manual = p.image_w.is_some() || p.image_h.is_some();
                        if ui
                            .checkbox(&mut manual, "set by hand")
                            .on_hover_text("The picture is scaled to fit this box, keeping its shape.")
                            .changed()
                        {
                            (p.image_w, p.image_h) = if manual { (Some(aw), Some(ah)) } else { (None, None) };
                            ch = true;
                        }
                        if let (Some(w), Some(h)) = (p.image_w.as_mut(), p.image_h.as_mut()) {
                            ch |= ui.add(egui::DragValue::new(w).range(8..=720).prefix("w ")).changed();
                            ch |= ui.add(egui::DragValue::new(h).range(8..=576).prefix("h ")).changed();
                        } else {
                            ui.label(RichText::new(format!("(automatic, {aw}x{ah})")).weak());
                        }
                    });
                    ui.end_row();
                }
                ui.label("Background");
                ch |= colour_picker(ui, &mut p.background, true);
                ui.end_row();
                ui.label("Title colour");
                ch |= colour_picker(ui, &mut p.title_colour, false);
                ui.end_row();
                ui.label("Text colour");
                ch |= colour_picker(ui, &mut p.text_colour, false);
                ui.end_row();
                ui.label("Next page after");
                ui.horizontal(|ui| {
                    let mut auto = p.seconds > 0;
                    if ui.checkbox(&mut auto, "").changed() {
                        p.seconds = if auto { 10 } else { 0 };
                        ch = true;
                    }
                    if p.seconds > 0 {
                        ch |= ui.add(egui::DragValue::new(&mut p.seconds).range(1..=3600).suffix(" s")).changed();
                    } else {
                        ui.label(RichText::new("(stays until a key is pressed)").weak());
                    }
                });
                ui.end_row();
                for (name, key) in [("Red key", &mut p.red), ("Green key", &mut p.green), ("Yellow key", &mut p.yellow), ("Blue key", &mut p.blue)] {
                    ui.label(name);
                    let cur = key.map(|t| titles.get(t - 1).cloned().unwrap_or_default()).unwrap_or_else(|| "(nothing)".into());
                    egui::ComboBox::new(("mheg_key", name), "").selected_text(cur).width(200.0).show_ui(ui, |ui| {
                        if ui.selectable_label(key.is_none(), "(nothing)").clicked() {
                            *key = None;
                            ch = true;
                        }
                        for i in 0..n {
                            if ui.selectable_label(*key == Some(i + 1), &titles[i]).clicked() {
                                *key = Some(i + 1);
                                ch = true;
                            }
                        }
                    });
                    ui.end_row();
                }
            });
        });
        ch |= mheg_preview(ui, p, &titles, base.as_deref());
    });
    ui.data_mut(|d| d.insert_temp(sel_id, sel));
    ch
}

/// A page picture decoded for the preview (texture and its real size), cached per file.
fn preview_picture(ctx: &egui::Context, path: &std::path::Path) -> Option<(egui::TextureHandle, u32, u32)> {
    let id = egui::Id::NULL.with(("mheg_picture", path.to_path_buf()));
    if let Some(v) = ctx.data(|d| d.get_temp::<Option<(egui::TextureHandle, u32, u32)>>(id)) {
        return v;
    }
    // decode with ffmpeg to PPM (its header gives the size); no image crate needed
    let v = (|| {
        let o = dvbt_tx::mux::no_window(&mut std::process::Command::new(dvbt_tx::mux::ffmpeg_bin()))
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-frames:v", "1", "-vf", "scale='min(1440,iw)':'min(1152,ih)':force_original_aspect_ratio=decrease", "-f", "image2pipe", "-c:v", "ppm", "-pix_fmt", "rgb24", "-"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        let d = o.stdout;
        // P6\n<w> <h>\n255\n<rgb>
        let mut fields = Vec::new();
        let mut pos = 0;
        while fields.len() < 4 && pos < d.len() {
            while pos < d.len() && d[pos].is_ascii_whitespace() {
                pos += 1;
            }
            let st = pos;
            while pos < d.len() && !d[pos].is_ascii_whitespace() {
                pos += 1;
            }
            fields.push(String::from_utf8_lossy(&d[st..pos]).to_string());
        }
        if fields.len() < 4 || fields[0] != "P6" {
            return None;
        }
        let (w, h): (usize, usize) = (fields[1].parse().ok()?, fields[2].parse().ok()?);
        let px = d.get(pos + 1..pos + 1 + w * h * 3)?;
        let img = egui::ColorImage::from_rgb([w, h], px);
        let tex = ctx.load_texture(format!("mheg {}", path.display()), img, egui::TextureOptions::LINEAR);
        // the real picture size, as the builder sees it (only larger ones were shrunk above)
        let size = probe_picture_size(path).unwrap_or((w as u32, h as u32));
        Some((tex, size.0, size.1))
    })();
    ctx.data_mut(|d| d.insert_temp(id, v.clone()));
    v
}

/// Width and height of a PNG or JPEG, read from its header.
fn probe_picture_size(path: &std::path::Path) -> Option<(u32, u32)> {
    let d = std::fs::read(path).ok()?;
    if d.len() > 24 && &d[1..4] == b"PNG" {
        return Some((u32::from_be_bytes(d[16..20].try_into().ok()?), u32::from_be_bytes(d[20..24].try_into().ok()?)));
    }
    if d.len() > 4 && d[0] == 0xff && d[1] == 0xd8 {
        let mut i = 2;
        while i + 9 < d.len() {
            if d[i] != 0xff {
                i += 1;
                continue;
            }
            let m = d[i + 1];
            let len = u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize;
            if (0xc0..=0xcf).contains(&m) && m != 0xc4 && m != 0xc8 && m != 0xcc {
                return Some((u16::from_be_bytes([d[i + 7], d[i + 8]]) as u32, u16::from_be_bytes([d[i + 5], d[i + 6]]) as u32));
            }
            i += 2 + len;
        }
    }
    None
}

/// Where the page's picture goes (x, y, w, h) using the builder's own layout rules.
fn picture_layout(ctx: &egui::Context, p: &dvbt_tx::mux::mheg::MhegPage, base: Option<&std::path::Path>) -> Option<(i64, i64, u32, u32, Option<egui::TextureHandle>)> {
    use dvbt_tx::mux::mheg;
    let img = p.image.as_deref().filter(|s| !s.trim().is_empty())?;
    let path = match base {
        Some(b) if std::path::Path::new(img).is_relative() => b.join(img),
        _ => PathBuf::from(img),
    };
    let pic = preview_picture(ctx, &path);
    let src = pic.as_ref().map(|t| (t.1, t.2)).unwrap_or((600, 400));
    let (bx, enlarge) = mheg::picture_box(p);
    let (w, h) = mheg::fit(src, bx, enlarge);
    let (x, y) = mheg::picture_pos(p, w, h);
    Some((x, y, w, h, pic.map(|t| t.0)))
}

/// 720x576 preview of a page. The picture can be dragged to place it.
fn mheg_preview(ui: &mut egui::Ui, p: &mut dvbt_tx::mux::mheg::MhegPage, titles: &[String], base: Option<&std::path::Path>) -> bool {
    use dvbt_tx::mux::mheg::{self, parse_colour};
    let mut changed = false;
    let scale = 0.5;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(720.0 * scale, 576.0 * scale), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let c = |s: &str| {
        let v = parse_colour(s).unwrap_or([0, 0, 0, 0xff]);
        if v[3] == 0xff { None } else { Some(Color32::from_rgb(v[0], v[1], v[2])) }
    };
    let at = |x: f32, y: f32| rect.min + egui::vec2(x * scale, y * scale);
    painter.rect_filled(rect, 0.0, c(&p.background).unwrap_or(Color32::from_gray(60)));
    if c(&p.background).is_none() {
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, "(video)", egui::FontId::proportional(14.0), Color32::from_gray(120));
    }
    if !p.title.trim().is_empty() {
        painter.text(at(60.0, 46.0), egui::Align2::LEFT_TOP, &p.title, egui::FontId::proportional(36.0 * scale), c(&p.title_colour).unwrap_or(Color32::YELLOW));
    }
    let mut pic = None;
    if let Some((x, y, w, h, tex)) = picture_layout(ui.ctx(), p, base) {
        let r = egui::Rect::from_min_size(at(x as f32, y as f32), egui::vec2(w as f32 * scale, h as f32 * scale));
        match &tex {
            Some(t) => {
                painter.image(t.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                painter.rect_stroke(r, 0.0, egui::Stroke::new(1.0, Color32::from_gray(160)), egui::StrokeKind::Inside);
                painter.text(r.center(), egui::Align2::CENTER_CENTER, "(picture not found)", egui::FontId::proportional(12.0), Color32::from_gray(200));
            }
        }
        let resp = ui.interact(r.intersect(rect), ui.make_persistent_id("mheg_picture_drag"), egui::Sense::drag()).on_hover_cursor(egui::CursorIcon::Grab);
        if resp.hovered() || resp.dragged() {
            painter.rect_stroke(r, 0.0, egui::Stroke::new(1.0, Color32::from_rgb(0x40, 0x90, 0xff)), egui::StrokeKind::Outside);
        }
        // absolute: start position + pointer movement since the drag began (a frame can
        // run twice, so adding per-frame deltas would overshoot)
        let sid = ui.make_persistent_id("mheg_picture_drag_start");
        if resp.drag_started() {
            if let Some(ptr) = resp.interact_pointer_pos() {
                ui.data_mut(|m| m.insert_temp(sid, (ptr, x as i32, y as i32)));
            }
        }
        if resp.dragged() {
            let start: Option<(egui::Pos2, i32, i32)> = ui.data(|d| d.get_temp(sid));
            if let (Some((p0, x0, y0)), Some(ptr)) = (start, resp.interact_pointer_pos()) {
                let d = (ptr - p0) / scale;
                let nx = (x0 + d.x.round() as i32).clamp(-(w as i32) + 8, 712);
                let ny = (y0 + d.y.round() as i32).clamp(-(h as i32) + 8, 568);
                if p.image_x != Some(nx) || p.image_y != Some(ny) {
                    p.image_x = Some(nx);
                    p.image_y = Some(ny);
                    changed = true;
                }
            }
        }
        pic = Some((y, h));
    }
    let y = mheg::text_top(p, pic) as f32;
    if !p.text.trim().is_empty() {
        let galley = painter.layout(p.text.clone(), egui::FontId::proportional(24.0 * scale), c(&p.text_colour).unwrap_or(Color32::WHITE), 600.0 * scale);
        painter.galley(at(60.0, y), galley, Color32::WHITE);
    }
    let mut fx = 60.0;
    for (k, col) in [(p.red, Color32::from_rgb(0xe0, 0x20, 0x20)), (p.green, Color32::from_rgb(0x20, 0xd0, 0x20)), (p.yellow, Color32::from_rgb(0xf0, 0xe0, 0x20)), (p.blue, Color32::from_rgb(0x40, 0x90, 0xff))] {
        if let Some(t) = k {
            let label: String = titles.get(t - 1).map(|s| s.split_once(' ').map(|x| x.1).unwrap_or(s).chars().take(14).collect()).unwrap_or_default();
            painter.text(at(fx, 576.0 - 76.0), egui::Align2::LEFT_TOP, label, egui::FontId::proportional(24.0 * scale), col);
            fx += 150.0;
        }
    }
    changed
}
