//! Desktop GUI: edit the channel line-up and transmitter settings, then go on air.

use dvbt_tx::dvbt::params::Params;
use dvbt_tx::engine::{Engine, RunOptions, Target};
use dvbt_tx::hackrf::HackRf;
use dvbt_tx::mux::config::{self, Config, Kind, SecondMux, Service, AUDIO_CODECS, RESOLUTIONS, X264_PRESETS};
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
    /// which multiplex's channels are shown (0 = first, 1 = second)
    mux: usize,
    /// the second multiplex while it is switched off (so switching it back on restores it)
    second_stash: Option<SecondMux>,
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
            mux: 0,
            second_stash: None,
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
                self.mux = 0;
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
                        self.mux = 0;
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

        // ---------------- MHEG page editor (a window over everything)
        let base = self.base_dir();
        if let Some(s) = services(&mut self.cfg, self.mux).get_mut(self.selected) {
            self.dirty |= crate::mheg_gui::window(&ctx, s, base.as_deref());
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(e) = self.engine.take() {
            e.request_stop();
            drop(e);
        }
    }
}

/// The channel list of multiplex `mux` (0 = first, 1 = second if there is one).
fn services(cfg: &mut Config, mux: usize) -> &mut Vec<Service> {
    match cfg.second.as_mut() {
        Some(m) if mux == 1 => &mut m.services,
        _ => &mut cfg.services,
    }
}

/// "UHF 33 (570 MHz)", or the frequency when it is off the UHF raster.
fn uhf_label(f: f64) -> String {
    let c = ((f - 306.0) / 8.0).round();
    if (21.0..=69.0).contains(&c) && (f - (306.0 + 8.0 * c)).abs() < 1e-6 {
        format!("UHF {c} ({f:.0} MHz)")
    } else {
        format!("{f:.3} MHz")
    }
}

impl App {
    /// Off / on the channel above / below; keeps the second multiplex next to the first.
    fn second_mux_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut ch = false;
        let (f1, bw) = (self.cfg.transmitter.frequency_mhz, self.cfg.transmitter.bandwidth_mhz as f64);
        // follow the first multiplex when its frequency or bandwidth changes
        if let Some(m) = self.cfg.second.as_mut() {
            let side = if m.frequency_mhz >= f1 { 1.0 } else { -1.0 };
            let want = f1 + side * bw;
            if (m.frequency_mhz - want).abs() > 1e-6 {
                m.frequency_mhz = want;
                ch = true;
            }
        }
        let cur = match &self.cfg.second {
            None => 0,
            Some(m) if m.frequency_mhz > f1 => 1,
            Some(_) => 2,
        };
        ui.label(RichText::new("Second multiplex").strong()).on_hover_text(
            "A second multiplex with its own channels on the channel next to this one, sent by the same HackRF (both at once, each 3 dB weaker). Same modulation settings; TVs find both when they scan.",
        );
        ui.horizontal_wrapped(|ui| {
            for (i, label) in [(0, "Off".to_string()), (1, format!("Above: {}", uhf_label(f1 + bw))), (2, format!("Below: {}", uhf_label(f1 - bw)))] {
                if ui.selectable_label(cur == i, label).clicked() && cur != i {
                    if i == 0 {
                        self.second_stash = self.cfg.second.take();
                        self.mux = 0;
                        self.selected = 0;
                    } else {
                        let f = if i == 1 { f1 + bw } else { f1 - bw };
                        let first_lcn = self.cfg.services.iter().map(|s| s.lcn).max().unwrap_or(0);
                        let tsid = if self.cfg.network.transport_stream_id == 2 { 3 } else { 2 };
                        let mut m = self.cfg.second.take().or_else(|| self.second_stash.take()).unwrap_or_else(|| {
                            let mut s = Config::starter().services[0].clone();
                            s.name = format!("Channel {}", first_lcn + 1);
                            s.lcn = first_lcn + 1;
                            s.video_kbps = None;
                            SecondMux { frequency_mhz: f, transport_stream_id: tsid, network: None, services: vec![s] }
                        });
                        m.frequency_mhz = f;
                        self.cfg.second = Some(m);
                        self.mux = 1;
                        self.selected = 0;
                    }
                    ch = true;
                }
            }
        });
        if let Some(m) = &self.cfg.second {
            let sr = self.cfg.params().map(|p| p.sample_rate() * 2.0 / 1e6).unwrap_or(0.0);
            ui.label(
                RichText::new(format!(
                    "The HackRF tunes to {:.3} MHz, between the two, at {sr:.2} MS/s (about {:.0} MB/s over USB, like 2x oversampling).",
                    (f1 + m.frequency_mhz) / 2.0,
                    sr * 2.0
                ))
                .weak()
                .small(),
            );
            if let Err(e) = self.cfg.dual() {
                ui.colored_label(Color32::LIGHT_RED, format!("{e:#}"));
            }
        }
        ch
    }

    fn transmitter_ui(&mut self, ui: &mut egui::Ui) {
        let mut ch = false;
        ui.heading("Transmitter");
        // aerial or cable
        let was_cable = self.cfg.transmitter.is_cable();
        ui.horizontal(|ui| {
            ui.label("System");
            let mut cable = was_cable;
            ui.selectable_value(&mut cable, false, "DVB-T (aerial)");
            ui.selectable_value(&mut cable, true, "DVB-C (cable)").on_hover_text(
                "One QAM carrier for a TV's cable (DVB-C) tuner: up to 51 Mbit/s at 256-QAM, about twice DVB-T. Connect through coax and an attenuator, and scan in Cable mode on the TV.",
            );
            if cable != was_cable {
                self.cfg.transmitter.system = cable.then(|| "dvbc".to_string());
                if cable {
                    // DVB-C carries everything in one multiplex
                    if self.cfg.second.is_some() {
                        self.second_stash = self.cfg.second.take();
                    }
                    self.mux = 0;
                    self.selected = 0;
                }
                ch = true;
            }
        });
        let t = &mut self.cfg.transmitter;
        let cable = t.is_cable();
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
            if cable {
                ui.label("QAM");
                ui.horizontal(|ui| {
                    let mut q = t.qam.unwrap_or(256);
                    for o in dvbt_tx::dvbt::params::CABLE_QAMS {
                        ch |= ui.selectable_value(&mut q, o, format!("{o}")).changed();
                    }
                    t.qam = Some(q);
                });
                ui.end_row();
                ui.label("Symbol rate").on_hover_text("6952 fills an 8 MHz cable channel; 6900 is common on cable networks. The TV must be told the same value if it asks.");
                let mut sr = t.symbol_rate_ksym.unwrap_or(6952);
                ch |= ui.add(egui::DragValue::new(&mut sr).range(1000..=7200).speed(5).suffix(" ksym/s")).changed();
                t.symbol_rate_ksym = Some(sr);
                ui.end_row();
                return;
            }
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
        match self.cfg.params() {
            Ok(p) => {
                ui.label(RichText::new(format!("Multiplex capacity: {:.3} Mbit/s", p.ts_bitrate() / 1e6)).strong());
                if let Some(c) = &p.cable {
                    ui.label(
                        RichText::new(format!(
                            "Occupies {:.2} MHz around {:.3} MHz. On the TV: Cable (DVB-C) scan, frequency {:.3} MHz, symbol rate {:.0}, {}-QAM.",
                            c.bandwidth_hz() / 1e6,
                            self.cfg.transmitter.frequency_mhz,
                            self.cfg.transmitter.frequency_mhz,
                            c.symbol_rate / 1e3,
                            c.qam
                        ))
                        .weak()
                        .small(),
                    );
                }
            }
            Err(e) => {
                ui.colored_label(Color32::LIGHT_RED, format!("{e:#}"));
            }
        }
        ui.add_space(6.0);
        if !self.cfg.transmitter.is_cable() {
            ch |= self.second_mux_ui(ui);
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
                let cable = t.is_cable();
                ch |= ui.selectable_value(&mut t.oversample, 1, "1×").on_hover_text(if cable { "2 samples per symbol" } else { "" }).changed();
                ch |= ui
                    .selectable_value(&mut t.oversample, 2, "2× (cleaner)")
                    .on_hover_text(if cable { "2.5 samples per symbol: the HackRF's copies of the signal land further away" } else { "" })
                    .changed();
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
            // with two multiplexes: pick which one these settings are for (follows the channel tabs)
            if self.cfg.second.is_some() {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.mux, 0, "Multiplex 1");
                    ui.selectable_value(&mut self.mux, 1, "Multiplex 2");
                });
            }
            let first_net = self.cfg.network.clone();
            let mux = self.mux;
            let mut tsid = if mux == 1 { self.cfg.second.as_ref().map(|m| m.transport_stream_id).unwrap_or(2) } else { first_net.transport_stream_id };
            let n: &mut config::Network = match (self.mux, self.cfg.second.as_mut()) {
                (1, Some(m)) => {
                    let mut own = m.network.is_some();
                    if ui
                        .checkbox(&mut own, "Own network settings")
                        .on_hover_text("Off: multiplex 2 uses multiplex 1's network id, names and provider (one network, each TV lists both). On: its own network id, original network id, network name and provider.")
                        .changed()
                    {
                        m.network = own.then(|| first_net.clone());
                        ch = true;
                    }
                    match m.network.as_mut() {
                        Some(n) => n,
                        None => {
                            ui.label(RichText::new(format!("Same as multiplex 1: {} / {}", first_net.network_name, first_net.provider)).weak());
                            ui.horizontal(|ui| {
                                ui.label("Transport stream ID");
                                ch |= ui.add(egui::DragValue::new(&mut m.transport_stream_id)).changed();
                            });
                            return;
                        }
                    }
                }
                _ => &mut self.cfg.network,
            };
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
                ch |= ui.add(egui::DragValue::new(&mut tsid)).changed();
                ui.end_row();
            });
            match (mux, self.cfg.second.as_mut()) {
                (1, Some(m)) => m.transport_stream_id = tsid,
                _ => self.cfg.network.transport_stream_id = tsid,
            }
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
        if self.cfg.second.is_none() {
            self.mux = 0;
        }
        let payload = self.cfg.params().map(|p: Params| p.ts_bitrate()).unwrap_or(0.0);
        let mux_cfg = if self.mux == 1 { self.cfg.second_config().unwrap_or_else(|| self.cfg.first()) } else { self.cfg.first() };
        let plan = config::plan_rates(&mux_cfg, payload);

        ui.horizontal(|ui| {
            ui.heading("Channels");
            if let Some(m) = &self.cfg.second {
                let f1 = self.cfg.transmitter.frequency_mhz;
                for (i, f) in [(0usize, f1), (1, m.frequency_mhz)] {
                    if ui.selectable_label(self.mux == i, format!("Multiplex {} · {}", i + 1, uhf_label(f))).clicked() && self.mux != i {
                        self.mux = i;
                        self.selected = 0;
                    }
                }
                ui.separator();
            }
            if ui.button("+ Add channel").clicked() {
                let second = self.cfg.second.iter().flat_map(|m| m.services.iter());
                let lcn = self.cfg.services.iter().chain(second).map(|s| s.lcn).max().unwrap_or(0) + 1;
                // a fresh channel; only the encoding choices are copied from the first one
                // (not its MHEG app, teletext, provider or source options)
                let mut s = Config::starter().services[0].clone();
                if let Some(f) = self.cfg.services.first() {
                    s.video_codec = f.video_codec.clone().filter(|c| c != "copy");
                    s.audio_codec = f.audio_codec.clone().filter(|c| c != "copy");
                    s.audio_kbps = f.audio_kbps;
                    s.x264_preset = f.x264_preset.clone();
                    s.fps = f.fps;
                    s.aspect = f.aspect.clone();
                }
                s.name = format!("Channel {lcn}");
                s.lcn = lcn;
                s.video_kbps = None;
                let list = services(&mut self.cfg, self.mux);
                list.push(s);
                self.selected = list.len() - 1;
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
                let list = services(&mut self.cfg, self.mux);
                let n = list.len();
                for (i, s) in list.iter().enumerate() {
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
            let list = services(&mut self.cfg, self.mux);
            match a {
                -1 => {
                    list.swap(i, i - 1);
                    self.selected = i - 1;
                }
                1 => {
                    list.swap(i, i + 1);
                    self.selected = i + 1;
                }
                _ => {
                    list.remove(i);
                    self.selected = self.selected.min(list.len().saturating_sub(1));
                }
            }
            ch = true;
        }

        ui.separator();
        let base = self.base_dir();
        if let Some(s) = services(&mut self.cfg, self.mux).get_mut(self.selected) {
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
                .add(egui::TextEdit::singleline(&mut s.source).desired_width(460.0).hint_text("http://tvheadend:9981/stream/channel/… · https://…m3u8 · https://…mpd · rtmp://… · file"))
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
            ui.label("Audio tracks");
            ch |= ui
                .checkbox(&mut s.all_audio, "all of the source's (other languages, audio description)")
                .on_hover_text("The TV's audio menu lists them. Each extra track needs its own bitrate: allow for it in the video bitrate if the source has several.")
                .changed();
            ui.end_row();
            if s.source != "test" && s.slides.is_none() {
                ui.label("Subtitles");
                let mut on = s.subtitles_on();
                if ui
                    .checkbox(&mut on, "pass the source's subtitles through")
                    .on_hover_text("DVB subtitles and teletext subtitles, with their languages: the TV's subtitle button shows them. If this channel also has its own teletext folder, the TV may see two teletext services.")
                    .changed()
                {
                    s.subtitles = Some(on);
                    ch = true;
                }
                ui.end_row();
                ui.label("Programme guide");
                let mut on = s.epg_on();
                let live = s.live_ts_source();
                ui.add_enabled_ui(live, |ui| {
                    if ui
                        .checkbox(&mut on, "pass the source's EPG through (now/next and schedule)")
                        .on_hover_text("dvbt-tx fetches the stream itself and copies the guide of the source's channel. Works with live TS links such as TVHeadend's (?profile=pass keeps the guide in the stream).")
                        .on_disabled_hover_text("Needs a live transport stream over http(s), e.g. a TVHeadend channel link (not HLS or a file)")
                        .changed()
                    {
                        s.epg = Some(on);
                        ch = true;
                    }
                });
                ui.end_row();
            }
        });
    });
    egui::CollapsingHeader::new("Interactive pages (MHEG-5)").id_salt("mheg").show(ui, |ui| {
        let mut on = s.mheg.is_some();
        if ui
            .checkbox(&mut on, "Broadcast an interactive app on this channel")
            .on_hover_text("Pages your TV shows with the red button (TV) or straight away (radio). Needs a TV with MHEG-5 (UK Freeview / Saorview).")
            .changed()
        {
            s.mheg = if on {
                let mut app = dvbt_tx::mux::mheg::MhegApp::default();
                if s.kind == Kind::Radio {
                    app.start = "immediate".into();
                }
                Some(app)
            } else {
                None
            };
            ch = true;
            if on {
                crate::mheg_gui::open(ui.ctx());
            }
        }
        if let Some(app) = &s.mheg {
            ui.horizontal(|ui| {
                if ui.button("Open the page editor…").clicked() {
                    crate::mheg_gui::open(ui.ctx());
                }
                let how = if app.start == "immediate" { "opens straight away" } else { "opens with the red button" };
                ui.label(RichText::new(format!("{} page(s), {how}, {} kbit/s.", app.pages.len(), app.bitrate)).weak());
            });
        }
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
