//! MHEG-5 application builder (ISO/IEC 13522-5, ETSI ES 202 184 profile).
//!
//! A channel's app is a list of pages. Each page becomes an MHEG-5 Scene: a background, then
//! its layers from the bottom up (boxes, text, pictures, a highlighted menu, and a mini-view
//! of the channel's own video), colour-key links to other pages, and an optional timer that
//! moves on to the next page (radio slideshows). Pictures can come from a URL and be fetched
//! again every few seconds; the TV then reloads them without restarting the app.
//! TV channels start with a small "Press RED" prompt over the video; radio channels start
//! straight on page 1. The objects are encoded in ASN.1 BER and returned as carousel files.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MhegApp {
    /// "red_button" (a prompt over the video; red opens page 1) or "immediate" (page 1 at once,
    /// best for radio)
    #[serde(default = "d_start")]
    pub start: String,
    /// text of the red-button prompt
    #[serde(default = "d_prompt")]
    pub prompt: String,
    /// seconds the prompt stays visible (red still works after it hides)
    #[serde(default = "d_prompt_secs")]
    pub prompt_seconds: u32,
    /// how much of the multiplex the app's carousel uses, in kbit/s: more makes pictures
    /// arrive sooner
    #[serde(default = "d_bitrate")]
    pub bitrate: u32,
    /// headlines along the bottom of the screen, over the TV picture
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticker: Option<Ticker>,
    #[serde(default, rename = "page")]
    pub pages: Vec<MhegPage>,
}

/// A news ticker: headlines from a feed in a bar along the bottom of the screen.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct Ticker {
    /// RSS or Atom URL
    #[serde(default)]
    pub feed: String,
    /// "scroll" (moves along) or "rotate" (one headline at a time)
    #[serde(default = "d_scroll")]
    pub mode: String,
    /// scroll speed, pixels per second
    #[serde(default = "d_speed")]
    pub speed: u32,
    /// rotate: seconds per headline
    #[serde(default = "d_rotate_secs")]
    pub seconds: u32,
    #[serde(default = "d_ticker_y")]
    pub y: i32,
    #[serde(default = "d_ticker_h")]
    pub h: i32,
    #[serde(default = "d_ticker_bar")]
    pub colour: String,
    #[serde(default = "d_white")]
    pub colour_text: String,
    /// shown at the left, e.g. "NEWS" (empty = none)
    #[serde(default = "d_ticker_label")]
    pub label: String,
    #[serde(default = "d_menu_highlight")]
    pub label_colour: String,
    #[serde(default = "d_white")]
    pub label_text_colour: String,
    #[serde(default = "d_size")]
    pub size: u32,
    /// also show it on the app's pages (it always shows over the TV picture)
    #[serde(default)]
    pub on_pages: bool,
    #[serde(default = "d_refresh_min")]
    pub refresh_minutes: u32,
}
fn d_scroll() -> String { "scroll".into() }
fn d_speed() -> u32 { 80 }
fn d_rotate_secs() -> u32 { 6 }
fn d_ticker_y() -> i32 { 496 }
fn d_ticker_h() -> i32 { 40 }
fn d_ticker_bar() -> String { "#101010".into() }
fn d_ticker_label() -> String { "NEWS".into() }
fn d_refresh_min() -> u32 { 5 }

impl Default for Ticker {
    fn default() -> Self {
        Ticker {
            feed: String::new(),
            mode: d_scroll(),
            speed: d_speed(),
            seconds: d_rotate_secs(),
            y: d_ticker_y(),
            h: d_ticker_h(),
            colour: d_ticker_bar(),
            colour_text: d_white(),
            label: d_ticker_label(),
            label_colour: d_menu_highlight(),
            label_text_colour: d_white(),
            size: d_size(),
            on_pages: false,
            refresh_minutes: d_refresh_min(),
        }
    }
}
fn d_start() -> String { "red_button".into() }
fn d_prompt() -> String { "Press RED".into() }
fn d_prompt_secs() -> u32 { 10 }
fn d_bitrate() -> u32 { 250 }
fn d_true() -> bool { true }

impl Default for MhegApp {
    fn default() -> Self {
        MhegApp { start: d_start(), prompt: d_prompt(), prompt_seconds: d_prompt_secs(), bitrate: d_bitrate(), ticker: None, pages: vec![MhegPage::default()] }
    }
}

impl MhegApp {
    /// Carousel bitrate in kbit/s (TS level), kept to a sensible range.
    pub fn kbps(&self) -> f64 {
        self.bitrate.clamp(50, 4000) as f64
    }

    /// Turns pages in the older single-title/text/picture format into layers.
    pub fn upgrade(&mut self) {
        for p in &mut self.pages {
            p.upgrade();
        }
    }
    /// Reads an app exported with `export` (a TOML file).
    pub fn import(path: &Path) -> Result<MhegApp> {
        let s = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut a: MhegApp = toml::from_str(&s).context("not an MHEG app file")?;
        a.upgrade();
        Ok(a)
    }
    pub fn export(&self, path: &Path) -> Result<()> {
        let s = toml::to_string_pretty(self)?;
        std::fs::write(path, s).with_context(|| format!("writing {}", path.display()))
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MhegPage {
    /// shown in the editor, and as the label of keys and menu items that open this page
    #[serde(default)]
    pub name: String,
    /// "#rrggbb" or "transparent" (video shows through)
    #[serde(default = "d_bg")]
    pub background: String,
    /// move on to the next page after this many seconds (0 = stay)
    #[serde(default)]
    pub seconds: u32,
    /// page numbers (1-based) the colour keys go to
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub red: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub green: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yellow: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blue: Option<usize>,
    /// draw the colour-key labels along the bottom
    #[serde(default = "d_true")]
    pub footer: bool,
    /// bottom first
    #[serde(default, rename = "layer")]
    pub layers: Vec<Layer>,

    // older format, converted into layers by `upgrade`
    #[serde(default, skip_serializing)]
    title: Option<String>,
    #[serde(default, skip_serializing)]
    text: Option<String>,
    #[serde(default, skip_serializing)]
    image: Option<String>,
    #[serde(default, skip_serializing)]
    image_x: Option<i32>,
    #[serde(default, skip_serializing)]
    image_y: Option<i32>,
    #[serde(default, skip_serializing)]
    image_w: Option<u32>,
    #[serde(default, skip_serializing)]
    image_h: Option<u32>,
    #[serde(default, skip_serializing)]
    title_colour: Option<String>,
    #[serde(default, skip_serializing)]
    text_colour: Option<String>,
}
fn d_bg() -> String { "#000040".into() }

impl Default for MhegPage {
    fn default() -> Self {
        MhegPage {
            name: "Welcome".into(),
            background: d_bg(),
            seconds: 0,
            red: None,
            green: None,
            yellow: None,
            blue: None,
            footer: true,
            layers: vec![
                Layer::Text(TextLayer { x: 60, y: 46, w: 600, h: 46, text: "Welcome".into(), colour: "#ffff00".into(), size: 36, align: "left".into(), valign: "top".into() }),
                Layer::Text(TextLayer { x: 60, y: 102, w: 600, h: 380, text: "This page is broadcast as an MHEG-5 application.".into(), ..TextLayer::default() }),
            ],
            title: None,
            text: None,
            image: None,
            image_x: None,
            image_y: None,
            image_w: None,
            image_h: None,
            title_colour: None,
            text_colour: None,
        }
    }
}

impl MhegPage {
    pub fn empty(name: &str) -> MhegPage {
        MhegPage { name: name.into(), layers: Vec::new(), ..MhegPage::default() }
    }

    fn upgrade(&mut self) {
        let title = self.title.take().unwrap_or_default();
        let text = self.text.take().unwrap_or_default();
        let image = self.image.take().filter(|s| !s.trim().is_empty());
        let (tc, bc) = (self.title_colour.take(), self.text_colour.take());
        let (ix, iy, iw, ih) = (self.image_x.take(), self.image_y.take(), self.image_w.take(), self.image_h.take());
        if title.trim().is_empty() && text.trim().is_empty() && image.is_none() {
            return;
        }
        if self.name.is_empty() {
            self.name = title.clone();
        }
        let alone = title.trim().is_empty() && text.trim().is_empty();
        let mut y = 46;
        if !title.trim().is_empty() {
            self.layers.push(Layer::Text(TextLayer {
                x: 60,
                y,
                w: 600,
                h: 46,
                text: title.clone(),
                colour: tc.unwrap_or_else(|| "#ffff00".into()),
                size: 36,
                ..TextLayer::default()
            }));
            y = 102;
        }
        if let Some(src) = image {
            let (w, h) = match (iw, ih) {
                (None, None) if alone => (720, 576),
                (None, None) if text.trim().is_empty() => (600, (576 - 40 - y - 60).max(64)),
                (None, None) => (600, 300),
                (w, h) => (w.unwrap_or(720) as i32, h.unwrap_or(576) as i32),
            };
            let x = ix.unwrap_or((720 - w) / 2);
            let py = iy.unwrap_or(if alone { (576 - h) / 2 } else { y });
            self.layers.push(Layer::Image(ImageLayer { x, y: py, w, h, source: src, refresh: 0 }));
            if iy.is_none() {
                y = py + h + 12;
            }
        }
        if !text.trim().is_empty() {
            self.layers.push(Layer::Text(TextLayer {
                x: 60,
                y,
                w: 600,
                h: (576 - 90 - y).max(28),
                text,
                colour: bc.unwrap_or_else(|| "#ffffff".into()),
                ..TextLayer::default()
            }));
        }
    }

    /// The page's video mini-view, if it has one.
    pub fn video(&self) -> Option<&VideoLayer> {
        self.layers.iter().find_map(|l| if let Layer::Video(v) = l { Some(v) } else { None })
    }
}

/// One thing drawn on a page. Layers are drawn in order, so later ones cover earlier ones.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Layer {
    Box(BoxLayer),
    Text(TextLayer),
    Image(ImageLayer),
    Menu(MenuLayer),
    News(NewsLayer),
    Video(VideoLayer),
}

/// Headlines from an RSS/Atom feed as a list: OK opens the story, Back returns.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct NewsLayer {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    #[serde(default)]
    pub feed: String,
    #[serde(default = "d_max_items")]
    pub max_items: usize,
    #[serde(default = "d_item_h")]
    pub item_height: i32,
    #[serde(default = "d_gap")]
    pub gap: i32,
    #[serde(default = "d_size")]
    pub size: u32,
    #[serde(default = "d_menu_colour")]
    pub colour: String,
    #[serde(default = "d_white")]
    pub text_colour: String,
    #[serde(default = "d_menu_highlight")]
    pub highlight: String,
    #[serde(default = "d_white")]
    pub highlight_text: String,
    #[serde(default = "d_refresh_min")]
    pub refresh_minutes: u32,
}
fn d_max_items() -> usize { 6 }

impl NewsLayer {
    pub fn height(&self) -> i32 {
        let n = self.max_items.max(1) as i32;
        n * self.item_height + (n - 1) * self.gap
    }
    pub fn item_rect(&self, i: usize) -> (i32, i32, i32, i32) {
        (self.x, self.y + i as i32 * (self.item_height + self.gap), self.w, self.item_height)
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct BoxLayer {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// "#rrggbb" or "transparent"
    #[serde(default = "d_box_fill")]
    pub fill: String,
    #[serde(default = "d_transparent")]
    pub line: String,
    #[serde(default)]
    pub line_width: u32,
}
fn d_box_fill() -> String { "#c00000".into() }
fn d_transparent() -> String { "transparent".into() }

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct TextLayer {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    #[serde(default)]
    pub text: String,
    #[serde(default = "d_white")]
    pub colour: String,
    /// font size in points: 20, 22, 24, 26, 31 or 36 (what UK/Irish TVs have)
    #[serde(default = "d_size")]
    pub size: u32,
    /// "left", "centre" or "right"
    #[serde(default = "d_left")]
    pub align: String,
    /// "top", "middle" or "bottom"
    #[serde(default = "d_top")]
    pub valign: String,
}
fn d_white() -> String { "#ffffff".into() }
fn d_size() -> u32 { 24 }
fn d_left() -> String { "left".into() }
fn d_top() -> String { "top".into() }
impl Default for TextLayer {
    fn default() -> Self {
        TextLayer { x: 60, y: 102, w: 600, h: 40, text: String::new(), colour: d_white(), size: d_size(), align: d_left(), valign: d_top() }
    }
}

/// Font sizes TVs have (ES 202 184 13.4).
pub const FONT_SIZES: [u32; 6] = [20, 22, 24, 26, 31, 36];

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ImageLayer {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// a png/jpg file, or an http(s) URL of a picture
    #[serde(default)]
    pub source: String,
    /// fetch it again every this many seconds and update it on air (0 = never)
    #[serde(default)]
    pub refresh: u32,
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MenuLayer {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    #[serde(default = "d_item_h")]
    pub item_height: i32,
    #[serde(default = "d_gap")]
    pub gap: i32,
    #[serde(default = "d_size")]
    pub size: u32,
    #[serde(default = "d_menu_colour")]
    pub colour: String,
    #[serde(default = "d_white")]
    pub text_colour: String,
    #[serde(default = "d_menu_highlight")]
    pub highlight: String,
    #[serde(default = "d_white")]
    pub highlight_text: String,
    #[serde(default, rename = "item")]
    pub items: Vec<MenuItem>,
}
fn d_item_h() -> i32 { 40 }
fn d_gap() -> i32 { 4 }
fn d_menu_colour() -> String { "#303030".into() }
fn d_menu_highlight() -> String { "#c00000".into() }

impl MenuLayer {
    pub fn height(&self) -> i32 {
        let n = self.items.len().max(1) as i32;
        n * self.item_height + (n - 1) * self.gap
    }
    /// Box of item `i` (0-based).
    pub fn item_rect(&self, i: usize) -> (i32, i32, i32, i32) {
        (self.x, self.y + i as i32 * (self.item_height + self.gap), self.w, self.item_height)
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MenuItem {
    #[serde(default)]
    pub label: String,
    /// page (1-based) OK opens
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<usize>,
}

/// The channel's own video, shrunk to a quarter-screen window. Every MHEG TV can do this
/// size; the edges are masked to hide the picture's overscan (ES 202 184 14.4.4.3).
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct VideoLayer {
    pub x: i32,
    pub y: i32,
}
pub const VIDEO_W: i32 = 344;
pub const VIDEO_H: i32 = 284;

impl Layer {
    pub fn kind(&self) -> &'static str {
        match self {
            Layer::Box(_) => "Box",
            Layer::Text(_) => "Text",
            Layer::Image(_) => "Picture",
            Layer::Menu(_) => "Menu",
            Layer::News(_) => "News",
            Layer::Video(_) => "Channel video",
        }
    }
    /// x, y, w, h on the 720x576 screen
    pub fn rect(&self) -> (i32, i32, i32, i32) {
        match self {
            Layer::Box(l) => (l.x, l.y, l.w, l.h),
            Layer::Text(l) => (l.x, l.y, l.w, l.h),
            Layer::Image(l) => (l.x, l.y, l.w, l.h),
            Layer::Menu(l) => (l.x, l.y, l.w, l.height()),
            Layer::News(l) => (l.x, l.y, l.w, l.height()),
            Layer::Video(l) => (l.x, l.y, VIDEO_W, VIDEO_H),
        }
    }
    pub fn set_pos(&mut self, x: i32, y: i32) {
        match self {
            Layer::Box(l) => (l.x, l.y) = (x, y),
            Layer::Text(l) => (l.x, l.y) = (x, y),
            Layer::Image(l) => (l.x, l.y) = (x, y),
            Layer::Menu(l) => (l.x, l.y) = (x, y),
            Layer::News(l) => (l.x, l.y) = (x, y),
            Layer::Video(l) => (l.x, l.y) = (x & !1, y & !1),
        }
    }
    /// Resizes (the video window has a fixed size; a menu spreads the height over its items).
    pub fn set_size(&mut self, w: i32, h: i32) {
        let (w, h) = (w.max(4), h.max(4));
        match self {
            Layer::Box(l) => (l.w, l.h) = (w, h),
            Layer::Text(l) => (l.w, l.h) = (w, h),
            Layer::Image(l) => (l.w, l.h) = (w, h),
            Layer::Menu(l) => {
                l.w = w;
                let n = l.items.len().max(1) as i32;
                l.item_height = ((h - (n - 1) * l.gap) / n).max(16);
            }
            Layer::News(l) => {
                l.w = w;
                let n = l.max_items.max(1) as i32;
                l.item_height = ((h - (n - 1) * l.gap) / n).max(16);
            }
            Layer::Video(_) => {}
        }
    }
    /// One-line description for the layer list.
    pub fn summary(&self) -> String {
        let s = match self {
            Layer::Text(l) => l.text.lines().next().unwrap_or("").to_string(),
            Layer::Image(l) => Path::new(&l.source).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_else(|| l.source.clone()),
            Layer::Menu(l) => format!("{} items", l.items.len()),
            Layer::News(l) => l.feed.trim_start_matches("https://").trim_start_matches("http://").to_string(),
            _ => String::new(),
        };
        let s: String = s.chars().take(24).collect();
        if s.is_empty() { self.kind().to_string() } else { format!("{}: {s}", self.kind()) }
    }
}

// ---------------------------------------------------------------- BER encoding

#[derive(Clone)]
enum Ber {
    /// context-specific tag, constructed, with children
    Ctx(u32, Vec<Ber>),
    /// context-specific tag, primitive (IMPLICIT tagged INTEGER/BOOLEAN/OCTET STRING/ENUMERATED)
    CtxPrim(u32, Vec<u8>),
    Int(i64),
    Octets(Vec<u8>),
    Enum(i64),
    Null,
    Bool(bool),
    Seq(Vec<Ber>),
}

fn int_bytes(v: i64) -> Vec<u8> {
    let b = v.to_be_bytes();
    let mut i = 0;
    while i < 7 && ((b[i] == 0 && b[i + 1] & 0x80 == 0) || (b[i] == 0xff && b[i + 1] & 0x80 != 0)) {
        i += 1;
    }
    b[i..].to_vec()
}

fn push_tag(out: &mut Vec<u8>, class_cons: u8, num: u32) {
    if num < 31 {
        out.push(class_cons | num as u8);
    } else {
        out.push(class_cons | 0x1f);
        let mut parts = Vec::new();
        let mut n = num;
        parts.push((n & 0x7f) as u8);
        n >>= 7;
        while n > 0 {
            parts.push(0x80 | (n & 0x7f) as u8);
            n >>= 7;
        }
        parts.reverse();
        out.extend(parts);
    }
}

fn push_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let b = (len as u32).to_be_bytes();
        let skip = b.iter().take_while(|x| **x == 0).count();
        out.push(0x80 | (4 - skip) as u8);
        out.extend_from_slice(&b[skip..]);
    }
}

impl Ber {
    fn encode(&self, out: &mut Vec<u8>) {
        let (cc, num, body): (u8, u32, Vec<u8>) = match self {
            Ber::Ctx(n, kids) => {
                let mut b = Vec::new();
                for k in kids {
                    k.encode(&mut b);
                }
                (0xa0, *n, b)
            }
            Ber::CtxPrim(n, v) => (0x80, *n, v.clone()),
            Ber::Int(v) => (0x00, 2, int_bytes(*v)),
            Ber::Octets(v) => (0x00, 4, v.clone()),
            Ber::Enum(v) => (0x00, 10, int_bytes(*v)),
            Ber::Null => (0x00, 5, vec![]),
            Ber::Bool(b) => (0x00, 1, vec![if *b { 0xff } else { 0 }]),
            Ber::Seq(kids) => {
                let mut b = Vec::new();
                for k in kids {
                    k.encode(&mut b);
                }
                (0x20, 16, b)
            }
        };
        push_tag(out, cc, num);
        push_len(out, body.len());
        out.extend(body);
    }
    fn bytes(&self) -> Vec<u8> {
        let mut v = Vec::new();
        self.encode(&mut v);
        v
    }
}

fn ctx_int(tag: u32, v: i64) -> Ber {
    Ber::CtxPrim(tag, int_bytes(v))
}
fn ctx_bool(tag: u32, v: bool) -> Ber {
    Ber::CtxPrim(tag, vec![if v { 0xff } else { 0 }])
}
fn ctx_octets(tag: u32, v: &[u8]) -> Ber {
    Ber::CtxPrim(tag, v.to_vec())
}
/// external object reference ("~/p1", 0)
fn ext_ref(group: &str, n: i64) -> Ber {
    Ber::Seq(vec![Ber::Octets(group.as_bytes().to_vec()), Ber::Int(n)])
}
/// Colour attribute: [tag] EXPLICIT CHOICE { absolute-colour OCTET STRING }
fn colour(tag: u32, rgbt: [u8; 4]) -> Ber {
    Ber::Ctx(tag, vec![Ber::Octets(rgbt.to_vec())])
}

const TAG_APPLICATION: u32 = 0;
const TAG_SCENE: u32 = 1;
const TAG_ON_START_UP: u32 = 5;
const TAG_ITEMS: u32 = 8;
const TAG_LINK: u32 = 20;
const TAG_BITMAP: u32 = 22;
const TAG_RECTANGLE: u32 = 25;
const TAG_TEXT: u32 = 29;
const TAG_DEFAULT_ATTRIBUTES: u32 = 37;
const TAG_BACKGROUND_COLOUR: u32 = 39;
const TAG_TEXT_CHOOK: u32 = 40;
const TAG_TEXT_COLOUR: u32 = 41;
const TAG_FONT: u32 = 42;
const TAG_FONT_ATTRIBUTES: u32 = 43;
const TAG_BITMAP_CHOOK: u32 = 46;
const TAG_INPUT_EVENT_REG: u32 = 51;
const TAG_SCENE_CS: u32 = 52;
const TAG_ASPECT_RATIO: u32 = 53;
const TAG_CHOOK: u32 = 57;
const TAG_ORIG_CONTENT: u32 = 58;
const TAG_LINK_CONDITION: u32 = 62;
const TAG_LINK_EFFECT: u32 = 63;
const TAG_ORIG_BOX_SIZE: u32 = 76;
const TAG_ORIG_POSITION: u32 = 77;
const TAG_ORIG_LINE_WIDTH: u32 = 82;
const TAG_ORIG_LINE_COLOUR: u32 = 84;
const TAG_ORIG_FILL_COLOUR: u32 = 85;
const TAG_H_JUSTIFICATION: u32 = 87;
const TAG_V_JUSTIFICATION: u32 = 88;
const TAG_TEXT_WRAPPING: u32 = 91;
const TAG_STREAM: u32 = 21;
const TAG_SHARED: u32 = 59;
const TAG_STREAM_CHOOK: u32 = 45;
const TAG_MULTIPLEX: u32 = 92;
const TAG_AUDIO: u32 = 95;
const TAG_VIDEO: u32 = 96;
const TAG_COMPONENT_TAG: u32 = 98;
const TAG_TOKEN_GROUP: u32 = 33;
const TAG_INTEGER_VARIABLE: u32 = 16;
const TAG_ORIGINAL_VALUE: u32 = 67;
const TAG_ADD: u32 = 116;
const TAG_TEST_VARIABLE: u32 = 219;
const TAG_NEW_GENERIC_INTEGER: u32 = 226;
const TAG_INDIRECT_REFERENCE: u32 = 236;
const TAG_MOVEMENT_TABLE: u32 = 70;
const TAG_TOKEN_GROUP_ITEMS: u32 = 71;
const TAG_CONTENT_REFERENCE: u32 = 69;
const TAG_CALL_ACTION_SLOT: u32 = 121;
const TAG_MOVE: u32 = 169;
const TAG_SCALE_VIDEO: u32 = 180;
const TAG_SET_BOX_SIZE: u32 = 186;
const TAG_SET_DATA: u32 = 193;
const TAG_SET_FILL_COLOUR: u32 = 195;
const TAG_SET_POSITION: u32 = 207;
const TAG_NEW_ABSOLUTE_COLOUR: u32 = 231;
const TAG_NEW_CONTENT_SIZE: u32 = 234;
const TAG_SET_TEXT_COLOUR: u32 = 240;
const TAG_SET_VIDEO_DECODE_OFFSET: u32 = 242;
const TAG_SET_TIMER: u32 = 210;
const TAG_TRANSITION_TO: u32 = 222;

const EVENT_IS_RUNNING: i64 = 4;
const EVENT_USER_INPUT: i64 = 6;
const EVENT_TIMER_FIRED: i64 = 8;
const EVENT_TOKEN_MOVED_FROM: i64 = 11;
const EVENT_TOKEN_MOVED_TO: i64 = 12;
const EVENT_TEST: i64 = 23;

pub const KEY_UP: i64 = 1;
pub const KEY_DOWN: i64 = 2;
pub const KEY_LEFT: i64 = 3;
pub const KEY_SELECT: i64 = 15;

pub const KEY_RED: i64 = 100;
pub const KEY_GREEN: i64 = 101;
pub const KEY_YELLOW: i64 = 102;
pub const KEY_BLUE: i64 = 103;
pub const KEY_TEXT: i64 = 104;
pub const KEY_CANCEL: i64 = 16;

fn transition_to(group: &str) -> Ber {
    Ber::Ctx(TAG_TRANSITION_TO, vec![ext_ref(group, 0), Ber::Null])
}

fn set_timer(id: i64, ms: i64) -> Ber {
    Ber::Ctx(TAG_SET_TIMER, vec![Ber::Int(0), Ber::Int(id), Ber::Seq(vec![Ber::Int(ms)])])
}

fn link(id: i64, event: i64, data: Option<i64>, effect: Vec<Ber>) -> Ber {
    link_from(id, 0, event, data, effect)
}

/// A link that fires on an event from object `source` (0 = the scene itself).
fn link_from(id: i64, source: i64, event: i64, data: Option<i64>, effect: Vec<Ber>) -> Ber {
    let mut cond = vec![Ber::Int(source), Ber::Enum(event)];
    if let Some(d) = data {
        cond.push(Ber::Int(d));
    }
    Ber::Ctx(TAG_LINK, vec![Ber::Int(id), Ber::Ctx(TAG_LINK_CONDITION, cond), Ber::Ctx(TAG_LINK_EFFECT, effect)])
}

/// A filled box; `line` is an optional (colour, width) outline.
fn rectangle(id: i64, x: i64, y: i64, w: i64, h: i64, fill: [u8; 4], line: Option<([u8; 4], i64)>) -> Ber {
    let (lc, lw) = line.unwrap_or((fill, 0));
    Ber::Ctx(
        TAG_RECTANGLE,
        vec![
            Ber::Int(id),
            Ber::Ctx(TAG_ORIG_BOX_SIZE, vec![Ber::Int(w), Ber::Int(h)]),
            Ber::Ctx(TAG_ORIG_POSITION, vec![Ber::Int(x), Ber::Int(y)]),
            ctx_int(TAG_ORIG_LINE_WIDTH, lw),
            colour(TAG_ORIG_LINE_COLOUR, lc),
            colour(TAG_ORIG_FILL_COLOUR, fill),
        ],
    )
}

struct TextStyle {
    font: String,
    colour: [u8; 4],
    /// justification: 1 start, 2 end, 3 centre
    h: u8,
    v: u8,
}

fn text(id: i64, x: i64, y: i64, w: i64, h: i64, content: &str, st: &TextStyle) -> Ber {
    // MHEG text: UTF-8, carriage return for a new line
    let body: Vec<u8> = content.replace("\r\n", "\r").replace('\n', "\r").into_bytes();
    let mut v = vec![
        Ber::Int(id),
        Ber::Ctx(TAG_ORIG_CONTENT, vec![Ber::Octets(body)]),
        Ber::Ctx(TAG_ORIG_BOX_SIZE, vec![Ber::Int(w), Ber::Int(h)]),
        Ber::Ctx(TAG_ORIG_POSITION, vec![Ber::Int(x), Ber::Int(y)]),
        ctx_octets(TAG_FONT_ATTRIBUTES, st.font.as_bytes()),
        colour(TAG_TEXT_COLOUR, st.colour),
    ];
    if st.h != 1 {
        v.push(Ber::CtxPrim(TAG_H_JUSTIFICATION, vec![st.h]));
    }
    if st.v != 1 {
        v.push(Ber::CtxPrim(TAG_V_JUSTIFICATION, vec![st.v]));
    }
    v.push(ctx_bool(TAG_TEXT_WRAPPING, true));
    Ber::Ctx(TAG_TEXT, v)
}

/// One line of text whose content is a carousel file (so it can change while showing).
fn text_ref(id: i64, x: i64, y: i64, w: i64, h: i64, path: &str, st: &TextStyle) -> Ber {
    let mut v = vec![
        Ber::Int(id),
        Ber::Ctx(TAG_ORIG_CONTENT, vec![Ber::Seq(vec![Ber::Octets(path.as_bytes().to_vec())])]),
        Ber::Ctx(TAG_ORIG_BOX_SIZE, vec![Ber::Int(w), Ber::Int(h)]),
        Ber::Ctx(TAG_ORIG_POSITION, vec![Ber::Int(x), Ber::Int(y)]),
        ctx_octets(TAG_FONT_ATTRIBUTES, st.font.as_bytes()),
        colour(TAG_TEXT_COLOUR, st.colour),
    ];
    if st.h != 1 {
        v.push(Ber::CtxPrim(TAG_H_JUSTIFICATION, vec![st.h]));
    }
    if st.v != 1 {
        v.push(Ber::CtxPrim(TAG_V_JUSTIFICATION, vec![st.v]));
    }
    Ber::Ctx(TAG_TEXT, v)
}

fn bitmap(id: i64, x: i64, y: i64, w: i64, h: i64, path: &str) -> Ber {
    Ber::Ctx(
        TAG_BITMAP,
        vec![
            Ber::Int(id),
            ctx_int(TAG_CHOOK, 4), // PNG
            Ber::Ctx(TAG_ORIG_CONTENT, vec![Ber::Seq(vec![Ber::Octets(path.as_bytes().to_vec())])]),
            Ber::Ctx(TAG_ORIG_BOX_SIZE, vec![Ber::Int(w), Ber::Int(h)]),
            Ber::Ctx(TAG_ORIG_POSITION, vec![Ber::Int(x), Ber::Int(y)]),
        ],
    )
}

/// A Stream object that keeps the channel's own video and audio playing. An MHEG app
/// with no active Stream object makes the TV stop the decoders (ES 202 184 14.2.3).
/// It sits in the Application, so it keeps running across scene changes.
fn current_service(id: i64, video: bool) -> Ber {
    let mut mux = vec![Ber::Ctx(TAG_AUDIO, vec![Ber::Int(id + 1), ctx_int(TAG_COMPONENT_TAG, -1)])];
    if video {
        mux.push(Ber::Ctx(
            TAG_VIDEO,
            vec![
                Ber::Int(id + 2),
                Ber::Ctx(TAG_ORIG_BOX_SIZE, vec![Ber::Int(720), Ber::Int(576)]),
                ctx_int(TAG_COMPONENT_TAG, -1),
            ],
        ));
    }
    Ber::Ctx(
        TAG_STREAM,
        vec![
            Ber::Int(id),
            ctx_int(TAG_CHOOK, 10),
            Ber::Ctx(TAG_ORIG_CONTENT, vec![Ber::Seq(vec![Ber::Octets(b"rec://svc/cur".to_vec())])]),
            ctx_bool(TAG_SHARED, true),
            Ber::Ctx(TAG_MULTIPLEX, mux),
        ],
    )
}

/// `register`: 3 = colour keys, Text and Cancel; 4 = also arrows, numbers and OK.
fn scene(group: &str, on_start: Vec<Ber>, items: Vec<Ber>, register: i64) -> Ber {
    let mut v = vec![ext_ref(group, 0)];
    if !on_start.is_empty() {
        v.push(Ber::Ctx(TAG_ON_START_UP, on_start));
    }
    v.push(Ber::Ctx(TAG_ITEMS, items));
    v.push(ctx_int(TAG_INPUT_EVENT_REG, register));
    v.push(Ber::Ctx(TAG_SCENE_CS, vec![Ber::Int(720), Ber::Int(576)]));
    v.push(Ber::Ctx(TAG_ASPECT_RATIO, vec![Ber::Int(16), Ber::Int(9)]));
    Ber::Ctx(TAG_SCENE, v)
}

pub fn parse_colour(s: &str) -> Result<[u8; 4]> {
    let t = s.trim().trim_start_matches('#');
    if t.eq_ignore_ascii_case("transparent") || t.is_empty() {
        return Ok([0, 0, 0, 0xff]);
    }
    if t.len() != 6 {
        bail!("colour '{s}' should look like #1a2b3c or 'transparent'");
    }
    let v = u32::from_str_radix(t, 16).with_context(|| format!("colour '{s}'"))?;
    Ok([(v >> 16) as u8, (v >> 8) as u8, v as u8, 0])
}

/// (width, height) from a PNG header.
fn png_size(d: &[u8]) -> Option<(u32, u32)> {
    if d.len() < 24 || &d[..8] != b"\x89PNG\r\n\x1a\n" || &d[12..16] != b"IHDR" {
        return None;
    }
    Some((u32::from_be_bytes(d[16..20].try_into().ok()?), u32::from_be_bytes(d[20..24].try_into().ok()?)))
}

// ---------------------------------------------------------------- pictures

pub fn is_url(s: &str) -> bool {
    let s = s.trim().to_ascii_lowercase();
    s.starts_with("http://") || s.starts_with("https://")
}

/// Resolves a picture source: URLs as they are, relative paths against the config's folder.
pub fn picture_input(source: &str, base: Option<&Path>) -> String {
    let s = source.trim();
    if is_url(s) {
        return s.to_string();
    }
    match base {
        Some(b) if Path::new(s).is_relative() => b.join(s).to_string_lossy().to_string(),
        _ => s.to_string(),
    }
}

fn run_ffmpeg_png(ffmpeg: &str, args: &[String]) -> Result<Vec<u8>> {
    let o = super::no_window(&mut std::process::Command::new(ffmpeg))
        .args(args)
        // the Windows GUI build has no console, so stdio cannot be inherited
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .context("running ffmpeg for an MHEG picture")?;
    if !o.status.success() || png_size(&o.stdout).is_none() {
        let err = String::from_utf8_lossy(&o.stderr);
        bail!("{}", err.trim().lines().last().unwrap_or("ffmpeg failed"));
    }
    Ok(o.stdout)
}

/// Fetches a picture (file or URL) as a w x h PNG: scaled to fit, keeping its shape, with
/// transparent space around it.
pub fn fetch_picture(source: &str, base: Option<&Path>, w: u32, h: u32, ffmpeg: &str) -> Result<Vec<u8>> {
    let input = picture_input(source, base);
    let mut args: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
    if is_url(&input) {
        args.extend(["-rw_timeout".into(), "10000000".into()]);
    }
    args.extend(["-i".into(), input]);
    args.extend([
        "-frames:v".into(),
        "1".into(),
        "-vf".into(),
        format!("scale={w}:{h}:force_original_aspect_ratio=decrease,format=rgba,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black@0"),
        "-f".into(),
        "image2pipe".into(),
        "-c:v".into(),
        "png".into(),
        "-".into(),
    ]);
    run_ffmpeg_png(ffmpeg, &args)
}

/// A fully transparent w x h PNG (stands in for a picture that could not be fetched).
pub fn blank_picture(w: u32, h: u32, ffmpeg: &str) -> Result<Vec<u8>> {
    let args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"]
        .iter()
        .map(|s| s.to_string())
        .chain([format!("color=c=black@0:s={w}x{h},format=rgba"), "-frames:v".into(), "1".into(), "-f".into(), "image2pipe".into(), "-c:v".into(), "png".into(), "-".into()])
        .collect();
    run_ffmpeg_png(ffmpeg, &args)
}

/// A picture that is fetched again while the app runs.
#[derive(Clone, Debug, PartialEq)]
pub struct LivePicture {
    /// carousel file name
    pub file: String,
    pub source: String,
    pub w: u32,
    pub h: u32,
    pub refresh: u32,
}

/// The built app: carousel files, and the pictures to keep fetching.
pub struct Built {
    pub files: Vec<super::carousel::File>,
    pub live: Vec<LivePicture>,
    /// problems that did not stop the build (e.g. a picture that could not be fetched)
    pub warnings: Vec<String>,
    /// news feeds the app uses, with how often (minutes) to fetch them
    pub feeds: Vec<(String, u32)>,
}

// ---------------------------------------------------------------- scenes

/// The channel's video object, which lives in the Application (see `current_service`).
fn video_ref() -> Ber {
    ext_ref("~/a", 4)
}

fn action3(tag: u32, target: Ber, a: i64, b: i64) -> Ber {
    Ber::Ctx(tag, vec![target, Ber::Int(a), Ber::Int(b)])
}

/// Actions that show the channel's video as a quarter-screen window at (x, y), masked to
/// 344x284 to hide the overscan edges (ES 202 184 11.12.10.2, example 1).
fn video_window(x: i64, y: i64) -> Vec<Ber> {
    vec![
        action3(TAG_SET_BOX_SIZE, video_ref(), 0, 0),
        action3(TAG_SCALE_VIDEO, video_ref(), 360, 288),
        action3(TAG_SET_VIDEO_DECODE_OFFSET, video_ref(), -8, -2),
        action3(TAG_SET_POSITION, video_ref(), x, y),
        action3(TAG_SET_BOX_SIZE, video_ref(), VIDEO_W as i64, VIDEO_H as i64),
    ]
}

/// Actions that put the channel's video back to full screen.
fn video_full() -> Vec<Ber> {
    vec![
        action3(TAG_SCALE_VIDEO, video_ref(), 720, 576),
        action3(TAG_SET_VIDEO_DECODE_OFFSET, video_ref(), 0, 0),
        action3(TAG_SET_POSITION, video_ref(), 0, 0),
        action3(TAG_SET_BOX_SIZE, video_ref(), 720, 576),
    ]
}

fn set_fill_colour(target: i64, c: [u8; 4]) -> Ber {
    Ber::Ctx(TAG_SET_FILL_COLOUR, vec![Ber::Int(target), Ber::Ctx(TAG_NEW_ABSOLUTE_COLOUR, vec![Ber::Octets(c.to_vec())])])
}

fn set_text_colour(target: i64, c: [u8; 4]) -> Ber {
    Ber::Ctx(TAG_SET_TEXT_COLOUR, vec![Ber::Int(target), Ber::Ctx(TAG_NEW_ABSOLUTE_COLOUR, vec![Ber::Octets(c.to_vec())])])
}

/// Re-reads a bitmap's or text's file from the carousel (the TV checks the module version
/// first).
fn reload(target: i64, path: &str) -> Ber {
    Ber::Ctx(
        TAG_SET_DATA,
        vec![Ber::Int(target), Ber::Seq(vec![Ber::CtxPrim(TAG_CONTENT_REFERENCE, path.as_bytes().to_vec()), Ber::Ctx(TAG_NEW_CONTENT_SIZE, vec![Ber::Null])])],
    )
}

fn font_attributes(size: u32) -> String {
    let size = FONT_SIZES.iter().copied().min_by_key(|s| s.abs_diff(size)).unwrap_or(24);
    format!("plain.{size}.{}.0", (size * 7 + 3) / 6)
}

fn justification(s: &str, vertical: bool) -> u8 {
    match (s, vertical) {
        ("centre" | "center", false) | ("middle" | "centre" | "center", true) => 3,
        ("right", false) | ("bottom", true) => 2,
        _ => 1,
    }
}

/// Fetched pictures, kept between builds so a rebuild (for news or a live picture) only
/// fetches what changed. Keys are (resolved source, width, height).
pub struct PictureCache {
    ffmpeg: String,
    map: std::collections::HashMap<(String, u32, u32), Vec<u8>>,
}

impl PictureCache {
    pub fn new(ffmpeg: &str) -> Self {
        PictureCache { ffmpeg: ffmpeg.to_string(), map: Default::default() }
    }
    /// The picture, fetched the first time. If it cannot be fetched a transparent one is
    /// used (and kept) and the error returned for the log.
    fn get(&mut self, input: &str, w: u32, h: u32) -> (Vec<u8>, Option<String>) {
        let key = (input.to_string(), w, h);
        if let Some(d) = self.map.get(&key) {
            return (d.clone(), None);
        }
        let (d, err) = match fetch_picture(input, None, w, h, &self.ffmpeg) {
            Ok(d) => (d, None),
            Err(e) => (blank_picture(w, h, &self.ffmpeg).unwrap_or_default(), Some(format!("{e:#}"))),
        };
        self.map.insert(key, d.clone());
        (d, err)
    }
    /// Fetches again; true if the picture changed.
    pub fn refresh(&mut self, input: &str, w: u32, h: u32) -> Result<bool> {
        let d = fetch_picture(input, None, w, h, &self.ffmpeg)?;
        let key = (input.to_string(), w, h);
        let changed = self.map.get(&key) != Some(&d);
        self.map.insert(key, d);
        Ok(changed)
    }
}

/// News items per feed URL.
pub type NewsData = std::collections::HashMap<String, Vec<super::news::NewsItem>>;

/// The feeds an app uses, with how often (minutes) to fetch each.
pub fn feeds(app: &MhegApp) -> Vec<(String, u32)> {
    let mut v: Vec<(String, u32)> = Vec::new();
    let mut add = |url: &str, mins: u32| {
        let url = url.trim();
        if url.is_empty() {
            return;
        }
        match v.iter_mut().find(|f| f.0 == url) {
            Some(f) => f.1 = f.1.min(mins.max(1)),
            None => v.push((url.to_string(), mins.max(1))),
        }
    };
    for p in &app.pages {
        for l in &p.layers {
            if let Layer::News(n) = l {
                add(&n.feed, n.refresh_minutes);
            }
        }
    }
    if let Some(t) = &app.ticker {
        add(&t.feed, t.refresh_minutes);
    }
    v
}

// ---------------------------------------------------------------- ticker text

/// Rough width in pixels of `s` in the TV font at `size` points (Tiresias-like proportions).
pub fn text_width(s: &str, size: u32) -> f32 {
    let em = size as f32;
    s.chars()
        .map(|c| {
            em * match c {
                'i' | 'l' | 'j' | 'I' | '.' | ',' | ':' | ';' | '\'' | '!' | '|' => 0.27,
                ' ' => 0.3,
                'f' | 't' | 'r' => 0.38,
                'm' | 'w' => 0.82,
                'M' | 'W' | '@' => 0.9,
                'A'..='Z' => 0.66,
                '0'..='9' => 0.56,
                _ => 0.53,
            }
        })
        .sum()
}

/// Number of ticker text files (the ticker cycles through them).
pub const TICKER_FILES: usize = 8;
/// Width of one scrolling ticker chunk, in pixels.
const TICKER_CHUNK: i64 = 1440;
pub const TICKER_SEP: &str = "  |  ";

/// The ticker's text files: one headline each (rotate), or for scrolling, chunk i holds
/// group i padded to exactly one chunk width followed by group i+1, so jumping back one
/// chunk width while switching to the next file is seamless.
pub fn ticker_files(t: &Ticker, items: Option<&Vec<super::news::NewsItem>>) -> Vec<String> {
    let heads: Vec<String> = match items {
        Some(v) if !v.is_empty() => v.iter().map(|i| if i.title.is_empty() { i.text.clone() } else { i.title.clone() }).collect(),
        _ => vec!["Loading news...".to_string()],
    };
    if t.mode != "scroll" {
        return (0..TICKER_FILES).map(|i| heads[i % heads.len()].clone()).collect();
    }
    let max = TICKER_CHUNK as f32 - text_width(TICKER_SEP, t.size);
    // groups of whole headlines that fit in one chunk
    let mut groups: Vec<String> = Vec::new();
    let mut k = 0;
    while groups.len() < TICKER_FILES {
        let mut g = String::new();
        loop {
            let mut h = heads[k % heads.len()].clone();
            if text_width(&h, t.size) > max {
                while text_width(&format!("{h}..."), t.size) > max && h.pop().is_some() {}
                h.push_str("...");
            }
            let next = if g.is_empty() { h.clone() } else { format!("{g}{TICKER_SEP}{h}") };
            if !g.is_empty() && text_width(&format!("{next}{TICKER_SEP}"), t.size) > TICKER_CHUNK as f32 {
                break;
            }
            g = next;
            k += 1;
            if heads.len() == 1 || text_width(&g, t.size) > max {
                break;
            }
        }
        g.push_str(TICKER_SEP);
        while text_width(&g, t.size) + text_width(" ", t.size) / 2.0 < TICKER_CHUNK as f32 {
            g.push(' ');
        }
        groups.push(g);
    }
    (0..TICKER_FILES).map(|i| format!("{}{}", groups[i], groups[(i + 1) % TICKER_FILES])).collect()
}

// ---------------------------------------------------------------- scene building

struct SceneB {
    items: Vec<Ber>,
    on_start: Vec<Ber>,
    id: i64,
    register: i64,
    /// a menu already has the arrow keys
    keys_taken: bool,
}

impl SceneB {
    fn new() -> Self {
        SceneB { items: Vec::new(), on_start: Vec::new(), id: 0, register: 3, keys_taken: false }
    }
    fn id(&mut self) -> i64 {
        self.id += 1;
        self.id
    }
    fn link(&mut self, event: i64, data: Option<i64>, effect: Vec<Ber>) {
        let id = self.id();
        self.items.push(link(id, event, data, effect));
    }
    fn link_from(&mut self, source: i64, event: i64, data: Option<i64>, effect: Vec<Ber>) {
        let id = self.id();
        self.items.push(link_from(id, source, event, data, effect));
    }
    fn finish(self, group: &str) -> Vec<u8> {
        scene(group, self.on_start, self.items, self.register).bytes()
    }

    /// A highlighted list: Up/Down move the highlight, OK runs the item's actions. Only
    /// the first list on a scene gets the keys; later ones are drawn without them.
    #[allow(clippy::too_many_arguments)]
    fn menu(&mut self, rects: &[(i32, i32, i32, i32)], labels: &[String], actions: Vec<Option<Vec<Ber>>>, colours: [[u8; 4]; 4], font: &str) {
        let [c, tc, hc, htc] = colours;
        let first_keys = !self.keys_taken;
        let mut ids = Vec::new();
        for (j, (x, y, w, h)) in rects.iter().enumerate() {
            let on = j == 0 && first_keys;
            let r = self.id();
            self.items.push(rectangle(r, *x as i64, *y as i64, *w as i64, *h as i64, if on { hc } else { c }, None));
            let t = self.id();
            let st = TextStyle { font: font.to_string(), colour: if on { htc } else { tc }, h: 1, v: 3 };
            self.items.push(text(t, *x as i64 + 12, *y as i64, (*w - 24).max(8) as i64, *h as i64, &labels[j], &st));
            ids.push((r, t));
        }
        if !first_keys || ids.is_empty() {
            return;
        }
        self.keys_taken = true;
        self.register = 4;
        // a TokenGroup moves the highlight: Up/Down move the token, OK runs the item's
        // action slot, and the moved-from/to events recolour the items
        let m = ids.len() as i64;
        let up: Vec<Ber> = (1..=m).map(|j| Ber::Int(if j == 1 { m } else { j - 1 })).collect();
        let down: Vec<Ber> = (1..=m).map(|j| Ber::Int(if j == m { 1 } else { j + 1 })).collect();
        let tg = self.id();
        let tg_items: Vec<Ber> = ids
            .iter()
            .zip(actions)
            .map(|((r, _), a)| {
                let slot = match a {
                    Some(a) => Ber::Seq(a),
                    None => Ber::Null,
                };
                Ber::Seq(vec![Ber::Int(*r), Ber::Seq(vec![slot])])
            })
            .collect();
        self.items.push(Ber::Ctx(TAG_TOKEN_GROUP, vec![Ber::Int(tg), Ber::Ctx(TAG_MOVEMENT_TABLE, vec![Ber::Seq(up), Ber::Seq(down)]), Ber::Ctx(TAG_TOKEN_GROUP_ITEMS, tg_items)]));
        self.link(EVENT_USER_INPUT, Some(KEY_UP), vec![Ber::Ctx(TAG_MOVE, vec![Ber::Int(tg), Ber::Int(1)])]);
        self.link(EVENT_USER_INPUT, Some(KEY_DOWN), vec![Ber::Ctx(TAG_MOVE, vec![Ber::Int(tg), Ber::Int(2)])]);
        self.link(EVENT_USER_INPUT, Some(KEY_SELECT), vec![Ber::Ctx(TAG_CALL_ACTION_SLOT, vec![Ber::Int(tg), Ber::Int(1)])]);
        for (j, (r, t)) in ids.iter().enumerate() {
            let j = j as i64 + 1;
            self.link_from(tg, EVENT_TOKEN_MOVED_FROM, Some(j), vec![set_fill_colour(*r, c), set_text_colour(*t, tc)]);
            self.link_from(tg, EVENT_TOKEN_MOVED_TO, Some(j), vec![set_fill_colour(*r, hc), set_text_colour(*t, htc)]);
        }
    }

    /// The news ticker along the bottom: a bar, the text (loaded from the ticker files so
    /// it updates without reloading the scene), and a label on top.
    fn ticker(&mut self, t: &Ticker) -> Result<()> {
        let (y, h) = (t.y as i64, t.h.max(16) as i64);
        let bar = parse_colour(&t.colour)?;
        self.items.push(rectangle(self.id + 1, 0, y, 720, h, bar, None));
        self.id += 1;
        let label_w = if t.label.trim().is_empty() { 0 } else { (text_width(&t.label, t.size) as i64 + 32).max(60) };
        let scroll = t.mode == "scroll";
        let st = TextStyle { font: font_attributes(t.size), colour: parse_colour(&t.colour_text)?, h: 1, v: 3 };
        let tx = self.id();
        let (x0, w) = if scroll { (720, TICKER_CHUNK * 2) } else { (label_w + 16, 720 - label_w - 16 - 40) };
        self.items.push(text_ref(tx, x0, y, w, h, "~/tk1", &st));
        if label_w > 0 {
            let lr = self.id();
            self.items.push(rectangle(lr, 0, y, label_w, h, parse_colour(&t.label_colour)?, None));
            let lt = self.id();
            let lst = TextStyle { font: font_attributes(t.size), colour: parse_colour(&t.label_text_colour)?, h: 3, v: 3 };
            self.items.push(text(lt, 0, y, label_w, h, &t.label, &lst));
        }
        // a TokenGroup steps through the ticker files: moving the token loads the next one
        let n = TICKER_FILES as i64;
        let mut marks = Vec::new();
        for _ in 0..n {
            let r = self.id();
            self.items.push(rectangle(r, 0, 0, 1, 1, [0, 0, 0, 0xff], None));
            marks.push(r);
        }
        let tg = self.id();
        let next: Vec<Ber> = (1..=n).map(|j| Ber::Int(j % n + 1)).collect();
        let tg_items: Vec<Ber> = marks.iter().map(|r| Ber::Seq(vec![Ber::Int(*r)])).collect();
        self.items.push(Ber::Ctx(TAG_TOKEN_GROUP, vec![Ber::Int(tg), Ber::Ctx(TAG_MOVEMENT_TABLE, vec![Ber::Seq(next)]), Ber::Ctx(TAG_TOKEN_GROUP_ITEMS, tg_items)]));
        for j in 1..=n {
            self.link_from(tg, EVENT_TOKEN_MOVED_TO, Some(j), vec![reload(tx, &format!("~/tk{j}"))]);
        }
        let move_next = || Ber::Ctx(TAG_MOVE, vec![Ber::Int(tg), Ber::Int(1)]);
        if scroll {
            // X steps left every tick; one chunk width past the start it jumps back one
            // chunk and the next file (which starts with what was showing) is loaded
            let step_ms = 50i64;
            let step = ((t.speed.clamp(10, 400) as i64 * step_ms) / 1000).max(1);
            let xv = self.id();
            self.items.push(Ber::Ctx(TAG_INTEGER_VARIABLE, vec![Ber::Int(xv), Ber::Ctx(TAG_ORIGINAL_VALUE, vec![Ber::Int(x0)])]));
            let set_x = Ber::Ctx(TAG_SET_POSITION, vec![Ber::Int(tx), Ber::Ctx(TAG_INDIRECT_REFERENCE, vec![Ber::Int(xv)]), Ber::Int(y)]);
            self.on_start.push(set_timer(TICKER_TIMER, step_ms));
            self.link(
                EVENT_TIMER_FIRED,
                Some(TICKER_TIMER),
                vec![
                    Ber::Ctx(TAG_ADD, vec![Ber::Int(xv), Ber::Int(-step)]),
                    set_x.clone(),
                    Ber::Ctx(TAG_TEST_VARIABLE, vec![Ber::Int(xv), Ber::Int(4), Ber::Ctx(TAG_NEW_GENERIC_INTEGER, vec![Ber::Int(-TICKER_CHUNK)])]),
                    set_timer(TICKER_TIMER, step_ms),
                ],
            );
            let id = self.id();
            self.items.push(Ber::Ctx(
                TAG_LINK,
                vec![
                    Ber::Int(id),
                    Ber::Ctx(TAG_LINK_CONDITION, vec![Ber::Int(xv), Ber::Enum(EVENT_TEST), Ber::Bool(true)]),
                    Ber::Ctx(TAG_LINK_EFFECT, vec![Ber::Ctx(TAG_ADD, vec![Ber::Int(xv), Ber::Int(TICKER_CHUNK)]), move_next(), set_x]),
                ],
            ));
        } else {
            let ms = t.seconds.clamp(2, 120) as i64 * 1000;
            self.on_start.push(set_timer(TICKER_TIMER, ms));
            self.link(EVENT_TIMER_FIRED, Some(TICKER_TIMER), vec![move_next(), set_timer(TICKER_TIMER, ms)]);
        }
        Ok(())
    }
}

const TICKER_TIMER: i64 = 20;

/// Builds the carousel files for an app. Picture paths are resolved against `base`.
/// `video`: the channel has video (TV), so the app keeps it playing and pages can show it.
pub fn build(app: &MhegApp, base: Option<&Path>, video: bool, pics: &mut PictureCache, news: &NewsData) -> Result<Built> {
    let mut app = app.clone();
    app.upgrade();
    if app.pages.is_empty() {
        bail!("the MHEG app has no pages");
    }
    let red_button = app.start != "immediate";
    let uses_video = video && app.pages.iter().any(|p| p.video().is_some());
    let mut b = Builder { app: &app, base, video, red_button, restore: if uses_video { video_full() } else { Vec::new() }, files: Vec::new(), live: Vec::new(), warnings: Vec::new(), pics, news };

    // application object: defaults, the channel's own video/audio, and a link that opens
    // the first scene once it runs
    let first = if red_button { "~/prompt".to_string() } else { page_ref(0) };
    let app_obj = Ber::Ctx(
        TAG_APPLICATION,
        vec![
            ext_ref("~/a", 0),
            Ber::Ctx(TAG_ITEMS, vec![link(1, EVENT_IS_RUNNING, None, vec![transition_to(&first)]), current_service(2, video)]),
            Ber::Ctx(
                TAG_DEFAULT_ATTRIBUTES,
                vec![
                    colour(TAG_BACKGROUND_COLOUR, [0, 0, 0, 0xff]),
                    ctx_int(TAG_TEXT_CHOOK, 10),
                    colour(TAG_TEXT_COLOUR, [0xff, 0xff, 0xff, 0]),
                    Ber::Ctx(TAG_FONT, vec![Ber::Octets(b"rec://font/uk1".to_vec())]),
                    ctx_octets(TAG_FONT_ATTRIBUTES, b"plain.24.28.0"),
                    ctx_int(TAG_STREAM_CHOOK, 10),
                    ctx_int(TAG_BITMAP_CHOOK, 4),
                ],
            ),
        ],
    );
    b.file("a", app_obj.bytes(), false);

    if red_button {
        // small red box with the prompt in the bottom right; it hides after a while,
        // red still opens page 1
        let prompt_y = if app.ticker.is_some() { (app.ticker.as_ref().unwrap().y as i64 - 62).clamp(0, 470) } else { 470 };
        let mut s = SceneB::new();
        s.on_start.extend(b.restore.iter().cloned());
        let (r, t) = (s.id(), s.id());
        s.items.push(rectangle(r, 470, prompt_y, 200, 52, [0xc0, 0, 0, 0], None));
        s.items.push(text(t, 470, prompt_y, 200, 52, &app.prompt, &TextStyle { font: "plain.24.28.0".into(), colour: [0xff, 0xff, 0xff, 0], h: 3, v: 3 }));
        s.link(EVENT_USER_INPUT, Some(KEY_RED), vec![transition_to(&page_ref(0))]);
        s.link(EVENT_TIMER_FIRED, Some(1), vec![transition_to("~/idle")]);
        s.on_start.push(set_timer(1, app.prompt_seconds.max(1) as i64 * 1000));
        if let Some(t) = &app.ticker {
            s.ticker(t)?;
        }
        b.file("prompt", s.finish("~/prompt"), false);
        let mut s = SceneB::new();
        s.on_start.extend(b.restore.iter().cloned());
        s.link(EVENT_USER_INPUT, Some(KEY_RED), vec![transition_to(&page_ref(0))]);
        if let Some(t) = &app.ticker {
            s.ticker(t)?;
        }
        b.file("idle", s.finish("~/idle"), false);
    }
    if let Some(t) = &app.ticker {
        let files = ticker_files(t, news.get(t.feed.trim()));
        for (i, f) in files.into_iter().enumerate() {
            b.file(&format!("tk{}", i + 1), f.into_bytes(), true);
        }
    }

    for i in 0..app.pages.len() {
        let data = b.page(i, None)?;
        b.file(&format!("p{}", i + 1), data, false);
        // story pages for the page's news lists
        for (k, l) in app.pages[i].layers.iter().enumerate() {
            if let Layer::News(nl) = l {
                let items = news.get(nl.feed.trim()).map(|v| v.len().min(nl.max_items.max(1))).unwrap_or(0);
                for j in 0..items {
                    let data = b.page(i, Some((k, j)))?;
                    b.file(&story_name(i, k, j), data, false);
                }
            }
        }
    }
    let feeds = feeds(&app);
    Ok(Built { files: b.files, live: b.live, warnings: b.warnings, feeds })
}

fn page_ref(i: usize) -> String {
    format!("~/p{}", i + 1)
}

fn story_name(page: usize, layer: usize, item: usize) -> String {
    format!("p{}n{}s{}", page + 1, layer + 1, item + 1)
}

struct Builder<'a> {
    app: &'a MhegApp,
    base: Option<&'a Path>,
    video: bool,
    red_button: bool,
    restore: Vec<Ber>,
    files: Vec<super::carousel::File>,
    live: Vec<LivePicture>,
    warnings: Vec<String>,
    pics: &'a mut PictureCache,
    news: &'a NewsData,
}

impl Builder<'_> {
    fn file(&mut self, name: &str, data: Vec<u8>, own_module: bool) {
        if !self.files.iter().any(|f| f.name == name) {
            self.files.push(super::carousel::File { name: name.into(), data, own_module });
        }
    }

    fn page_name(&self, i: usize) -> String {
        let t = self.app.pages[i].name.trim();
        if t.is_empty() { format!("Page {}", i + 1) } else { t.chars().take(20).collect() }
    }

    /// The scene for page `i`, or for one of its news stories: `story` = (news layer, item).
    fn page(&mut self, i: usize, story: Option<(usize, usize)>) -> Result<Vec<u8>> {
        let app = self.app;
        let n = app.pages.len();
        let p = &app.pages[i];
        let mut s = SceneB::new();
        let win = if self.video { p.video() } else { None };
        // background, with a hole where the video window is
        let bg = parse_colour(&p.background)?;
        if bg[3] != 0xff {
            match win {
                None => {
                    let id = s.id();
                    s.items.push(rectangle(id, 0, 0, 720, 576, bg, None));
                }
                Some(v) => {
                    let (x, y, w, h) = ((v.x as i64).clamp(0, 720), (v.y as i64).clamp(0, 576), VIDEO_W as i64, VIDEO_H as i64);
                    let (r, bt) = ((x + w).min(720), (y + h).min(576));
                    for (rx, ry, rw, rh) in [(0, 0, 720, y), (0, bt, 720, 576 - bt), (0, y, x, bt - y), (r, y, 720 - r, bt - y)] {
                        if rw > 0 && rh > 0 {
                            let id = s.id();
                            s.items.push(rectangle(id, rx, ry, rw, rh, bg, None));
                        }
                    }
                }
            }
        }
        match win {
            Some(v) => s.on_start.extend(video_window(v.x as i64 & !1, v.y as i64 & !1)),
            None => s.on_start.extend(self.restore.iter().cloned()),
        }
        if story.is_some() {
            // the story uses Up/Down for the previous/next story
            s.keys_taken = true;
            s.register = 4;
        }
        let mut timer = 10;
        for (k, layer) in p.layers.iter().enumerate() {
            match layer {
                Layer::Box(l) => {
                    let fill = parse_colour(&l.fill)?;
                    let line = parse_colour(&l.line)?;
                    let lw = if line[3] == 0xff { None } else { Some((line, l.line_width.max(1) as i64)) };
                    let id = s.id();
                    s.items.push(rectangle(id, l.x as i64, l.y as i64, l.w as i64, l.h as i64, fill, lw));
                }
                Layer::Text(l) => {
                    if l.text.is_empty() {
                        continue;
                    }
                    let st = TextStyle { font: font_attributes(l.size), colour: parse_colour(&l.colour)?, h: justification(&l.align, false), v: justification(&l.valign, true) };
                    let id = s.id();
                    s.items.push(text(id, l.x as i64, l.y as i64, l.w as i64, l.h as i64, &l.text, &st));
                }
                Layer::Image(l) => {
                    if l.source.trim().is_empty() || l.w < 1 || l.h < 1 {
                        continue;
                    }
                    let name = format!("p{}i{}.png", i + 1, k + 1);
                    let (w, h) = (l.w as u32, l.h as u32);
                    let input = picture_input(&l.source, self.base);
                    let (png, err) = self.pics.get(&input, w, h);
                    if let Some(e) = err {
                        self.warnings.push(format!("page {} picture {}: {e}", i + 1, l.source));
                    }
                    let bid = s.id();
                    s.items.push(bitmap(bid, l.x as i64, l.y as i64, w as i64, h as i64, &format!("~/{name}")));
                    let dynamic = l.refresh > 0;
                    self.file(&name, png, dynamic);
                    if dynamic {
                        let ms = l.refresh.max(10) as i64 * 1000;
                        s.on_start.push(set_timer(timer, ms));
                        s.link(EVENT_TIMER_FIRED, Some(timer), vec![reload(bid, &format!("~/{name}")), set_timer(timer, ms)]);
                        timer += 1;
                        if !self.live.iter().any(|x| x.file == name) {
                            self.live.push(LivePicture { file: name, source: input, w, h, refresh: l.refresh });
                        }
                    }
                }
                Layer::Menu(l) => {
                    if l.items.is_empty() {
                        continue;
                    }
                    let colours = [parse_colour(&l.colour)?, parse_colour(&l.text_colour)?, parse_colour(&l.highlight)?, parse_colour(&l.highlight_text)?];
                    let rects: Vec<_> = (0..l.items.len()).map(|j| l.item_rect(j)).collect();
                    let labels: Vec<String> = l
                        .items
                        .iter()
                        .map(|it| if it.label.trim().is_empty() { it.page.filter(|&t| t >= 1 && t <= n).map(|t| self.page_name(t - 1)).unwrap_or_default() } else { it.label.clone() })
                        .collect();
                    let actions = l.items.iter().map(|it| it.page.filter(|&t| t >= 1 && t <= n).map(|t| vec![transition_to(&page_ref(t - 1))])).collect();
                    s.menu(&rects, &labels, actions, colours, &font_attributes(l.size));
                }
                Layer::News(l) => {
                    let colours = [parse_colour(&l.colour)?, parse_colour(&l.text_colour)?, parse_colour(&l.highlight)?, parse_colour(&l.highlight_text)?];
                    let items = self.news.get(l.feed.trim()).cloned().unwrap_or_default();
                    let shown = items.len().min(l.max_items.max(1));
                    match story {
                        Some((sk, j)) if sk == k => {
                            // the story, in the list's place
                            let (x, y, w, _) = layer.rect();
                            let h = (l.height().max(496 - y)).max(80);
                            let it = &items[j];
                            let id = s.id();
                            s.items.push(rectangle(id, x as i64, y as i64, w as i64, h as i64, colours[0], None));
                            let th = (l.item_height.max(30) as i64) * 2;
                            let st = TextStyle { font: font_attributes(26), colour: colours[3], h: 1, v: 1 };
                            let id = s.id();
                            s.items.push(rectangle(id, x as i64, y as i64, w as i64, th, colours[2], None));
                            let id = s.id();
                            s.items.push(text(id, x as i64 + 12, y as i64 + 6, w as i64 - 24, th - 8, &it.title, &st));
                            let body = if it.text.is_empty() { "(no more text in the feed)".to_string() } else { it.text.chars().take(1200).collect() };
                            let st = TextStyle { font: font_attributes(l.size.min(24)), colour: colours[1], h: 1, v: 1 };
                            let id = s.id();
                            s.items.push(text(id, x as i64 + 12, y as i64 + th + 8, w as i64 - 24, h as i64 - th - 16, &body, &st));
                            let back = page_ref(i);
                            s.link(EVENT_USER_INPUT, Some(KEY_CANCEL), vec![transition_to(&back)]);
                            s.link(EVENT_USER_INPUT, Some(KEY_LEFT), vec![transition_to(&back)]);
                            s.link(EVENT_USER_INPUT, Some(KEY_SELECT), vec![transition_to(&back)]);
                            let to = |jj: usize| format!("~/{}", story_name(i, k, jj));
                            s.link(EVENT_USER_INPUT, Some(KEY_UP), vec![transition_to(&to((j + shown - 1) % shown))]);
                            s.link(EVENT_USER_INPUT, Some(KEY_DOWN), vec![transition_to(&to((j + 1) % shown))]);
                        }
                        _ => {
                            let labels: Vec<String> = if shown == 0 { vec!["Loading news...".to_string()] } else { items[..shown].iter().map(|x| if x.title.is_empty() { x.text.clone() } else { x.title.clone() }).collect() };
                            let rects: Vec<_> = (0..labels.len()).map(|j| l.item_rect(j)).collect();
                            let actions = (0..labels.len()).map(|j| (j < shown).then(|| vec![transition_to(&format!("~/{}", story_name(i, k, j)))])).collect();
                            s.menu(&rects, &labels, actions, colours, &font_attributes(l.size));
                        }
                    }
                }
                Layer::Video(_) => {}
            }
        }

        // colour key footer + links
        let keys = [(p.red, KEY_RED, [0xe0u8, 0x20, 0x20, 0]), (p.green, KEY_GREEN, [0x20, 0xd0, 0x20, 0]), (p.yellow, KEY_YELLOW, [0xf0, 0xe0, 0x20, 0]), (p.blue, KEY_BLUE, [0x40, 0x90, 0xff, 0])];
        let mut fx = 60i64;
        for (target, key, col) in keys {
            let Some(t) = target.filter(|t| *t >= 1 && *t <= n) else { continue };
            if p.footer {
                let id = s.id();
                s.items.push(rectangle(id, fx, 527, 18, 18, col, None));
                let st = TextStyle { font: "plain.24.28.0".into(), colour: [0xff, 0xff, 0xff, 0], h: 1, v: 1 };
                let id = s.id();
                s.items.push(text(id, fx + 26, 520, 128, 32, &self.page_name(t - 1), &st));
                fx += 160;
            }
            s.link(EVENT_USER_INPUT, Some(key), vec![transition_to(&page_ref(t - 1))]);
        }
        if self.red_button {
            // Back / Cancel / Text leaves the pages and returns to the video
            if story.is_none() {
                s.link(EVENT_USER_INPUT, Some(KEY_CANCEL), vec![transition_to("~/idle")]);
            }
            s.link(EVENT_USER_INPUT, Some(KEY_TEXT), vec![transition_to("~/idle")]);
        }
        if p.seconds > 0 && story.is_none() {
            s.on_start.push(set_timer(1, p.seconds as i64 * 1000));
            s.link(EVENT_TIMER_FIRED, Some(1), vec![transition_to(&page_ref((i + 1) % n))]);
        }
        if let Some(t) = app.ticker.as_ref().filter(|t| t.on_pages) {
            s.ticker(t)?;
        }
        let group = match story {
            None => page_ref(i),
            Some((k, j)) => format!("~/{}", story_name(i, k, j)),
        };
        Ok(s.finish(&group))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ber_basics() {
        assert_eq!(Ber::Int(0).bytes(), [0x02, 0x01, 0x00]);
        assert_eq!(Ber::Int(720).bytes(), [0x02, 0x02, 0x02, 0xd0]);
        assert_eq!(Ber::Int(128).bytes(), [0x02, 0x02, 0x00, 0x80]);
        assert_eq!(Ber::Int(-1).bytes(), [0x02, 0x01, 0xff]);
        // high tag number form: [222] constructed = bf 81 5e
        assert_eq!(&transition_to("~/a").bytes()[..3], &[0xbf, 0x81, 0x5e]);
        // [51] primitive = 9f 33
        assert_eq!(&ctx_int(51, 3).bytes()[..], &[0x9f, 0x33, 0x01, 0x03]);
        // long length
        let b = Ber::Octets(vec![0; 300]).bytes();
        assert_eq!(&b[..4], &[0x04, 0x82, 0x01, 0x2c]);
    }
    #[test]
    fn builds_app() {
        let app = MhegApp::default();
        let b = build(&app, None, true, &mut PictureCache::new("ffmpeg"), &NewsData::new()).unwrap();
        let names: Vec<_> = b.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["a", "prompt", "idle", "p1"]);
        assert_eq!(b.files[0].data[0], 0xa0); // [0] application
        assert_eq!(b.files[3].data[0], 0xa1); // [1] scene
    }
    #[test]
    fn upgrades_old_pages() {
        let old = r##"
            [[page]]
            title = "Hello"
            text = "Body"
            title_colour = "#00ff00"
        "##;
        let mut a: MhegApp = toml::from_str(old).unwrap();
        a.upgrade();
        let p = &a.pages[0];
        assert_eq!(p.name, "Hello");
        assert_eq!(p.layers.len(), 2);
        assert!(matches!(&p.layers[0], Layer::Text(t) if t.text == "Hello" && t.colour == "#00ff00" && t.size == 36));
        // and it saves in the new format only
        let s = toml::to_string(&a).unwrap();
        assert!(!s.contains("title") && s.contains("[[page.layer]]") && s.contains("type = \"text\""), "{s}");
    }
    #[test]
    fn export_import_roundtrip() {
        let mut app = MhegApp::default();
        app.pages.push(MhegPage::empty("Two"));
        app.pages[1].layers.push(Layer::Image(ImageLayer { x: 1, y: 2, w: 3, h: 4, source: "https://x/y.png".into(), refresh: 15 }));
        app.pages[1].layers.push(Layer::Video(VideoLayer { x: 40, y: 80 }));
        let f = std::env::temp_dir().join(format!("mheg-rt-{}.toml", std::process::id()));
        app.export(&f).unwrap();
        let back = MhegApp::import(&f).unwrap();
        let _ = std::fs::remove_file(&f);
        assert_eq!(back, app);
    }
    #[test]
    fn menu_and_video() {
        let mut p = MhegPage::empty("Menu");
        p.layers.push(Layer::Video(VideoLayer { x: 40, y: 80 }));
        p.layers.push(Layer::Menu(MenuLayer {
            x: 400,
            y: 80,
            w: 280,
            item_height: 40,
            gap: 4,
            size: 24,
            colour: "#303030".into(),
            text_colour: "#ffffff".into(),
            highlight: "#c00000".into(),
            highlight_text: "#ffffff".into(),
            items: vec![MenuItem { label: "One".into(), page: Some(1) }, MenuItem { label: "Two".into(), page: None }],
        }));
        let app = MhegApp { start: "immediate".into(), pages: vec![p], ..MhegApp::default() };
        let b = build(&app, None, true, &mut PictureCache::new("ffmpeg"), &NewsData::new()).unwrap();
        let p1 = &b.files.iter().find(|f| f.name == "p1").unwrap().data;
        let has = |pat: &[u8]| p1.windows(pat.len()).any(|w| w == pat);
        assert!(has(&[0xbf, 0x21])); // [33] token group
        assert!(has(&[0xbf, 0x81, 0x34])); // [180] scale video
        assert!(has(&[0x9f, 0x33, 0x01, 0x04])); // input register 4 (arrows, OK)
    }

    #[test]
    fn news_and_ticker() {
        use super::super::news::NewsItem;
        let url = "http://example/feed.xml";
        let mut p = MhegPage::empty("News");
        p.layers.push(Layer::News(NewsLayer {
            x: 40,
            y: 80,
            w: 640,
            feed: url.into(),
            max_items: 3,
            item_height: 40,
            gap: 4,
            size: 24,
            colour: "#303030".into(),
            text_colour: "#ffffff".into(),
            highlight: "#c00000".into(),
            highlight_text: "#ffffff".into(),
            refresh_minutes: 5,
        }));
        for mode in ["scroll", "rotate"] {
            let app = MhegApp {
                start: "immediate".into(),
                ticker: Some(Ticker { feed: url.into(), mode: mode.into(), ..Ticker::default() }),
                pages: vec![p.clone()],
                ..MhegApp::default()
            };
            assert_eq!(feeds(&app), vec![(url.to_string(), 5)]);
            let mut news = NewsData::new();
            news.insert(
                url.into(),
                (1..=5).map(|k| NewsItem { title: format!("Headline {k}"), text: format!("Story {k} body.") }).collect(),
            );
            let b = build(&app, None, true, &mut PictureCache::new("ffmpeg"), &news).unwrap();
            let names: Vec<&str> = b.files.iter().map(|f| f.name.as_str()).collect();
            // 3 stories (max_items), each its own scene; ticker files for the TV picture
            for n in ["p1", "p1n1s1", "p1n1s2", "p1n1s3", "tk1", "tk8"] {
                assert!(names.contains(&n), "{n} missing from {names:?}");
            }
            assert!(!names.contains(&"p1n1s4"));
            let tk: String = (1..=8).map(|k| String::from_utf8_lossy(&b.files.iter().find(|f| f.name == format!("tk{k}")).unwrap().data).to_string()).collect();
            assert!(tk.contains("Headline 5"));
            let s2 = &b.files.iter().find(|f| f.name == "p1n1s2").unwrap().data;
            assert!(s2.windows(13).any(|w| w == b"Story 2 body."));
        }
    }
}
