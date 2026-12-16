//! MHEG-5 application builder (ISO/IEC 13522-5, ETSI ES 202 184 profile).
//!
//! A channel's app is a list of pages. Each page becomes an MHEG-5 Scene with an optional
//! background, a title, wrapped body text, an optional PNG picture, colour-key links to other
//! pages, and an optional timer that moves on to the next page (for radio slideshows).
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
    #[serde(default, rename = "page")]
    pub pages: Vec<MhegPage>,
}
fn d_start() -> String { "red_button".into() }
fn d_prompt() -> String { "Press RED".into() }
fn d_prompt_secs() -> u32 { 10 }

impl Default for MhegApp {
    fn default() -> Self {
        MhegApp { start: d_start(), prompt: d_prompt(), prompt_seconds: d_prompt_secs(), pages: vec![MhegPage::default()] }
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MhegPage {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    /// picture file (png/jpg; converted and shrunk to fit if needed)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// picture position (top-left, in the 720x576 screen); unset = automatic layout
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_y: Option<i32>,
    /// picture size: it is scaled to fit this box, keeping its shape; unset = automatic
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_w: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_h: Option<u32>,
    /// "#rrggbb" or "transparent" (video shows through)
    #[serde(default = "d_bg")]
    pub background: String,
    #[serde(default = "d_title_colour")]
    pub title_colour: String,
    #[serde(default = "d_text_colour")]
    pub text_colour: String,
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
}
fn d_bg() -> String { "#000040".into() }
fn d_title_colour() -> String { "#ffff00".into() }
fn d_text_colour() -> String { "#ffffff".into() }

impl Default for MhegPage {
    fn default() -> Self {
        MhegPage {
            title: "Welcome".into(),
            text: "This page is broadcast as an MHEG-5 application.".into(),
            image: None,
            image_x: None,
            image_y: None,
            image_w: None,
            image_h: None,
            background: d_bg(),
            title_colour: d_title_colour(),
            text_colour: d_text_colour(),
            seconds: 0,
            red: None,
            green: None,
            yellow: None,
            blue: None,
        }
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
const TAG_SET_TIMER: u32 = 210;
const TAG_TRANSITION_TO: u32 = 222;

const EVENT_IS_RUNNING: i64 = 4;
const EVENT_USER_INPUT: i64 = 6;
const EVENT_TIMER_FIRED: i64 = 8;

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
    let mut cond = vec![Ber::Int(0), Ber::Enum(event)];
    if let Some(d) = data {
        cond.push(Ber::Int(d));
    }
    Ber::Ctx(TAG_LINK, vec![Ber::Int(id), Ber::Ctx(TAG_LINK_CONDITION, cond), Ber::Ctx(TAG_LINK_EFFECT, effect)])
}

fn rectangle(id: i64, x: i64, y: i64, w: i64, h: i64, fill: [u8; 4]) -> Ber {
    Ber::Ctx(
        TAG_RECTANGLE,
        vec![
            Ber::Int(id),
            Ber::Ctx(TAG_ORIG_BOX_SIZE, vec![Ber::Int(w), Ber::Int(h)]),
            Ber::Ctx(TAG_ORIG_POSITION, vec![Ber::Int(x), Ber::Int(y)]),
            ctx_int(TAG_ORIG_LINE_WIDTH, 0),
            colour(TAG_ORIG_LINE_COLOUR, fill),
            colour(TAG_ORIG_FILL_COLOUR, fill),
        ],
    )
}

struct TextStyle {
    font: &'static str,
    colour: [u8; 4],
    centre: bool,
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
    if st.centre {
        v.push(Ber::CtxPrim(TAG_H_JUSTIFICATION, vec![3]));
        v.push(Ber::CtxPrim(TAG_V_JUSTIFICATION, vec![3]));
    }
    v.push(ctx_bool(TAG_TEXT_WRAPPING, true));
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

fn scene(group: &str, on_start: Vec<Ber>, items: Vec<Ber>) -> Ber {
    let mut v = vec![ext_ref(group, 0)];
    if !on_start.is_empty() {
        v.push(Ber::Ctx(TAG_ON_START_UP, on_start));
    }
    v.push(Ber::Ctx(TAG_ITEMS, items));
    v.push(ctx_int(TAG_INPUT_EVENT_REG, 3));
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

// ---------------------------------------------------------------- page layout
// Shared by the builder and the GUI preview, so the preview matches what is sent.

/// Top of the area below the title.
pub fn content_top(p: &MhegPage) -> i64 {
    if p.title.trim().is_empty() { 46 } else { 102 }
}

/// True when the page shows only a picture (it then fills the screen).
pub fn picture_alone(p: &MhegPage) -> bool {
    p.title.trim().is_empty() && p.text.trim().is_empty()
}

/// The box the picture is scaled into, and whether it may be enlarged to fill it.
pub fn picture_box(p: &MhegPage) -> ((u32, u32), bool) {
    if p.image_w.is_some() || p.image_h.is_some() {
        let w = p.image_w.unwrap_or(720).clamp(8, 720);
        let h = p.image_h.unwrap_or(576).clamp(8, 576);
        return ((w, h), true);
    }
    let top = content_top(p) as u32;
    let b = if picture_alone(p) {
        (720, 576)
    } else if p.text.trim().is_empty() {
        (600, (576 - 40 - top - 60).max(64))
    } else {
        (600, 300)
    };
    (b, false)
}

/// Size of a `src` picture scaled to fit `bx`, keeping its shape.
pub fn fit(src: (u32, u32), bx: (u32, u32), enlarge: bool) -> (u32, u32) {
    let (sw, sh) = (src.0.max(1) as f64, src.1.max(1) as f64);
    let mut k = (bx.0 as f64 / sw).min(bx.1 as f64 / sh);
    if !enlarge {
        k = k.min(1.0);
    }
    (((sw * k).round() as u32).clamp(1, bx.0.max(1)), ((sh * k).round() as u32).clamp(1, bx.1.max(1)))
}

/// Top-left of a w x h picture on the page.
pub fn picture_pos(p: &MhegPage, w: u32, h: u32) -> (i64, i64) {
    let x = p.image_x.map(|v| v as i64).unwrap_or((720 - w as i64) / 2 / 2 * 2);
    let y = p.image_y.map(|v| v as i64).unwrap_or(if picture_alone(p) { (576 - h as i64) / 2 / 2 * 2 } else { content_top(p) });
    (x, y)
}

/// Where the body text starts: under the picture when the layout is automatic.
pub fn text_top(p: &MhegPage, picture: Option<(i64, u32)>) -> i64 {
    match picture {
        Some((y, h)) if p.image_y.is_none() => y + h as i64 + 12,
        _ => content_top(p),
    }
}

/// Loads an image as a PNG that fits `bx` (enlarged to fill it if `enlarge`), converting
/// with ffmpeg if needed.
fn load_png(path: &Path, bx: (u32, u32), enlarge: bool, ffmpeg: &str) -> Result<(Vec<u8>, u32, u32)> {
    let d = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if let Some((w, h)) = png_size(&d) {
        if fit((w, h), bx, enlarge) == (w, h) {
            return Ok((d, w, h));
        }
    }
    let (max_w, max_h) = bx;
    let out = std::env::temp_dir().join(format!("dvbt-tx-mheg-{}.png", std::process::id()));
    let st = super::no_window(&mut std::process::Command::new(ffmpeg))
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &if enlarge {
                format!("scale={max_w}:{max_h}:force_original_aspect_ratio=decrease,format=rgb24")
            } else {
                format!("scale='min({max_w},iw)':'min({max_h},ih)':force_original_aspect_ratio=decrease,format=rgb24")
            },
        ])
        .arg(&out)
        // The Windows GUI build has no console, so stdio cannot be inherited
        // (that fails with "The request is not supported", os error 50).
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output()
        .with_context(|| "running ffmpeg to convert an MHEG picture")?;
    if !st.status.success() {
        let err = String::from_utf8_lossy(&st.stderr);
        bail!("ffmpeg could not convert {}: {}", path.display(), err.trim());
    }
    let d = std::fs::read(&out)?;
    let _ = std::fs::remove_file(&out);
    let (w, h) = png_size(&d).context("converted picture is not a PNG")?;
    Ok((d, w, h))
}

/// Builds the carousel files ("name" -> content) for an app. Image paths are resolved
/// against `base`.
pub fn build(app: &MhegApp, base: Option<&Path>, ffmpeg: &str, video: bool) -> Result<Vec<(String, Vec<u8>)>> {
    if app.pages.is_empty() {
        bail!("the MHEG app has no pages");
    }
    let n = app.pages.len();
    let red_button = app.start != "immediate";
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let page_ref = |i: usize| format!("~/p{}", i + 1);

    // application object: defaults, and a link that opens the first scene once it runs
    let first = if red_button { "~/prompt".to_string() } else { page_ref(0) };
    let app_obj = Ber::Ctx(
        TAG_APPLICATION,
        vec![
            ext_ref("~/a", 0),
            Ber::Ctx(
                TAG_ITEMS,
                vec![link(1, EVENT_IS_RUNNING, None, vec![transition_to(&first)]), current_service(2, video)],
            ),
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
    files.push(("a".into(), app_obj.bytes()));

    if red_button {
        // prompt: red box bottom right, hides after prompt_seconds (to "idle"); red opens page 1
        let pw = 170;
        let items = vec![
            rectangle(1, 720 - 60 - pw, 576 - 50 - 44, pw, 44, [0xc0, 0, 0, 0]),
            text(2, 720 - 60 - pw, 576 - 50 - 44, pw, 44, &app.prompt, &TextStyle { font: "plain.24.28.0", colour: [0xff, 0xff, 0xff, 0], centre: true }),
            link(3, EVENT_USER_INPUT, Some(KEY_RED), vec![transition_to(&page_ref(0))]),
            link(4, EVENT_TIMER_FIRED, Some(1), vec![transition_to("~/idle")]),
        ];
        let secs = app.prompt_seconds.max(1) as i64;
        files.push(("prompt".into(), scene("~/prompt", vec![set_timer(1, secs * 1000)], items).bytes()));
        let idle = scene("~/idle", vec![], vec![link(1, EVENT_USER_INPUT, Some(KEY_RED), vec![transition_to(&page_ref(0))])]);
        files.push(("idle".into(), idle.bytes()));
    }

    for (i, p) in app.pages.iter().enumerate() {
        let mut items = Vec::new();
        let mut id = 1;
        let mut next_id = || {
            id += 1;
            id - 1
        };
        let bg = parse_colour(&p.background)?;
        if bg[3] != 0xff {
            items.push(rectangle(next_id(), 0, 0, 720, 576, bg));
        }
        let tc = parse_colour(&p.title_colour)?;
        let bc = parse_colour(&p.text_colour)?;
        let (left, width) = (60i64, 600i64);
        if !p.title.trim().is_empty() {
            items.push(text(next_id(), left, 46, width, 46, &p.title, &TextStyle { font: "plain.36.42.0", colour: tc, centre: false }));
        }
        let mut pic = None;
        if let Some(img) = p.image.as_deref().filter(|s| !s.trim().is_empty()) {
            let path = match base {
                Some(b) if Path::new(img).is_relative() => b.join(img),
                _ => Path::new(img).to_path_buf(),
            };
            // unless placed by hand, a picture alone on a page fills the screen (radio
            // slideshows); otherwise it sits between the title and the text
            let (bx, enlarge) = picture_box(p);
            let (png, w, h) = load_png(&path, bx, enlarge, ffmpeg)?;
            let name = format!("i{}.png", i + 1);
            let (x, iy) = picture_pos(p, w, h);
            items.push(bitmap(next_id(), x, iy, w as i64, h as i64, &format!("~/{name}")));
            files.push((name, png));
            pic = Some((iy, h));
        }
        let y = text_top(p, pic);
        if !p.text.trim().is_empty() {
            let h = (576 - 90 - y).max(28);
            items.push(text(next_id(), left, y, width, h, &p.text, &TextStyle { font: "plain.24.28.0", colour: bc, centre: false }));
        }
        // colour key footer + links
        let keys = [(p.red, KEY_RED, [0xe0u8, 0x20, 0x20, 0]), (p.green, KEY_GREEN, [0x20, 0xd0, 0x20, 0]), (p.yellow, KEY_YELLOW, [0xf0, 0xe0, 0x20, 0]), (p.blue, KEY_BLUE, [0x40, 0x90, 0xff, 0])];
        let mut fx = left;
        for (target, key, col) in keys {
            let Some(t) = target.filter(|t| *t >= 1 && *t <= n) else { continue };
            let label = {
                let tt = &app.pages[t - 1].title;
                if tt.trim().is_empty() { format!("Page {t}") } else { tt.chars().take(14).collect() }
            };
            items.push(text(next_id(), fx, 576 - 76, 150, 30, &label, &TextStyle { font: "plain.24.28.0", colour: col, centre: false }));
            fx += 150;
            items.push(link(next_id(), EVENT_USER_INPUT, Some(key), vec![transition_to(&page_ref(t - 1))]));
        }
        if red_button {
            // Back / Cancel leaves the pages and returns to the video
            items.push(link(next_id(), EVENT_USER_INPUT, Some(KEY_CANCEL), vec![transition_to("~/idle")]));
        }
        let mut on_start = Vec::new();
        if p.seconds > 0 {
            on_start.push(set_timer(1, p.seconds as i64 * 1000));
            let to = page_ref((i + 1) % n);
            items.push(link(next_id(), EVENT_TIMER_FIRED, Some(1), vec![transition_to(&to)]));
        }
        files.push((format!("p{}", i + 1), scene(&page_ref(i), on_start, items).bytes()));
    }
    Ok(files)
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
        let files = build(&app, None, "ffmpeg", true).unwrap();
        let names: Vec<_> = files.iter().map(|f| f.0.as_str()).collect();
        assert_eq!(names, ["a", "prompt", "idle", "p1"]);
        assert_eq!(files[0].1[0], 0xa0); // [0] application
        assert_eq!(files[3].1[0], 0xa1); // [1] scene
    }
}
