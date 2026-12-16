//! Popup editor for a channel's MHEG-5 app: pages on the left, the page canvas in the
//! middle (click to select a layer, drag to move it, drag its corner to resize), and the
//! page and layer settings on the right. Apps can be imported and exported as files.

use dvbt_tx::mux::config::{Kind, Service};
use dvbt_tx::mux::mheg::{self, BoxLayer, ImageLayer, Layer, MenuItem, MenuLayer, MhegApp, MhegPage, NewsLayer, TextLayer, Ticker, VideoLayer, FONT_SIZES, VIDEO_H, VIDEO_W};
use dvbt_tx::mux::news::NewsItem;
use eframe::egui::{self, Color32, Pos2, Rect, RichText};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

fn open_id() -> egui::Id {
    egui::Id::NULL.with("mheg_window_open")
}

/// Asks for the editor window to be shown (from the channel settings).
pub fn open(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(open_id(), true));
}

#[derive(Clone, Default)]
struct State {
    page: usize,
    /// the "TV picture" pseudo-page (ticker settings) is selected
    tv: bool,
    layer: Option<usize>,
    drag: Option<Drag>,
}

#[derive(Clone, Copy)]
struct Drag {
    start: Pos2,
    rect: (i32, i32, i32, i32),
    resize: bool,
}

/// Shows the editor window for `s` if it is open. Returns true when something changed.
pub fn window(ctx: &egui::Context, s: &mut Service, base: Option<&Path>) -> bool {
    let mut is_open: bool = ctx.data(|d| d.get_temp(open_id())).unwrap_or(false);
    if !is_open || s.mheg.is_none() {
        return false;
    }
    let mut ch = false;
    let title = format!("Interactive pages (MHEG-5): {}", s.name);
    let video = s.kind != Kind::Radio;
    egui::Window::new(title)
        .id(egui::Id::NULL.with("mheg_window"))
        .open(&mut is_open)
        .default_size([1260.0, 760.0])
        .resizable(true)
        .collapsible(false)
        .show(ctx, |ui| {
            let lcn = s.lcn;
            let app = s.mheg.as_mut().unwrap();
            ch |= editor(ui, app, base, video, lcn);
        });
    ctx.data_mut(|d| d.insert_temp(open_id(), is_open));
    ch
}

fn editor(ui: &mut egui::Ui, app: &mut MhegApp, base: Option<&Path>, video: bool, channel: u16) -> bool {
    // which page/layer is selected is remembered per channel
    let sid = egui::Id::NULL.with(("mheg_editor_state", channel));
    let mut st: State = ui.data(|d| d.get_temp(sid)).unwrap_or_default();
    let mut ch = false;
    if app.pages.is_empty() {
        app.pages.push(MhegPage::default());
        ch = true;
    }
    st.page = st.page.min(app.pages.len() - 1);
    if st.layer.map(|l| l >= app.pages[st.page].layers.len()).unwrap_or(false) {
        st.layer = None;
    }

    // ---------------- top bar: how the app starts, import/export
    ui.horizontal(|ui| {
        ui.label("Starts");
        if ui.selectable_label(app.start != "immediate", "with a \"Press RED\" prompt over the video").clicked() && app.start == "immediate" {
            app.start = "red_button".into();
            ch = true;
        }
        if ui.selectable_label(app.start == "immediate", "straight away, full screen (radio)").clicked() && app.start != "immediate" {
            app.start = "immediate".into();
            ch = true;
        }
        if app.start != "immediate" {
            ui.separator();
            ui.label("Prompt");
            ch |= ui.add(egui::TextEdit::singleline(&mut app.prompt).desired_width(120.0)).changed();
            ui.label("shown for");
            ch |= ui.add(egui::DragValue::new(&mut app.prompt_seconds).range(1..=600).suffix(" s")).changed();
        }
        ui.separator();
        ui.label("Bitrate");
        ch |= ui
            .add(egui::DragValue::new(&mut app.bitrate).range(100..=2000).speed(10).suffix(" kbit/s"))
            .on_hover_text("How much of the multiplex this app uses. More = pictures and pages arrive sooner (the log shows how long one carousel cycle takes). Taken from the auto video bitrate.")
            .changed();
        ui.separator();
        if ui.button("Import…").on_hover_text("Replace this app with one exported before").clicked() {
            if let Some(f) = rfd::FileDialog::new().add_filter("MHEG app", &["toml"]).pick_file() {
                match MhegApp::import(&f) {
                    Ok(a) => {
                        *app = a;
                        st = State::default();
                        ch = true;
                    }
                    Err(e) => dvbt_tx::logln!("[mheg] import: {e:#}"),
                }
            }
        }
        if ui.button("Export…").on_hover_text("Save this app to a file (picture paths are made absolute)").clicked() {
            if let Some(f) = rfd::FileDialog::new().add_filter("MHEG app", &["toml"]).set_file_name("mheg-app.toml").save_file() {
                let mut a = app.clone();
                for p in &mut a.pages {
                    for l in &mut p.layers {
                        if let Layer::Image(i) = l {
                            if !i.source.trim().is_empty() {
                                i.source = mheg::picture_input(&i.source, base);
                            }
                        }
                    }
                }
                match a.export(&f) {
                    Ok(()) => dvbt_tx::logln!("[mheg] exported to {}", f.display()),
                    Err(e) => dvbt_tx::logln!("[mheg] export: {e:#}"),
                }
            }
        }
        ui.label(RichText::new("Changes go on air with \"Apply changes to air\".").weak());
    });
    ui.separator();

    ui.horizontal_top(|ui| {
        // ---------------- pages
        ui.vertical(|ui| {
            ui.set_width(170.0);
            ui.label(RichText::new("Pages").strong());
            let tv_label = if app.ticker.is_some() { "TV picture + ticker" } else { "TV picture (ticker off)" };
            if ui.selectable_label(st.tv, tv_label).on_hover_text("What shows over the channel before the viewer opens the pages: the news ticker").clicked() {
                st.tv = true;
                st.layer = None;
            }
            egui::ScrollArea::vertical().id_salt("mheg_pages").max_height(420.0).show(ui, |ui| {
                for i in 0..app.pages.len() {
                    let name = page_label(app, i);
                    if ui.selectable_label(!st.tv && st.page == i, name).clicked() {
                        st.page = i;
                        st.tv = false;
                        st.layer = None;
                    }
                }
            });
            ui.add_space(6.0);
            ui.menu_button("+ New page", |ui| {
                let n = app.pages.len() + 1;
                for (label, make) in TEMPLATES {
                    if ui.button(*label).clicked() {
                        app.pages.push(make(n, video));
                        st.page = app.pages.len() - 1;
                        st.tv = false;
                        st.layer = None;
                        ch = true;
                        ui.close();
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui.button("Duplicate").clicked() {
                    let mut p = app.pages[st.page].clone();
                    p.name = format!("{} copy", p.name);
                    app.pages.insert(st.page + 1, p);
                    // later pages move down one
                    let at = st.page + 2;
                    renumber(app, |t| Some(if t >= at { t + 1 } else { t }));
                    st.page += 1;
                    ch = true;
                }
                if ui.add_enabled(app.pages.len() > 1, egui::Button::new("Delete")).clicked() {
                    let gone = st.page + 1;
                    app.pages.remove(st.page);
                    renumber(app, |t| if t == gone { None } else { Some(if t > gone { t - 1 } else { t }) });
                    st.page = st.page.min(app.pages.len() - 1);
                    st.layer = None;
                    ch = true;
                }
            });
            ui.horizontal(|ui| {
                if ui.add_enabled(st.page > 0, egui::Button::new("Move up")).clicked() {
                    swap_pages(app, st.page, st.page - 1);
                    st.page -= 1;
                    ch = true;
                }
                if ui.add_enabled(st.page + 1 < app.pages.len(), egui::Button::new("Move down")).clicked() {
                    swap_pages(app, st.page, st.page + 1);
                    st.page += 1;
                    ch = true;
                }
            });
            ui.add_space(8.0);
            ui.label(RichText::new("Page 1 opens first. Colour keys and menu items open other pages; Back/TEXT returns to TV.").weak().small());
        });
        ui.separator();

        // ---------------- canvas
        let avail = ui.available_size();
        let k = ((avail.x - 380.0) / 720.0).min((avail.y - 30.0) / 576.0).clamp(0.4, 1.25);
        ui.vertical(|ui| {
            if st.tv {
                tv_canvas(ui, app, k);
                ui.label(RichText::new("The channel with the ticker over it (and the RED prompt when the app starts with one).").weak().small());
            } else {
                ch |= canvas(ui, app, &mut st, base, video, k);
                ui.label(RichText::new("Click a layer to select it, drag to move, drag the corner square to resize.").weak().small());
            }
        });
        ui.separator();

        // ---------------- page + layer settings
        ui.vertical(|ui| {
            ui.set_width(340.0);
            egui::ScrollArea::vertical().id_salt("mheg_props").show(ui, |ui| {
                ui.vertical(|ui| {
                    if st.tv {
                        ch |= ticker_settings(ui, app);
                        return;
                    }
                    ch |= page_settings(ui, app, st.page);
                    ui.separator();
                    ch |= layer_list(ui, app, &mut st, video);
                    if let Some(l) = st.layer {
                        ui.separator();
                        let n = app.pages.len();
                        let titles: Vec<String> = (0..n).map(|i| page_label(app, i)).collect();
                        ch |= layer_settings(ui, &mut app.pages[st.page].layers[l], &titles, base);
                    }
                });
            });
        });
    });
    ui.data_mut(|d| d.insert_temp(sid, st));
    ch
}

fn page_label(app: &MhegApp, i: usize) -> String {
    let n = app.pages[i].name.trim();
    format!("{} {}", i + 1, if n.is_empty() { "(no name)" } else { n })
}

/// Changes every page reference (colour keys, menu items; 1-based) with `f`.
fn renumber(app: &mut MhegApp, f: impl Fn(usize) -> Option<usize>) {
    for p in &mut app.pages {
        for k in [&mut p.red, &mut p.green, &mut p.yellow, &mut p.blue] {
            *k = k.and_then(&f);
        }
        for l in &mut p.layers {
            if let Layer::Menu(m) = l {
                for it in &mut m.items {
                    it.page = it.page.and_then(&f);
                }
            }
        }
    }
}

fn swap_pages(app: &mut MhegApp, a: usize, b: usize) {
    app.pages.swap(a, b);
    let (a1, b1) = (a + 1, b + 1);
    renumber(app, |t| Some(if t == a1 { b1 } else if t == b1 { a1 } else { t }));
}

// ---------------------------------------------------------------- templates

type Template = fn(usize, bool) -> MhegPage;
const TEMPLATES: &[(&str, Template)] = &[
    ("Blank", |n, _| MhegPage::empty(&format!("Page {n}"))),
    ("Title and text", |n, _| {
        let mut p = MhegPage::default();
        p.name = format!("Page {n}");
        p
    }),
    ("Menu with channel video", tpl_menu),
    ("Text and picture", tpl_picture),
    ("Now playing (live picture)", tpl_now_playing),
];

fn text_layer(x: i32, y: i32, w: i32, h: i32, text: &str, colour: &str, size: u32) -> Layer {
    Layer::Text(TextLayer { x, y, w, h, text: text.into(), colour: colour.into(), size, ..TextLayer::default() })
}

fn header(p: &mut MhegPage, title: &str) {
    p.layers.push(Layer::Box(BoxLayer { x: 0, y: 30, w: 720, h: 54, fill: "#b00000".into(), line: "transparent".into(), line_width: 0 }));
    p.layers.push(Layer::Text(TextLayer { x: 60, y: 30, w: 600, h: 54, text: title.into(), colour: "#ffffff".into(), size: 31, align: "left".into(), valign: "middle".into() }));
}

fn tpl_menu(n: usize, video: bool) -> MhegPage {
    let mut p = MhegPage::empty(&format!("Index {n}"));
    p.background = "#202020".into();
    header(&mut p, "Main index");
    if video {
        p.layers.push(Layer::Video(VideoLayer { x: 52, y: 108 }));
    } else {
        p.layers.push(Layer::Image(ImageLayer { x: 52, y: 108, w: VIDEO_W, h: VIDEO_H, source: String::new(), refresh: 0 }));
    }
    p.layers.push(text_layer(52, 400, VIDEO_W, 90, "Use the arrow keys and OK to choose a page.", "#ffffff", 24));
    p.layers.push(Layer::Menu(MenuLayer {
        x: 412,
        y: 108,
        w: 256,
        item_height: 40,
        gap: 4,
        size: 24,
        colour: "#3a3a3a".into(),
        text_colour: "#ffffff".into(),
        highlight: "#c00000".into(),
        highlight_text: "#ffffff".into(),
        items: ["News", "Sport", "Weather", "Entertainment", "Help"].iter().map(|s| MenuItem { label: s.to_string(), page: None }).collect(),
    }));
    p
}

fn tpl_picture(n: usize, _: bool) -> MhegPage {
    let mut p = MhegPage::empty(&format!("Page {n}"));
    p.background = "#00205b".into();
    header(&mut p, "Title");
    p.layers.push(Layer::Image(ImageLayer { x: 60, y: 110, w: 300, h: 220, source: String::new(), refresh: 0 }));
    p.layers.push(text_layer(380, 110, 280, 360, "Text next to the picture.", "#ffffff", 24));
    p
}

fn tpl_now_playing(n: usize, _: bool) -> MhegPage {
    let mut p = MhegPage::empty(&format!("Now playing {n}"));
    p.background = "#101018".into();
    p.layers.push(text_layer(60, 40, 600, 46, "Now playing", "#ffcc00", 36));
    // "Loading…" sits under the picture and shows until the picture arrives
    p.layers.push(Layer::Text(TextLayer { x: 60, y: 110, w: 300, h: 300, text: "Loading…".into(), colour: "#808080".into(), size: 24, align: "centre".into(), valign: "middle".into() }));
    p.layers.push(Layer::Image(ImageLayer { x: 60, y: 110, w: 300, h: 300, source: String::new(), refresh: 15 }));
    p.layers.push(text_layer(390, 110, 270, 300, "Artist – Title", "#ffffff", 26));
    p
}

// ---------------------------------------------------------------- pictures for the canvas

#[derive(Clone)]
enum Pic {
    Loading,
    Ready(egui::TextureHandle, u32, u32),
    Failed(String),
}
type Pics = Arc<Mutex<HashMap<String, Pic>>>;

fn pics(ctx: &egui::Context) -> Pics {
    ctx.data_mut(|d| d.get_temp_mut_or_insert_with(egui::Id::NULL.with("mheg_pics"), || Pics::default()).clone())
}

/// The picture for the canvas, decoded in the background with ffmpeg (files and URLs).
fn picture(ctx: &egui::Context, input: &str) -> Pic {
    let pics = pics(ctx);
    let mut m = pics.lock().unwrap();
    if let Some(p) = m.get(input) {
        return p.clone();
    }
    m.insert(input.to_string(), Pic::Loading);
    let (ctx, pics2, input) = (ctx.clone(), pics.clone(), input.to_string());
    std::thread::spawn(move || {
        let v = match decode(&input) {
            Ok((w, h, rgba)) => {
                let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
                Pic::Ready(ctx.load_texture(format!("mheg {input}"), img, egui::TextureOptions::LINEAR), w as u32, h as u32)
            }
            Err(e) => Pic::Failed(e),
        };
        pics2.lock().unwrap().insert(input, v);
        ctx.request_repaint();
    });
    Pic::Loading
}

fn forget_picture(ctx: &egui::Context, input: &str) {
    pics(ctx).lock().unwrap().remove(input);
}

/// Decodes a picture to RGBA (at most 720x576) via ffmpeg's PAM output.
fn decode(input: &str) -> Result<(usize, usize, Vec<u8>), String> {
    let mut cmd = std::process::Command::new(dvbt_tx::mux::ffmpeg_bin());
    dvbt_tx::mux::no_window(&mut cmd).args(["-hide_banner", "-v", "error"]);
    if mheg::is_url(input) {
        cmd.args(["-rw_timeout", "10000000"]);
    }
    let o = cmd
        .arg("-i")
        .arg(input)
        .args(["-frames:v", "1", "-vf", "scale='min(720,iw)':'min(576,ih)':force_original_aspect_ratio=decrease", "-pix_fmt", "rgba", "-f", "image2pipe", "-c:v", "pam", "-"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .map_err(|e| e.to_string())?;
    let d = o.stdout;
    let end = d.windows(7).position(|w| w == b"ENDHDR\n").ok_or_else(|| {
        let e = String::from_utf8_lossy(&o.stderr);
        e.trim().lines().last().unwrap_or("cannot read the picture").to_string()
    })?;
    let head = String::from_utf8_lossy(&d[..end]).to_string();
    let field = |k: &str| head.lines().find_map(|l| l.strip_prefix(k).and_then(|v| v.trim().parse::<usize>().ok()));
    let (w, h, depth) = (field("WIDTH ").ok_or("bad picture")?, field("HEIGHT ").ok_or("bad picture")?, field("DEPTH ").unwrap_or(4));
    let px = d.get(end + 7..end + 7 + w * h * depth).ok_or("short picture")?;
    let rgba = if depth == 4 { px.to_vec() } else { px.chunks(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect() };
    Ok((w, h, rgba))
}

// ---------------------------------------------------------------- canvas

fn col(s: &str) -> Option<Color32> {
    let v = mheg::parse_colour(s).ok()?;
    if v[3] == 0xff { None } else { Some(Color32::from_rgb(v[0], v[1], v[2])) }
}

const SELECT: Color32 = Color32::from_rgb(0x40, 0xa0, 0xff);

fn canvas(ui: &mut egui::Ui, app: &mut MhegApp, st: &mut State, base: Option<&Path>, video: bool, k: f32) -> bool {
    let mut ch = false;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(720.0 * k, 576.0 * k), egui::Sense::click_and_drag());
    let o = rect.min;
    let at = |x: i32, y: i32| o + egui::vec2(x as f32 * k, y as f32 * k);
    let r_of = |(x, y, w, h): (i32, i32, i32, i32)| Rect::from_min_size(at(x, y), egui::vec2(w as f32 * k, h as f32 * k));
    let titles: Vec<String> = (0..app.pages.len()).map(|i| app.pages[i].name.clone()).collect();
    let app_ticker = app.ticker.clone();
    let p = &mut app.pages[st.page];
    let painter = ui.painter_at(rect);

    // background: the channel's video when transparent
    match col(&p.background) {
        Some(c) => {
            painter.rect_filled(rect, 0.0, c);
        }
        None => {
            fake_video(&painter, rect, "(channel video)");
        }
    }
    if let (true, Some(v)) = (video, p.video()) {
        fake_video(&painter, r_of((v.x, v.y, VIDEO_W, VIDEO_H)), "channel video");
    }
    for l in &p.layers {
        draw_layer(ui.ctx(), &painter, l, k, &r_of, base);
    }
    if let Some(t) = app_ticker.as_ref().filter(|t| t.on_pages) {
        draw_ticker(ui.ctx(), &painter, t, k, &r_of);
    }
    // colour key footer
    if p.footer {
        let mut fx = 60;
        for (t, c) in [(p.red, (0xe0, 0x20, 0x20)), (p.green, (0x20, 0xd0, 0x20)), (p.yellow, (0xf0, 0xe0, 0x20)), (p.blue, (0x40, 0x90, 0xff))] {
            let Some(t) = t.filter(|t| *t >= 1 && *t <= titles.len()) else { continue };
            painter.rect_filled(r_of((fx, 527, 18, 18)), 0.0, Color32::from_rgb(c.0, c.1, c.2));
            let name = if titles[t - 1].trim().is_empty() { format!("Page {t}") } else { titles[t - 1].chars().take(20).collect() };
            painter.text(at(fx + 26, 524), egui::Align2::LEFT_TOP, name, egui::FontId::proportional(24.0 * k), Color32::WHITE);
            fx += 160;
        }
    }
    // selection
    if let Some(l) = st.layer.and_then(|i| p.layers.get(i)) {
        let r = r_of(l.rect());
        painter.rect_stroke(r, 0.0, egui::Stroke::new(2.0, SELECT), egui::StrokeKind::Outside);
        if !matches!(l, Layer::Video(_)) {
            painter.rect_filled(Rect::from_center_size(r.max, egui::vec2(9.0, 9.0)), 0.0, SELECT);
        }
    }

    // select / move / resize
    let to_page = |pos: Pos2| ((pos.x - o.x) / k, (pos.y - o.y) / k);
    if resp.clicked() || resp.drag_started() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let on_handle = st.layer.and_then(|i| p.layers.get(i)).map(|l| !matches!(l, Layer::Video(_)) && r_of(l.rect()).max.distance(pos) < 10.0).unwrap_or(false);
            if !on_handle {
                let (px, py) = to_page(pos);
                let hit = |l: &Layer| {
                    let (x, y, w, h) = l.rect();
                    px >= x as f32 && py >= y as f32 && px < (x + w) as f32 && py < (y + h) as f32
                };
                // top layer first; the video window is always at the bottom
                let order: Vec<usize> = (0..p.layers.len()).rev().filter(|&i| !matches!(p.layers[i], Layer::Video(_))).chain((0..p.layers.len()).filter(|&i| matches!(p.layers[i], Layer::Video(_)))).collect();
                st.layer = order.into_iter().find(|&i| hit(&p.layers[i]));
            }
            if resp.drag_started() {
                st.drag = st.layer.map(|i| Drag { start: pos, rect: p.layers[i].rect(), resize: on_handle });
            }
        }
    }
    if resp.dragged() {
        if let (Some(d), Some(i), Some(pos)) = (st.drag, st.layer, resp.interact_pointer_pos()) {
            let dx = ((pos.x - d.start.x) / k).round() as i32;
            let dy = ((pos.y - d.start.y) / k).round() as i32;
            let (x, y, w, h) = d.rect;
            let l = &mut p.layers[i];
            if d.resize {
                l.set_size(w + dx, h + dy);
            } else {
                l.set_pos((x + dx).clamp(-w + 8, 712), (y + dy).clamp(-h + 8, 568));
            }
            ch |= l.rect() != (x, y, w, h);
        }
    }
    if resp.drag_stopped() {
        st.drag = None;
    }
    // arrow keys nudge the selected layer
    if resp.hovered() || resp.has_focus() {
        if let Some(i) = st.layer {
            let (dx, dy) = ui.input(|inp| {
                let step = if inp.modifiers.shift { 10 } else { 2 };
                let mut d = (0, 0);
                if inp.key_pressed(egui::Key::ArrowLeft) { d.0 -= step; }
                if inp.key_pressed(egui::Key::ArrowRight) { d.0 += step; }
                if inp.key_pressed(egui::Key::ArrowUp) { d.1 -= step; }
                if inp.key_pressed(egui::Key::ArrowDown) { d.1 += step; }
                d
            });
            if dx != 0 || dy != 0 {
                let (x, y, _, _) = p.layers[i].rect();
                p.layers[i].set_pos(x + dx, y + dy);
                ch = true;
            }
        }
    }
    ch
}

fn fake_video(painter: &egui::Painter, r: Rect, label: &str) {
    // a test-card-ish stand-in for the channel's picture
    let bars = [(0xc0, 0xc0, 0xc0), (0xc0, 0xc0, 0x00), (0x00, 0xc0, 0xc0), (0x00, 0xc0, 0x00), (0xc0, 0x00, 0xc0), (0xc0, 0x00, 0x00), (0x00, 0x00, 0xc0)];
    let w = r.width() / bars.len() as f32;
    for (i, (cr, cg, cb)) in bars.iter().enumerate() {
        let b = Rect::from_min_size(r.min + egui::vec2(i as f32 * w, 0.0), egui::vec2(w + 0.5, r.height()));
        painter.rect_filled(b, 0.0, Color32::from_rgb(*cr / 2, *cg / 2, *cb / 2));
    }
    painter.text(r.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(14.0), Color32::from_white_alpha(200));
}

fn draw_layer(ctx: &egui::Context, painter: &egui::Painter, l: &Layer, k: f32, r_of: &dyn Fn((i32, i32, i32, i32)) -> Rect, base: Option<&Path>) {
    let r = r_of(l.rect());
    match l {
        Layer::Box(b) => {
            if let Some(c) = col(&b.fill) {
                painter.rect_filled(r, 0.0, c);
            }
            if let Some(c) = col(&b.line) {
                painter.rect_stroke(r, 0.0, egui::Stroke::new(b.line_width.max(1) as f32 * k, c), egui::StrokeKind::Inside);
            }
        }
        Layer::Text(t) => {
            text(painter, r, &t.text, t.size, col(&t.colour).unwrap_or(Color32::WHITE), &t.align, &t.valign, k);
        }
        Layer::Image(i) => {
            if i.source.trim().is_empty() {
                painter.rect_stroke(r, 0.0, egui::Stroke::new(1.0, Color32::from_gray(160)), egui::StrokeKind::Inside);
                painter.text(r.center(), egui::Align2::CENTER_CENTER, "(choose a picture)", egui::FontId::proportional(12.0), Color32::from_gray(200));
                return;
            }
            match picture(ctx, &mheg::picture_input(&i.source, base)) {
                Pic::Ready(tex, w, h) => {
                    // like the builder: fit inside the box, keeping its shape, centred
                    let s = (r.width() / w as f32).min(r.height() / h as f32);
                    let size = egui::vec2(w as f32 * s, h as f32 * s);
                    let pr = Rect::from_center_size(r.center(), size);
                    painter.image(tex.id(), pr, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                }
                Pic::Loading => {
                    painter.rect_stroke(r, 0.0, egui::Stroke::new(1.0, Color32::from_gray(140)), egui::StrokeKind::Inside);
                }
                Pic::Failed(e) => {
                    painter.rect_stroke(r, 0.0, egui::Stroke::new(1.0, Color32::LIGHT_RED), egui::StrokeKind::Inside);
                    let g = painter.layout(format!("Cannot load the picture:\n{e}"), egui::FontId::proportional(11.0), Color32::LIGHT_RED, r.width() - 8.0);
                    painter.galley(r.min + egui::vec2(4.0, 4.0), g, Color32::LIGHT_RED);
                }
            }
        }
        Layer::Menu(m) => {
            for (j, it) in m.items.iter().enumerate() {
                let ir = r_of(m.item_rect(j));
                let (bg, fg) = if j == 0 { (&m.highlight, &m.highlight_text) } else { (&m.colour, &m.text_colour) };
                if let Some(c) = col(bg) {
                    painter.rect_filled(ir, 0.0, c);
                }
                let tr = Rect::from_min_max(ir.min + egui::vec2(12.0 * k, 0.0), ir.max - egui::vec2(12.0 * k, 0.0));
                text(painter, tr, &it.label, m.size, col(fg).unwrap_or(Color32::WHITE), "left", "middle", k);
            }
        }
        Layer::News(n) => {
            let items = match feed(ctx, &n.feed) {
                Feed::Ready(v) if !v.is_empty() => v.iter().take(n.max_items.max(1)).map(|i| i.title.clone()).collect(),
                Feed::Ready(_) => vec!["(the feed has no stories)".to_string()],
                Feed::Loading => vec!["Loading news...".to_string()],
                Feed::Failed(e) => vec![format!("Cannot fetch the feed: {e}")],
                Feed::None => vec!["(enter the feed's URL)".to_string()],
            };
            for j in 0..n.max_items.max(1) {
                let ir = r_of(n.item_rect(j));
                let (bg, fg) = if j == 0 { (&n.highlight, &n.highlight_text) } else { (&n.colour, &n.text_colour) };
                if let Some(c) = col(bg) {
                    painter.rect_filled(ir, 0.0, c);
                }
                let tr = Rect::from_min_max(ir.min + egui::vec2(12.0 * k, 0.0), ir.max - egui::vec2(12.0 * k, 0.0));
                if let Some(t) = items.get(j) {
                    text(painter, tr, &one_line(t, n.size, (n.w - 24) as f32), n.size, col(fg).unwrap_or(Color32::WHITE), "left", "middle", k);
                }
            }
        }
        Layer::Video(_) => {}
    }
}

/// Cuts `s` to fit `w` pixels on one line (as the builder does for headlines).
fn one_line(s: &str, size: u32, w: f32) -> String {
    if mheg::text_width(s, size) <= w {
        return s.to_string();
    }
    let mut out = String::new();
    for c in s.chars() {
        if mheg::text_width(&format!("{out}{c}..."), size) > w {
            break;
        }
        out.push(c);
    }
    format!("{}...", out.trim_end())
}

/// The channel with the ticker (and the RED prompt) over it.
fn tv_canvas(ui: &mut egui::Ui, app: &MhegApp, k: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(720.0 * k, 576.0 * k), egui::Sense::hover());
    let o = rect.min;
    let r_of = |(x, y, w, h): (i32, i32, i32, i32)| Rect::from_min_size(o + egui::vec2(x as f32 * k, y as f32 * k), egui::vec2(w as f32 * k, h as f32 * k));
    let painter = ui.painter_at(rect);
    fake_video(&painter, rect, "(channel video)");
    if app.start != "immediate" && !app.prompt.trim().is_empty() {
        let pr = r_of((560, 40, 130, 44));
        painter.rect_filled(pr, 0.0, Color32::from_rgb(0xc0, 0, 0));
        text(&painter, pr, &app.prompt, 22, Color32::WHITE, "centre", "middle", k);
    }
    match &app.ticker {
        Some(t) => draw_ticker(ui.ctx(), &painter, t, k, &r_of),
        None => {
            painter.text(rect.center_bottom() - egui::vec2(0.0, 40.0 * k), egui::Align2::CENTER_CENTER, "Ticker off: turn it on at the right", egui::FontId::proportional(16.0), Color32::WHITE);
        }
    }
}

fn draw_ticker(ctx: &egui::Context, painter: &egui::Painter, t: &Ticker, k: f32, r_of: &dyn Fn((i32, i32, i32, i32)) -> Rect) {
    let (y, h) = (t.y, t.h.max(16));
    painter.rect_filled(r_of((0, y, 720, h)), 0.0, col(&t.colour).unwrap_or(Color32::BLACK));
    let label_w = if t.label.trim().is_empty() { 0 } else { (mheg::text_width(&t.label, t.size) as i32 + 32).max(60) };
    let heads: Vec<String> = match feed(ctx, &t.feed) {
        Feed::Ready(v) if !v.is_empty() => v.iter().map(|i| i.title.clone()).collect(),
        Feed::Failed(e) => vec![format!("Cannot fetch the feed: {e}")],
        Feed::None => vec!["(enter the feed's URL)".to_string()],
        _ => vec!["Loading news...".to_string()],
    };
    let fg = col(&t.colour_text).unwrap_or(Color32::WHITE);
    let now = ctx.input(|i| i.time);
    let clip = r_of((label_w, y, 720 - label_w, h));
    if t.mode == "scroll" {
        let line = heads.join(mheg::TICKER_SEP) + mheg::TICKER_SEP;
        let total = mheg::text_width(&line, t.size).max(100.0);
        let off = (now * t.speed.clamp(10, 400) as f64) as f32 % (total + 720.0);
        let x = 720.0 - off;
        let tr = r_of(((x as i32), y, total as i32 + 40, h));
        text(&painter.with_clip_rect(clip), tr, &line, t.size, fg, "left", "middle", k);
        ctx.request_repaint();
    } else {
        let n = heads.len().max(1);
        let j = (now / t.seconds.clamp(2, 120) as f64) as usize % n;
        let tr = r_of((label_w + 16, y, 720 - label_w - 56, h));
        text(&painter.with_clip_rect(clip), tr, &one_line(&heads[j], t.size, tr.width() / k), t.size, fg, "left", "middle", k);
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
    if label_w > 0 {
        let lr = r_of((0, y, label_w, h));
        painter.rect_filled(lr, 0.0, col(&t.label_colour).unwrap_or(Color32::RED));
        text(painter, lr, &t.label, t.size, col(&t.label_text_colour).unwrap_or(Color32::WHITE), "centre", "middle", k);
    }
}

// ---------------------------------------------------------------- news feeds (preview)

#[derive(Clone)]
enum Feed {
    None,
    Loading,
    Ready(Vec<NewsItem>),
    Failed(String),
}
type Feeds = Arc<Mutex<HashMap<String, Feed>>>;

fn feeds(ctx: &egui::Context) -> Feeds {
    ctx.data_mut(|d| d.get_temp_mut_or_insert_with(egui::Id::NULL.with("mheg_feeds"), || Feeds::default()).clone())
}

/// The feed's stories for the preview, fetched in the background.
fn feed(ctx: &egui::Context, url: &str) -> Feed {
    let url = url.trim();
    if url.is_empty() {
        return Feed::None;
    }
    let all = feeds(ctx);
    let mut m = all.lock().unwrap();
    if let Some(f) = m.get(url) {
        return f.clone();
    }
    m.insert(url.to_string(), Feed::Loading);
    let (ctx, all2, url) = (ctx.clone(), all.clone(), url.to_string());
    std::thread::spawn(move || {
        let v = match dvbt_tx::mux::news::fetch(&url) {
            Ok(items) => Feed::Ready(items),
            Err(e) => Feed::Failed(format!("{e:#}")),
        };
        all2.lock().unwrap().insert(url, v);
        ctx.request_repaint();
    });
    Feed::Loading
}

fn forget_feed(ctx: &egui::Context, url: &str) {
    feeds(ctx).lock().unwrap().remove(url.trim());
}

fn feed_status(ui: &mut egui::Ui, url: &str) {
    let (t, c) = match feed(ui.ctx(), url) {
        Feed::None => return,
        Feed::Loading => ("Fetching...".to_string(), ui.visuals().weak_text_color()),
        Feed::Ready(v) => (format!("{} stories", v.len()), Color32::from_rgb(0x60, 0xc0, 0x60)),
        Feed::Failed(e) => (e, Color32::LIGHT_RED),
    };
    ui.label(RichText::new(t).color(c).small());
}

fn ticker_settings(ui: &mut egui::Ui, app: &mut MhegApp) -> bool {
    let mut ch = false;
    ui.label(RichText::new("News ticker").strong());
    let mut on = app.ticker.is_some();
    if ui.checkbox(&mut on, "Headlines along the bottom of the screen").on_hover_text("Runs over the TV picture while the app is loaded, without the viewer pressing anything").changed() {
        app.ticker = if on { Some(Ticker::default()) } else { None };
        ch = true;
    }
    let Some(t) = app.ticker.as_mut() else {
        ui.label(RichText::new("The headlines come from an RSS or Atom feed and are kept up to date over the air.").weak().small());
        return ch;
    };
    egui::Grid::new("mheg_ticker_g").num_columns(2).spacing([8.0, 5.0]).show(ui, |ui| {
        ui.label("Feed");
        ui.vertical(|ui| {
            ch |= ui.add(egui::TextEdit::singleline(&mut t.feed).desired_width(220.0).hint_text("https://… RSS or Atom")).changed();
            ui.horizontal(|ui| {
                if ui.button("Fetch now").clicked() {
                    forget_feed(ui.ctx(), &t.feed);
                }
                feed_status(ui, &t.feed);
            });
        });
        ui.end_row();
        ui.label("Fetch every");
        ch |= ui.add(egui::DragValue::new(&mut t.refresh_minutes).range(1..=240).suffix(" min")).changed();
        ui.end_row();
        ui.label("Style");
        ui.horizontal(|ui| {
            for (v, label) in [("scroll", "Scrolls along"), ("rotate", "One at a time")] {
                if ui.selectable_label(t.mode == v, label).clicked() {
                    t.mode = v.into();
                    ch = true;
                }
            }
        });
        ui.end_row();
        if t.mode == "scroll" {
            ui.label("Speed");
            ch |= ui.add(egui::DragValue::new(&mut t.speed).range(20..=300).suffix(" px/s")).changed();
        } else {
            ui.label("Each for");
            ch |= ui.add(egui::DragValue::new(&mut t.seconds).range(2..=120).suffix(" s")).changed();
        }
        ui.end_row();
        ui.label("Position");
        ui.horizontal(|ui| {
            ch |= ui.add(egui::DragValue::new(&mut t.y).prefix("y ").range(0..=560)).changed();
            ch |= ui.add(egui::DragValue::new(&mut t.h).prefix("h ").range(20..=80)).changed();
        });
        ui.end_row();
        ui.label("Bar");
        ui.horizontal(|ui| {
            ch |= colour(ui, &mut t.colour, None);
            ch |= colour(ui, &mut t.colour_text, None);
        });
        ui.end_row();
        ui.label("Text size");
        ch |= size_combo(ui, "mheg_ticker_size", &mut t.size);
        ui.end_row();
        ui.label("Label");
        ui.horizontal(|ui| {
            ch |= ui.add(egui::TextEdit::singleline(&mut t.label).desired_width(80.0).hint_text("none")).changed();
            ch |= colour(ui, &mut t.label_colour, None);
            ch |= colour(ui, &mut t.label_text_colour, None);
        });
        ui.end_row();
        ui.label("");
        ch |= ui.checkbox(&mut t.on_pages, "also over the app's pages").changed();
        ui.end_row();
    });
    ui.label(RichText::new("Stories arrive with the carousel, so keep the bitrate up if the ticker is slow to change.").weak().small());
    ch
}

/// Text roughly as the TV draws it (Tiresias-like size, wrapped, aligned in its box).
#[allow(clippy::too_many_arguments)]
fn text(painter: &egui::Painter, r: Rect, s: &str, size: u32, c: Color32, align: &str, valign: &str, k: f32) {
    let mut job = egui::text::LayoutJob::simple(s.to_string(), egui::FontId::proportional(size as f32 * 0.95 * k), c, r.width().max(1.0));
    let (h, x) = match align {
        "centre" | "center" => (egui::Align::Center, r.center().x),
        "right" => (egui::Align::RIGHT, r.max.x),
        _ => (egui::Align::LEFT, r.min.x),
    };
    job.halign = h;
    let g = painter.layout_job(job);
    let gh = g.size().y;
    let y = match valign {
        "middle" | "centre" | "center" => r.center().y - gh / 2.0,
        "bottom" => r.max.y - gh,
        _ => r.min.y,
    };
    painter.with_clip_rect(r.expand(1.0)).galley(Pos2::new(x, y), g, c);
}

// ---------------------------------------------------------------- settings

fn colour(ui: &mut egui::Ui, value: &mut String, transparent: Option<&str>) -> bool {
    let mut ch = false;
    let is_t = value.trim().eq_ignore_ascii_case("transparent");
    let mut rgb = mheg::parse_colour(value).map(|c| [c[0], c[1], c[2]]).unwrap_or([0, 0, 0]);
    ui.horizontal(|ui| {
        ui.add_enabled_ui(!is_t, |ui| {
            if ui.color_edit_button_srgb(&mut rgb).changed() {
                *value = format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
                ch = true;
            }
        });
        if let Some(label) = transparent {
            let mut t = is_t;
            if ui.checkbox(&mut t, label).changed() {
                *value = if t { "transparent".into() } else { "#202020".into() };
                ch = true;
            }
        }
    });
    ch
}

fn page_combo(ui: &mut egui::Ui, salt: impl std::hash::Hash + std::fmt::Debug, value: &mut Option<usize>, titles: &[String]) -> bool {
    let mut ch = false;
    let cur = value.and_then(|t| titles.get(t - 1).cloned()).unwrap_or_else(|| "(nothing)".into());
    egui::ComboBox::new(salt, "").selected_text(cur).width(190.0).show_ui(ui, |ui| {
        if ui.selectable_label(value.is_none(), "(nothing)").clicked() {
            *value = None;
            ch = true;
        }
        for (i, t) in titles.iter().enumerate() {
            if ui.selectable_label(*value == Some(i + 1), t).clicked() {
                *value = Some(i + 1);
                ch = true;
            }
        }
    });
    ch
}

fn page_settings(ui: &mut egui::Ui, app: &mut MhegApp, page: usize) -> bool {
    let mut ch = false;
    let titles: Vec<String> = (0..app.pages.len()).map(|i| page_label(app, i)).collect();
    let p = &mut app.pages[page];
    ui.label(RichText::new(format!("Page {}", page + 1)).strong());
    egui::Grid::new("mheg_page_g").num_columns(2).spacing([8.0, 5.0]).show(ui, |ui| {
        ui.label("Name");
        ch |= ui.add(egui::TextEdit::singleline(&mut p.name).desired_width(200.0)).on_hover_text("Shown on keys and menu items that open this page").changed();
        ui.end_row();
        ui.label("Background");
        ch |= colour(ui, &mut p.background, Some("transparent (video)"));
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
                ui.label(RichText::new("(stays)").weak());
            }
        });
        ui.end_row();
        for (name, key) in [("Red key", &mut p.red), ("Green key", &mut p.green), ("Yellow key", &mut p.yellow), ("Blue key", &mut p.blue)] {
            ui.label(name);
            ch |= page_combo(ui, ("mheg_key", name), key, &titles);
            ui.end_row();
        }
        ui.label("");
        ch |= ui.checkbox(&mut p.footer, "show key labels at the bottom").changed();
        ui.end_row();
    });
    ch
}

fn layer_list(ui: &mut egui::Ui, app: &mut MhegApp, st: &mut State, video: bool) -> bool {
    let mut ch = false;
    let p = &mut app.pages[st.page];
    ui.label(RichText::new("Layers (top first)").strong());
    ui.horizontal_wrapped(|ui| {
        let add = |l: Layer, p: &mut MhegPage, st: &mut State| {
            p.layers.push(l);
            st.layer = Some(p.layers.len() - 1);
        };
        if ui.button("+ Box").clicked() {
            add(Layer::Box(BoxLayer { x: 60, y: 100, w: 200, h: 120, fill: "#c00000".into(), line: "transparent".into(), line_width: 0 }), p, st);
            ch = true;
        }
        if ui.button("+ Text").clicked() {
            add(text_layer(60, 100, 300, 40, "Text", "#ffffff", 24), p, st);
            ch = true;
        }
        if ui.button("+ Picture").clicked() {
            add(Layer::Image(ImageLayer { x: 60, y: 100, w: 280, h: 210, source: String::new(), refresh: 0 }), p, st);
            ch = true;
        }
        if ui.button("+ Menu").on_hover_text("A list the viewer moves through with the arrow keys; OK opens the item's page").clicked() {
            let items = vec![MenuItem { label: "First".into(), page: None }, MenuItem { label: "Second".into(), page: None }, MenuItem { label: "Third".into(), page: None }];
            add(
                Layer::Menu(MenuLayer {
                    x: 400,
                    y: 110,
                    w: 260,
                    item_height: 40,
                    gap: 4,
                    size: 24,
                    colour: "#3a3a3a".into(),
                    text_colour: "#ffffff".into(),
                    highlight: "#c00000".into(),
                    highlight_text: "#ffffff".into(),
                    items,
                }),
                p,
                st,
            );
            ch = true;
        }
        if ui.button("+ News").on_hover_text("Headlines from an RSS/Atom feed; OK opens the story, Back returns to the list").clicked() {
            add(
                Layer::News(NewsLayer {
                    x: 60,
                    y: 110,
                    w: 600,
                    feed: String::new(),
                    max_items: 6,
                    item_height: 40,
                    gap: 4,
                    size: 24,
                    colour: "#303030".into(),
                    text_colour: "#ffffff".into(),
                    highlight: "#c00000".into(),
                    highlight_text: "#ffffff".into(),
                    refresh_minutes: 5,
                }),
                p,
                st,
            );
            ch = true;
        }
        let has_video = p.video().is_some();
        if ui
            .add_enabled(video && !has_video, egui::Button::new("+ Channel video"))
            .on_hover_text("The channel's own picture in a quarter-screen window (one per page)")
            .on_disabled_hover_text(if video { "This page already shows the video" } else { "Radio channels have no video" })
            .clicked()
        {
            add(Layer::Video(VideoLayer { x: 52, y: 108 }), p, st);
            ch = true;
        }
    });
    let n = p.layers.len();
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_min_width(300.0);
        if n == 0 {
            ui.label(RichText::new("No layers yet: add one above.").weak());
        }
        for i in (0..n).rev() {
            if ui.selectable_label(st.layer == Some(i), p.layers[i].summary()).clicked() {
                st.layer = Some(i);
            }
        }
    });
    if let Some(i) = st.layer {
        ui.horizontal(|ui| {
            if ui.add_enabled(i + 1 < n, egui::Button::new("Up")).on_hover_text("Draw above the next layer").clicked() {
                p.layers.swap(i, i + 1);
                st.layer = Some(i + 1);
                ch = true;
            }
            if ui.add_enabled(i > 0, egui::Button::new("Down")).clicked() {
                p.layers.swap(i, i - 1);
                st.layer = Some(i - 1);
                ch = true;
            }
            if ui.add_enabled(!matches!(p.layers[i], Layer::Video(_)), egui::Button::new("Duplicate")).clicked() {
                let mut l = p.layers[i].clone();
                let (x, y, _, _) = l.rect();
                l.set_pos(x + 12, y + 12);
                p.layers.insert(i + 1, l);
                st.layer = Some(i + 1);
                ch = true;
            }
            if ui.button("Delete").clicked() {
                p.layers.remove(i);
                st.layer = None;
                ch = true;
            }
        });
    }
    ch
}

fn layer_settings(ui: &mut egui::Ui, l: &mut Layer, titles: &[String], base: Option<&Path>) -> bool {
    let mut ch = false;
    ui.label(RichText::new(l.kind()).strong());
    // position and size
    let (mut x, mut y, mut w, mut h) = l.rect();
    ui.horizontal(|ui| {
        let a = ui.add(egui::DragValue::new(&mut x).prefix("x ").range(-700..=715)).changed();
        let b = ui.add(egui::DragValue::new(&mut y).prefix("y ").range(-570..=570)).changed();
        if a || b {
            l.set_pos(x, y);
            ch = true;
        }
        if !matches!(l, Layer::Video(_)) {
            let a = ui.add(egui::DragValue::new(&mut w).prefix("w ").range(4..=720)).changed();
            let b = ui.add(egui::DragValue::new(&mut h).prefix("h ").range(4..=576)).changed();
            if a || b {
                l.set_size(w, h);
                ch = true;
            }
        }
    });
    egui::Grid::new("mheg_layer_g").num_columns(2).spacing([8.0, 5.0]).show(ui, |ui| match l {
        Layer::Box(b) => {
            ui.label("Fill");
            ch |= colour(ui, &mut b.fill, Some("none"));
            ui.end_row();
            ui.label("Outline");
            ui.horizontal(|ui| {
                ch |= colour(ui, &mut b.line, Some("none"));
                if !b.line.eq_ignore_ascii_case("transparent") {
                    ch |= ui.add(egui::DragValue::new(&mut b.line_width).range(1..=20).suffix(" px")).changed();
                }
            });
            ui.end_row();
        }
        Layer::Text(t) => {
            ui.label("Text");
            ch |= ui.add(egui::TextEdit::multiline(&mut t.text).desired_width(220.0).desired_rows(4)).changed();
            ui.end_row();
            ui.label("Colour");
            ch |= colour(ui, &mut t.colour, None);
            ui.end_row();
            ui.label("Size");
            ch |= size_combo(ui, "mheg_text_size", &mut t.size);
            ui.end_row();
            ui.label("Align");
            ui.horizontal(|ui| {
                for (v, label) in [("left", "Left"), ("centre", "Centre"), ("right", "Right")] {
                    if ui.selectable_label(t.align == v, label).clicked() {
                        t.align = v.into();
                        ch = true;
                    }
                }
            });
            ui.end_row();
            ui.label("");
            ui.horizontal(|ui| {
                for (v, label) in [("top", "Top"), ("middle", "Middle"), ("bottom", "Bottom")] {
                    if ui.selectable_label(t.valign == v, label).clicked() {
                        t.valign = v.into();
                        ch = true;
                    }
                }
            });
            ui.end_row();
        }
        Layer::Image(i) => {
            ui.label("Picture");
            ui.vertical(|ui| {
                ch |= ui.add(egui::TextEdit::singleline(&mut i.source).desired_width(220.0).hint_text("file, or https://… URL")).changed();
                ui.horizontal(|ui| {
                    if ui.button("Choose file…").clicked() {
                        let mut d = rfd::FileDialog::new().add_filter("Pictures", &["png", "jpg", "jpeg"]);
                        if let Some(b) = base {
                            d = d.set_directory(b);
                        }
                        if let Some(f) = d.pick_file() {
                            i.source = f.to_string_lossy().to_string();
                            ch = true;
                        }
                    }
                    if !i.source.trim().is_empty() && ui.button("Reload").on_hover_text("Fetch the picture again for this preview").clicked() {
                        forget_picture(ui.ctx(), &mheg::picture_input(&i.source, base));
                    }
                });
            });
            ui.end_row();
            ui.label("Update live");
            ui.horizontal(|ui| {
                let mut live = i.refresh > 0;
                if ui
                    .checkbox(&mut live, "")
                    .on_hover_text("Fetch the picture again every few seconds and send it to the TVs while the page is up (e.g. album art from a URL)")
                    .changed()
                {
                    i.refresh = if live { 15 } else { 0 };
                    ch = true;
                }
                if i.refresh > 0 {
                    ui.label("every");
                    ch |= ui.add(egui::DragValue::new(&mut i.refresh).range(10..=3600).suffix(" s")).changed();
                }
            });
            ui.end_row();
            ui.label("");
            ui.label(RichText::new("The picture is scaled to fit the box, keeping its shape.").weak().small());
            ui.end_row();
        }
        Layer::Menu(m) => {
            ui.label("Item height");
            ui.horizontal(|ui| {
                ch |= ui.add(egui::DragValue::new(&mut m.item_height).range(16..=120)).changed();
                ui.label("gap");
                ch |= ui.add(egui::DragValue::new(&mut m.gap).range(0..=40)).changed();
            });
            ui.end_row();
            ui.label("Text size");
            ch |= size_combo(ui, "mheg_menu_size", &mut m.size);
            ui.end_row();
            ui.label("Item");
            ui.horizontal(|ui| {
                ch |= colour(ui, &mut m.colour, Some("none"));
                ch |= colour(ui, &mut m.text_colour, None);
            });
            ui.end_row();
            ui.label("Highlighted");
            ui.horizontal(|ui| {
                ch |= colour(ui, &mut m.highlight, None);
                ch |= colour(ui, &mut m.highlight_text, None);
            });
            ui.end_row();
            ui.label("Items");
            ui.vertical(|ui| {
                let mut remove = None;
                for (j, it) in m.items.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ch |= ui.add(egui::TextEdit::singleline(&mut it.label).desired_width(90.0)).changed();
                        ch |= page_combo(ui, ("mheg_item", j), &mut it.page, titles);
                        if ui.small_button("x").clicked() {
                            remove = Some(j);
                        }
                    });
                }
                if let Some(j) = remove {
                    m.items.remove(j);
                    ch = true;
                }
                if ui.button("+ Item").clicked() {
                    m.items.push(MenuItem { label: format!("Item {}", m.items.len() + 1), page: None });
                    ch = true;
                }
                ui.label(RichText::new("Up/Down move the highlight, OK opens the item's page.").weak().small());
            });
            ui.end_row();
        }
        Layer::News(n) => {
            ui.label("Feed");
            ui.vertical(|ui| {
                ch |= ui.add(egui::TextEdit::singleline(&mut n.feed).desired_width(220.0).hint_text("https://… RSS or Atom")).changed();
                ui.horizontal(|ui| {
                    if ui.button("Fetch now").on_hover_text("Fetch the feed again for this preview").clicked() {
                        forget_feed(ui.ctx(), &n.feed);
                    }
                    feed_status(ui, &n.feed);
                });
            });
            ui.end_row();
            ui.label("Fetch every");
            ch |= ui.add(egui::DragValue::new(&mut n.refresh_minutes).range(1..=240).suffix(" min")).on_hover_text("New stories go on air as they come in").changed();
            ui.end_row();
            ui.label("Stories");
            ch |= ui.add(egui::DragValue::new(&mut n.max_items).range(1..=12)).on_hover_text("How many headlines the list shows").changed();
            ui.end_row();
            ui.label("Item height");
            ui.horizontal(|ui| {
                ch |= ui.add(egui::DragValue::new(&mut n.item_height).range(16..=120)).changed();
                ui.label("gap");
                ch |= ui.add(egui::DragValue::new(&mut n.gap).range(0..=40)).changed();
            });
            ui.end_row();
            ui.label("Text size");
            ch |= size_combo(ui, "mheg_news_size", &mut n.size);
            ui.end_row();
            ui.label("Item");
            ui.horizontal(|ui| {
                ch |= colour(ui, &mut n.colour, Some("none"));
                ch |= colour(ui, &mut n.text_colour, None);
            });
            ui.end_row();
            ui.label("Highlighted");
            ui.horizontal(|ui| {
                ch |= colour(ui, &mut n.highlight, None);
                ch |= colour(ui, &mut n.highlight_text, None);
            });
            ui.end_row();
            ui.label("");
            ui.label(
                RichText::new("OK opens a story in the list's place.\nUp/Down: other stories. Back: the list.")
                    .weak()
                    .small(),
            );
            ui.end_row();
        }
        Layer::Video(_) => {
            ui.label("");
            ui.label(
                RichText::new(format!(
                    "The channel's own picture, shrunk to a quarter-screen window ({VIDEO_W}x{VIDEO_H}). It is always under the other layers. Pages without it show the video full screen behind the page."
                ))
                .weak(),
            );
            ui.end_row();
        }
    });
    ch
}

fn size_combo(ui: &mut egui::Ui, salt: &str, size: &mut u32) -> bool {
    let mut ch = false;
    egui::ComboBox::new(salt, "").selected_text(format!("{size} pt")).width(80.0).show_ui(ui, |ui| {
        for s in FONT_SIZES {
            if ui.selectable_label(*size == s, format!("{s} pt")).clicked() {
                *size = s;
                ch = true;
            }
        }
    });
    ch
}
