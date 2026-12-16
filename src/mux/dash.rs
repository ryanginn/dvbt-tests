//! MPEG-DASH helper. ffmpeg's DASH reader gets segment addresses wrong for many real
//! manifests (several BaseURLs, root-relative paths, redirects), does not follow the
//! server's clock and asks for segments a moment before they exist. VLC copes; ffmpeg
//! gives up with "404 Not Found".
//!
//! So dvbt-tx runs a small local web server. ffmpeg opens
//! `http://127.0.0.1:PORT/m/N/manifest.mpd`; we fetch the real manifest, keep the best
//! video and audio of each set, turn every segment address into an absolute one that
//! points back at us, shift `availabilityStartTime` by the measured clock difference,
//! and when ffmpeg asks for a segment we fetch it from the real server, waiting a little
//! if it is not ready yet.

use anyhow::{anyhow, bail, Context, Result};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const USER_AGENT: &str = "VLC/3.0.21 LibVLC/3.0.21";

/// DASH manifest link (http/https, path ending in .mpd).
pub fn is_dash_url(u: &str) -> bool {
    let s = u.trim().to_ascii_lowercase();
    if !(s.starts_with("http://") || s.starts_with("https://")) {
        return false;
    }
    let path = s.split(['?', '#']).next().unwrap_or("");
    path.ends_with(".mpd") || s.contains("format=mpd")
}

struct Source {
    url: String,
    name: String,
    /// server clock minus ours (seconds) and when it was measured
    offset: Option<(f64, Instant)>,
    /// how long to wait for a segment that is not there yet
    wait: Duration,
    last_log: Option<Instant>,
    announced: bool,
}

struct Proxy {
    port: u16,
    sources: Mutex<Vec<Source>>,
}

static PROXY: OnceLock<Result<Proxy, String>> = OnceLock::new();

fn proxy() -> Result<&'static Proxy> {
    PROXY
        .get_or_init(|| {
            let l = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("DASH helper: cannot listen on 127.0.0.1: {e}"))?;
            let port = l.local_addr().map_err(|e| e.to_string())?.port();
            std::thread::spawn(move || {
                for c in l.incoming().flatten() {
                    std::thread::spawn(move || {
                        let _ = serve(c);
                    });
                }
            });
            Ok(Proxy { port, sources: Mutex::new(Vec::new()) })
        })
        .as_ref()
        .map_err(|e| anyhow!("{e}"))
}

/// Local address for ffmpeg to open instead of the real manifest.
pub fn local_url(url: &str, name: &str) -> Result<String> {
    let p = proxy()?;
    let mut s = p.sources.lock().unwrap();
    let url = url.trim().to_string();
    let i = match s.iter().position(|x| x.url == url && x.name == name) {
        Some(i) => i,
        None => {
            s.push(Source { url, name: name.to_string(), offset: None, wait: Duration::from_secs(6), last_log: None, announced: false });
            s.len() - 1
        }
    };
    Ok(format!("http://127.0.0.1:{}/m/{i}/manifest.mpd", p.port))
}

/// ffmpeg arguments with every DASH input replaced by the local helper.
pub fn localize_args(args: &[String], name: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + 2);
    for (k, a) in args.iter().enumerate() {
        if k > 0 && args[k - 1] == "-i" && is_dash_url(a) {
            match local_url(a, name) {
                Ok(l) => {
                    out.pop(); // "-i"
                    out.extend(["-allowed_extensions".to_string(), "ALL".to_string(), "-i".to_string(), l]);
                    continue;
                }
                Err(e) => crate::logln!("[dash] {name}: {e:#}"),
            }
        }
        out.push(a.clone());
    }
    out
}

fn log_rate_limited(src: usize, msg: String) {
    let Ok(p) = proxy() else { return };
    let mut s = p.sources.lock().unwrap();
    if let Some(x) = s.get_mut(src) {
        if x.last_log.map(|t| t.elapsed() > Duration::from_secs(15)).unwrap_or(true) {
            x.last_log = Some(Instant::now());
            crate::logln!("[dash] {}: {msg}", x.name);
        }
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(20))
        .user_agent(USER_AGENT)
        .build()
}

struct Reply {
    status: u16,
    ctype: String,
    range: Option<String>,
    body: Vec<u8>,
}

fn serve(c: TcpStream) -> std::io::Result<()> {
    c.set_read_timeout(Some(Duration::from_secs(120)))?;
    let mut w = c.try_clone()?;
    let mut r = BufReader::new(c);
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let mut parts = line.split_whitespace();
        let (method, path) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("/").to_string());
        let (mut range, mut close) = (None, false);
        loop {
            let mut h = String::new();
            if r.read_line(&mut h)? == 0 {
                return Ok(());
            }
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
                if k == "range" && v != "bytes=0-" {
                    range = Some(v.to_string());
                }
                if k == "connection" && v.eq_ignore_ascii_case("close") {
                    close = true;
                }
            }
        }
        let rep = handle(&path).unwrap_or_else(|e| Reply { status: 502, ctype: "text/plain".into(), range: None, body: format!("{e:#}").into_bytes() });
        let rep = if range.is_some() && rep.status == 200 && rep.range.is_none() {
            // a byte range of something we fetched whole: cut it here
            cut_range(rep, range.as_deref().unwrap())
        } else {
            rep
        };
        let reason = match rep.status {
            200 => "OK",
            206 => "Partial Content",
            404 => "Not Found",
            _ => "Error",
        };
        let mut head = format!(
            "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: {}\r\n",
            rep.status,
            rep.ctype,
            rep.body.len(),
            if close { "close" } else { "keep-alive" }
        );
        if let Some(cr) = &rep.range {
            head.push_str(&format!("Content-Range: {cr}\r\n"));
        }
        head.push_str("\r\n");
        w.write_all(head.as_bytes())?;
        if method != "HEAD" {
            w.write_all(&rep.body)?;
        }
        w.flush()?;
        if close {
            return Ok(());
        }
    }
}

fn cut_range(rep: Reply, range: &str) -> Reply {
    let total = rep.body.len();
    let spec = range.trim_start_matches("bytes=");
    let (a, b) = spec.split_once('-').unwrap_or((spec, ""));
    let start: usize = a.trim().parse().unwrap_or(0);
    let end: usize = b.trim().parse().map(|e: usize| e.min(total.saturating_sub(1))).unwrap_or(total.saturating_sub(1));
    if start >= total || end < start {
        return Reply { status: 416, ctype: rep.ctype, range: Some(format!("bytes */{total}")), body: vec![] };
    }
    Reply { status: 206, range: Some(format!("bytes {start}-{end}/{total}")), ctype: rep.ctype, body: rep.body[start..=end].to_vec() }
}

fn handle(path: &str) -> Result<Reply> {
    let mut it = path.trim_start_matches('/').splitn(3, '/');
    let kind = it.next().unwrap_or("");
    let idx: usize = it.next().unwrap_or("").parse().context("bad path")?;
    let rest = it.next().unwrap_or("");
    match kind {
        "m" => manifest(idx),
        "s" => {
            // s/N/<scheme>/<host>/<path...>
            let (scheme, r) = rest.split_once('/').context("bad path")?;
            segment(idx, &format!("{scheme}://{r}"))
        }
        _ => Ok(Reply { status: 404, ctype: "text/plain".into(), range: None, body: b"not found".to_vec() }),
    }
}

fn source(idx: usize) -> Result<(String, String, Option<(f64, Instant)>, Duration, bool)> {
    let p = proxy()?;
    let s = p.sources.lock().unwrap();
    let x = s.get(idx).context("unknown stream")?;
    Ok((x.url.clone(), x.name.clone(), x.offset, x.wait, x.announced))
}

fn manifest(idx: usize) -> Result<Reply> {
    let (url, name, offset, _, announced) = source(idx)?;
    let a = agent();
    let resp = match a.get(&url).call() {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => {
            log_rate_limited(idx, format!("the server answered {code} for the manifest {url}"));
            return Ok(Reply { status: code, ctype: "text/plain".into(), range: None, body: vec![] });
        }
        Err(e) => {
            log_rate_limited(idx, format!("cannot fetch the manifest {url}: {e}"));
            bail!("{e}")
        }
    };
    let final_url = resp.get_url().to_string();
    let date = resp.header("Date").and_then(parse_http_date);
    let mut xml = String::new();
    resp.into_reader().take(16 << 20).read_to_string(&mut xml)?;
    let local = unix_now();

    // clock: the manifest's UTCTiming if it has one, else the server's Date header (re-measured every 5 min)
    let offset = match offset {
        Some((o, t)) if t.elapsed() < Duration::from_secs(300) => Some(o),
        _ => {
            let o = utc_timing(&xml, &a).map(|t| t - unix_now()).or(date.map(|d| d + 0.5 - local));
            if let Some(o) = o {
                let p = proxy()?;
                p.sources.lock().unwrap()[idx].offset = Some((o, Instant::now()));
            }
            o
        }
    };
    let prefix = format!("http://127.0.0.1:{}/s/{idx}/", proxy()?.port);
    let out = match rewrite(&xml, &final_url, &prefix, offset.unwrap_or(0.0)) {
        Ok(o) => o,
        Err(e) => {
            log_rate_limited(idx, format!("cannot read the manifest {url}: {e:#}"));
            return Err(e);
        }
    };
    {
        let p = proxy()?;
        let mut s = p.sources.lock().unwrap();
        s[idx].wait = Duration::from_secs_f64((out.segment_secs * 1.5).clamp(3.0, 12.0));
        if !announced {
            s[idx].announced = true;
            crate::logln!(
                "[dash] {name}: {} manifest, using {}{}",
                if out.live { "live" } else { "on-demand" },
                out.picked.join(", "),
                match offset {
                    Some(o) if o.abs() >= 1.0 => format!("; this PC's clock is {:.1}s {} the server's (corrected)", o.abs(), if o > 0.0 { "behind" } else { "ahead of" }),
                    _ => String::new(),
                }
            );
        }
    }
    Ok(Reply { status: 200, ctype: "application/dash+xml".into(), range: None, body: out.xml.into_bytes() })
}

fn segment(idx: usize, url: &str) -> Result<Reply> {
    let (_, _, _, wait, _) = source(idx)?;
    let a = agent();
    let start = Instant::now();
    loop {
        match a.get(url).call() {
            Ok(r) => {
                let ctype = r.content_type().to_string();
                let mut body = Vec::new();
                r.into_reader().take(512 << 20).read_to_end(&mut body)?;
                return Ok(Reply { status: 200, ctype, range: None, body });
            }
            Err(ureq::Error::Status(code, _)) if code == 404 && start.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(400));
            }
            Err(ureq::Error::Status(code, _)) => {
                log_rate_limited(idx, format!("the server answered {code} for {url}"));
                return Ok(Reply { status: code, ctype: "text/plain".into(), range: None, body: vec![] });
            }
            Err(e) => {
                log_rate_limited(idx, format!("cannot fetch {url}: {e}"));
                bail!("{e}")
            }
        }
    }
}

fn unix_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Server time from the manifest's `<UTCTiming>`, if it gives one we can use.
fn utc_timing(xml: &str, a: &ureq::Agent) -> Option<f64> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    for n in doc.descendants().filter(|n| n.tag_name().name() == "UTCTiming") {
        let scheme = n.attribute("schemeIdUri").unwrap_or("");
        let value = n.attribute("value").unwrap_or("").split_whitespace().next().unwrap_or("");
        let t = if scheme.contains("direct") {
            parse_iso(value)
        } else if scheme.contains("http-iso") || scheme.contains("http-xsdate") {
            let t0 = unix_now();
            let s = a.get(value).call().ok()?.into_string().ok()?;
            parse_iso(s.trim()).map(|t| t + (unix_now() - t0) / 2.0)
        } else if scheme.contains("http-head") {
            a.head(value).call().ok()?.header("Date").and_then(parse_http_date)
        } else {
            None
        };
        if t.is_some() {
            return t;
        }
    }
    None
}

// ---------------------------------------------------------------- manifest rewrite

pub struct Rewritten {
    pub xml: String,
    pub live: bool,
    pub picked: Vec<String>,
    pub segment_secs: f64,
}

/// Resolves `r` against `base` (RFC 3986, enough for DASH; `$…$` template parts are kept).
pub fn resolve(base: &str, r: &str) -> String {
    let r = r.trim();
    if r.contains("://") && r.split("://").next().map(|s| s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))).unwrap_or(false) {
        return r.to_string();
    }
    let (scheme, rest) = base.split_once("://").unwrap_or(("http", base));
    let (authority, bpath) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if let Some(x) = r.strip_prefix("//") {
        return format!("{scheme}://{x}");
    }
    let bpath = bpath.split(['?', '#']).next().unwrap_or("/");
    if r.is_empty() {
        return format!("{scheme}://{authority}{bpath}");
    }
    let (rpath, query) = match r.find(['?', '#']) {
        Some(i) => (&r[..i], &r[i..]),
        None => (r, ""),
    };
    let merged = if rpath.starts_with('/') {
        rpath.to_string()
    } else if rpath.is_empty() {
        bpath.to_string()
    } else {
        format!("{}{}", &bpath[..bpath.rfind('/').map(|i| i + 1).unwrap_or(0)], rpath)
    };
    // remove dot segments
    let mut out: Vec<&str> = Vec::new();
    let segs: Vec<&str> = merged.split('/').collect();
    for (i, s) in segs.iter().enumerate() {
        match *s {
            "." => {
                if i == segs.len() - 1 {
                    out.push("");
                }
            }
            ".." => {
                if out.len() > 1 {
                    out.pop();
                }
                if i == segs.len() - 1 {
                    out.push("");
                }
            }
            s => out.push(s),
        }
    }
    let mut p = out.join("/");
    if !p.starts_with('/') {
        p.insert(0, '/');
    }
    format!("{scheme}://{authority}{p}{query}")
}

/// Absolute upstream address → local helper address (`prefix` ends in `/s/N/`).
fn local(prefix: &str, abs: &str) -> String {
    match abs.split_once("://") {
        Some((scheme, rest)) => format!("{prefix}{scheme}/{rest}"),
        None => abs.to_string(),
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

fn child<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && c.tag_name().name() == name)
}

/// Byte position just after the start tag's last attribute, and whether the element is `<x/>`.
fn start_tag_end(xml: &str, n: roxmltree::Node) -> (usize, usize, bool) {
    let from = n.attributes().map(|a| a.range().end).max().unwrap_or(n.range().start + 1);
    let gt = from + xml[from..].find('>').unwrap_or(0);
    let self_closing = xml[..gt].trim_end().ends_with('/');
    let slash = if self_closing { xml[..gt].rfind('/').unwrap() } else { gt };
    (slash, gt + 1, self_closing)
}

fn media_type(n: roxmltree::Node) -> &'static str {
    for a in ["contentType", "mimeType"] {
        if let Some(v) = n.attribute(a) {
            let v = v.to_ascii_lowercase();
            if v.starts_with("video") {
                return "video";
            }
            if v.starts_with("audio") {
                return "audio";
            }
            if v.starts_with("image") {
                return "image";
            }
            if v.starts_with("text") || v.contains("ttml") || v.contains("vtt") || v.contains("stpp") {
                return "text";
            }
        }
    }
    if let Some(c) = n.attribute("codecs") {
        let c = c.to_ascii_lowercase();
        if ["avc", "hvc", "hev", "vp0", "av01"].iter().any(|p| c.starts_with(p)) {
            return "video";
        }
        if ["mp4a", "ac-3", "ec-3", "opus"].iter().any(|p| c.starts_with(p)) {
            return "audio";
        }
    }
    ""
}

fn num(n: roxmltree::Node, a: &str) -> Option<f64> {
    n.attribute(a)?.trim().parse().ok()
}

/// ISO-8601 duration (PT1H2M3.5S) in seconds.
fn iso_duration(s: &str) -> Option<f64> {
    let s = s.trim().strip_prefix('P')?;
    let (date, time) = s.split_once('T').unwrap_or((s, ""));
    let mut secs = 0.0;
    let mut acc = String::new();
    for (part, units) in [(date, [('Y', 31536000.0), ('M', 2592000.0), ('W', 604800.0), ('D', 86400.0)]), (time, [('H', 3600.0), ('M', 60.0), ('S', 1.0), ('\0', 0.0)])] {
        for c in part.chars() {
            if c.is_ascii_digit() || c == '.' {
                acc.push(c);
            } else {
                let f = units.iter().find(|u| u.0 == c)?.1;
                secs += acc.parse::<f64>().ok()? * f;
                acc.clear();
            }
        }
    }
    Some(secs)
}

pub fn rewrite(xml: &str, mpd_url: &str, prefix: &str, clock_offset: f64) -> Result<Rewritten> {
    let doc = roxmltree::Document::parse_with_options(xml, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() })
        .context("the manifest is not valid XML")?;
    let mpd = doc.root_element();
    if mpd.tag_name().name() != "MPD" {
        bail!("not a DASH manifest");
    }
    let live = mpd.attribute("type") == Some("dynamic");
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let mut picked = Vec::new();
    let mut seg_secs: f64 = mpd.attribute("maxSegmentDuration").and_then(iso_duration).unwrap_or(0.0);

    // base address of a node: the manifest's own, refined by each level's first BaseURL
    let base_of = |n: roxmltree::Node| -> String {
        let mut chain: Vec<roxmltree::Node> = n.ancestors().filter(|a| a.is_element()).collect();
        chain.reverse();
        let mut b = mpd_url.to_string();
        for a in chain {
            if let Some(t) = child(a, "BaseURL").and_then(|u| u.text()) {
                b = resolve(&b, t);
            }
        }
        b
    };

    // clock correction
    if clock_offset.abs() >= 1.0 {
        if let Some(a) = mpd.attributes().find(|a| a.name() == "availabilityStartTime") {
            if let Some(t) = parse_iso(a.value()) {
                edits.push((a.range_value(), format_iso(t - clock_offset)));
            }
        }
    }

    let mut removed: Vec<std::ops::Range<usize>> = Vec::new();
    for period in mpd.children().filter(|n| n.tag_name().name() == "Period") {
        for set in period.children().filter(|n| n.tag_name().name() == "AdaptationSet") {
            let reps: Vec<_> = set.children().filter(|n| n.tag_name().name() == "Representation").collect();
            let kind = {
                let k = media_type(set);
                if k.is_empty() { reps.first().map(|r| media_type(*r)).unwrap_or("") } else { k }
            };
            if kind == "image" {
                removed.push(set.range());
                continue;
            }
            // keep the best video (up to 1080 lines) and best audio of each set
            let keep: Vec<_> = if (kind == "video" || kind == "audio") && reps.len() > 1 {
                let bw = |r: &roxmltree::Node| num(*r, "bandwidth").unwrap_or(0.0);
                let h = |r: &roxmltree::Node| num(*r, "height").or(num(set, "height")).unwrap_or(0.0);
                let fits: Vec<_> = reps.iter().filter(|r| kind != "video" || h(r) <= 1088.0).collect();
                let best = if fits.is_empty() {
                    reps.iter().min_by(|a, b| bw(a).total_cmp(&bw(b)))
                } else {
                    fits.into_iter().max_by(|a, b| bw(a).total_cmp(&bw(b)))
                };
                best.into_iter().copied().collect()
            } else {
                reps.clone()
            };
            for r in &reps {
                if !keep.contains(r) {
                    removed.push(r.range());
                }
            }
            for r in &keep {
                let rid = r.attribute("id").unwrap_or("");
                let bw = r.attribute("bandwidth").unwrap_or("");
                let k = if media_type(*r).is_empty() { kind } else { media_type(*r) };
                picked.push(match (k, num(*r, "height").or(num(set, "height"))) {
                    ("video", Some(h)) => format!("video {}p {:.1} Mbit/s", h, bw.parse::<f64>().unwrap_or(0.0) / 1e6),
                    ("audio", _) => format!("audio {} {:.0} kbit/s", set.attribute("lang").unwrap_or(""), bw.parse::<f64>().unwrap_or(0.0) / 1e3).replace("  ", " "),
                    (k, _) => if k.is_empty() { "stream".to_string() } else { k.to_string() },
                });
                let rbase = base_of(*r);
                let rep_tpl = child(*r, "SegmentTemplate");
                let tpls: Vec<_> = [rep_tpl, child(set, "SegmentTemplate"), child(period, "SegmentTemplate")].into_iter().flatten().collect();
                let has_list = [child(*r, "SegmentList"), child(set, "SegmentList"), child(period, "SegmentList")].iter().any(|x| x.is_some());
                let subst = |t: &str| t.replace("$RepresentationID$", rid).replace("$Bandwidth$", bw);
                if !tpls.is_empty() {
                    let inherit = |a: &str| tpls.iter().find_map(|t| t.attribute(a));
                    if let (Some(d), Some(ts)) = (inherit("duration").and_then(|v| v.parse::<f64>().ok()), inherit("timescale").and_then(|v| v.parse::<f64>().ok()).or(Some(1.0))) {
                        seg_secs = seg_secs.max(d / ts);
                    }
                    if let Some(tl) = tpls.iter().find_map(|t| child(*t, "SegmentTimeline")) {
                        let ts = inherit("timescale").and_then(|v| v.parse::<f64>().ok()).unwrap_or(1.0);
                        for s in tl.children().filter(|c| c.is_element()) {
                            if let Some(d) = num(s, "d") {
                                seg_secs = seg_secs.max(d / ts);
                            }
                        }
                    }
                    let init = inherit("initialization").map(|v| local(prefix, &resolve(&rbase, &subst(v))));
                    let media = inherit("media").map(|v| local(prefix, &resolve(&rbase, &subst(v))));
                    match rep_tpl {
                        Some(t) => {
                            let mut add = String::new();
                            for (name, v) in [("initialization", &init), ("media", &media)] {
                                let Some(v) = v else { continue };
                                match t.attributes().find(|a| a.name() == name) {
                                    Some(a) => edits.push((a.range_value(), esc(v))),
                                    None => add.push_str(&format!(" {name}=\"{}\"", esc(v))),
                                }
                            }
                            if !add.is_empty() {
                                let (at, _, _) = start_tag_end(xml, t);
                                edits.push((at..at, add));
                            }
                        }
                        None => {
                            let mut tag = String::from("<SegmentTemplate");
                            for (name, v) in [("initialization", &init), ("media", &media)] {
                                if let Some(v) = v {
                                    tag.push_str(&format!(" {name}=\"{}\"", esc(v)));
                                }
                            }
                            tag.push_str("/>");
                            let (slash, gt, self_closing) = start_tag_end(xml, *r);
                            if self_closing {
                                edits.push((slash..gt, format!(">{tag}</{}>", &xml[r.range().start + 1..r.range().start + 1 + raw_name_len(xml, *r)])));
                            } else {
                                edits.push((gt..gt, tag));
                            }
                        }
                    }
                    // the template now carries absolute addresses: the representation's own BaseURL must go
                    for b in r.children().filter(|c| c.tag_name().name() == "BaseURL") {
                        edits.push((b.range(), String::new()));
                    }
                } else if !has_list {
                    // one file per representation, named by its BaseURL
                    let mut first = true;
                    for b in r.children().filter(|c| c.tag_name().name() == "BaseURL") {
                        if first {
                            let tr = b.first_child().map(|t| t.range()).unwrap_or(b.range().end..b.range().end);
                            edits.push((tr, esc(&local(prefix, &rbase))));
                            first = false;
                        } else {
                            edits.push((b.range(), String::new()));
                        }
                    }
                }
                if has_list {
                    for b in r.children().filter(|c| c.tag_name().name() == "BaseURL") {
                        edits.push((b.range(), String::new()));
                    }
                }
            }
            // segment lists anywhere in this set: absolute addresses
            for n in set.descendants().filter(|n| matches!(n.tag_name().name(), "SegmentURL" | "Initialization" | "RepresentationIndex")) {
                let b = base_of(n.parent().and_then(|p| p.parent()).unwrap_or(set));
                for a in n.attributes().filter(|a| a.name() == "media" || a.name() == "sourceURL") {
                    edits.push((a.range_value(), esc(&local(prefix, &resolve(&b, a.value())))));
                }
            }
            for b in set.children().filter(|c| c.tag_name().name() == "BaseURL") {
                edits.push((b.range(), String::new()));
            }
        }
        for b in period.children().filter(|c| c.tag_name().name() == "BaseURL") {
            edits.push((b.range(), String::new()));
        }
    }
    for b in mpd.children().filter(|c| c.tag_name().name() == "BaseURL") {
        edits.push((b.range(), String::new()));
    }

    // drop edits inside removed elements, then apply from the end
    edits.retain(|(r, _)| !removed.iter().any(|x| x.start <= r.start && r.end <= x.end));
    edits.extend(removed.into_iter().map(|r| (r, String::new())));
    edits.sort_by(|a, b| b.0.start.cmp(&a.0.start).then(b.0.end.cmp(&a.0.end)));
    let mut out = xml.to_string();
    let mut last = usize::MAX;
    for (r, s) in edits {
        if r.end > last {
            continue; // overlapping (shouldn't happen)
        }
        out.replace_range(r.clone(), &s);
        last = r.start;
    }
    if picked.is_empty() {
        bail!("no video or audio found in the manifest");
    }
    Ok(Rewritten { xml: out, live, picked, segment_secs: if seg_secs > 0.0 { seg_secs } else { 4.0 } })
}

fn raw_name_len(xml: &str, n: roxmltree::Node) -> usize {
    xml[n.range().start + 1..].find(|c: char| c.is_whitespace() || c == '/' || c == '>').unwrap_or(0)
}

// ---------------------------------------------------------------- time

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { yoe + era * 400 + 1 } else { yoe + era * 400 }, m, d)
}

/// `2024-03-01T12:00:00.5Z` / `+01:00` / no zone (UTC) → unix seconds.
pub fn parse_iso(s: &str) -> Option<f64> {
    let s = s.trim();
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-');
    let (y, m, dd): (i64, i64, i64) = (d.next()?.parse().ok()?, d.next()?.parse().ok()?, d.next()?.parse().ok()?);
    let (time, zone) = match time.find(['Z', '+', '-']) {
        Some(i) => (&time[..i], &time[i..]),
        None => (time, ""),
    };
    let mut t = time.split(':');
    let (h, mi): (f64, f64) = (t.next()?.parse().ok()?, t.next()?.parse().ok()?);
    let sec: f64 = t.next().unwrap_or("0").parse().ok()?;
    let mut off = 0.0;
    if let Some(z) = zone.strip_prefix(['+', '-']) {
        let mut p = z.split(':');
        let zh: f64 = p.next()?.get(..2)?.parse().ok()?;
        let zm: f64 = p.next().or(z.get(2..4)).unwrap_or("0").parse().unwrap_or(0.0);
        off = (zh * 3600.0 + zm * 60.0) * if zone.starts_with('-') { -1.0 } else { 1.0 };
    }
    Some(days_from_civil(y, m, dd) as f64 * 86400.0 + h * 3600.0 + mi * 60.0 + sec - off)
}

pub fn format_iso(t: f64) -> String {
    let ms = (t * 1000.0).round() as i64;
    let (days, rem) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rem / 3_600_000, rem / 60_000 % 60, rem / 1000 % 60, rem % 1000)
}

/// `Wed, 16 Dec 2026 18:29:00 GMT` → unix seconds.
fn parse_http_date(s: &str) -> Option<f64> {
    let p: Vec<&str> = s.split_whitespace().collect();
    if p.len() < 5 {
        return None;
    }
    let d: i64 = p[1].parse().ok()?;
    let m = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"].iter().position(|x| p[2].to_ascii_lowercase().starts_with(x))? as i64 + 1;
    let y: i64 = p[3].parse().ok()?;
    let mut t = p[4].split(':');
    let (h, mi, se): (i64, i64, i64) = (t.next()?.parse().ok()?, t.next()?.parse().ok()?, t.next()?.parse().ok()?);
    Some((days_from_civil(y, m, d) * 86400 + h * 3600 + mi * 60 + se) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_like_a_browser() {
        let b = "http://h:4500/live/bbc/manifest.mpd";
        assert_eq!(resolve(b, "seg/1.m4s"), "http://h:4500/live/bbc/seg/1.m4s");
        assert_eq!(resolve(b, "/x/$Number$.m4s"), "http://h:4500/x/$Number$.m4s");
        assert_eq!(resolve(b, "../a/"), "http://h:4500/live/a/");
        assert_eq!(resolve(b, "https://cdn.example/p/"), "https://cdn.example/p/");
        assert_eq!(resolve(b, "//cdn2/q?a=1&b=2"), "http://cdn2/q?a=1&b=2");
        assert_eq!(resolve("http://h/a/b/", "c.mp4"), "http://h/a/b/c.mp4");
        assert_eq!(resolve("http://h/a/m.mpd?tok=1", "v.mp4"), "http://h/a/v.mp4");
    }

    #[test]
    fn times() {
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0.0));
        assert_eq!(parse_iso("2026-12-16T18:29:00+01:00"), Some(parse_http_date("Wed, 16 Dec 2026 17:29:00 GMT").unwrap()));
        let t = parse_iso("2024-02-29T23:59:58.250Z").unwrap();
        assert_eq!(format_iso(t), "2024-02-29T23:59:58.250Z");
        assert_eq!(iso_duration("PT3.84S"), Some(3.84));
        assert_eq!(iso_duration("PT1M2S"), Some(62.0));
    }

    #[test]
    fn rewrites_a_manifest() {
        let xml = r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="dynamic" availabilityStartTime="1970-01-01T00:00:00Z" maxSegmentDuration="PT3.84S">
  <BaseURL serviceLocation="a">https://cdn-a.example/live/</BaseURL>
  <BaseURL serviceLocation="b">https://cdn-b.example/live/</BaseURL>
  <Period id="1">
    <BaseURL>bbc_one/</BaseURL>
    <AdaptationSet contentType="video" mimeType="video/mp4">
      <SegmentTemplate timescale="200" duration="768" startNumber="1" initialization="$RepresentationID$/IS.mp4" media="$RepresentationID$/$Number%06d$.m4s"/>
      <Representation id="video=1000" bandwidth="1000000" width="704" height="396"/>
      <Representation id="video=5000" bandwidth="5000000" width="1280" height="720"></Representation>
      <Representation id="video=12000" bandwidth="12000000" width="3840" height="2160"/>
    </AdaptationSet>
    <AdaptationSet contentType="audio" lang="en" mimeType="audio/mp4">
      <SegmentTemplate timescale="48000" duration="184320" initialization="/abs/$RepresentationID$/IS.mp4" media="/abs/$RepresentationID$/$Number$.m4s?x=1&amp;y=2"/>
      <Representation id="audio=96000" bandwidth="96000"/>
      <Representation id="audio=128000" bandwidth="128000"><BaseURL>other/</BaseURL></Representation>
    </AdaptationSet>
    <AdaptationSet contentType="image" mimeType="image/jpeg"><Representation id="thumbs" bandwidth="1"/></AdaptationSet>
  </Period>
</MPD>"#;
        let p = "http://127.0.0.1:1/s/0/";
        let r = rewrite(xml, "http://h:4500/bbcone.mpd", p, -10.0).unwrap();
        let doc = roxmltree::Document::parse(&r.xml).unwrap();
        assert!(r.live);
        assert!(!r.xml.contains("<BaseURL"), "{}", r.xml);
        assert!(!r.xml.contains("thumbs"));
        let reps: Vec<_> = doc.descendants().filter(|n| n.tag_name().name() == "Representation").collect();
        assert_eq!(reps.iter().map(|r| r.attribute("id").unwrap()).collect::<Vec<_>>(), ["video=5000", "audio=128000"]);
        let t = |i: usize, a: &str| child(reps[i], "SegmentTemplate").unwrap().attribute(a).unwrap().to_string();
        assert_eq!(t(0, "initialization"), "http://127.0.0.1:1/s/0/https/cdn-a.example/live/bbc_one/video=5000/IS.mp4");
        assert_eq!(t(0, "media"), "http://127.0.0.1:1/s/0/https/cdn-a.example/live/bbc_one/video=5000/$Number%06d$.m4s");
        assert_eq!(t(1, "media"), "http://127.0.0.1:1/s/0/https/cdn-a.example/abs/audio=128000/$Number$.m4s?x=1&y=2");
        assert_eq!(doc.root_element().attribute("availabilityStartTime"), Some("1970-01-01T00:00:10.000Z"));
        assert!((r.segment_secs - 3.84).abs() < 1e-9);
        assert_eq!(r.picked, ["video 720p 5.0 Mbit/s", "audio en 128 kbit/s"]);
    }
}
