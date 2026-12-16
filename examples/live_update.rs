//! Runs the engine to a .ts file and changes the line-up while it runs.
use dvbt_tx::engine::{Engine, RunOptions, Target};
use dvbt_tx::mux::config::Config;
use std::time::Duration;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let cfg = Config::load(a[1].as_ref()).unwrap();
    let base = std::path::Path::new(&a[1]).parent().map(|p| p.to_path_buf());
    let e = Engine::start(cfg.clone(), Target::TsFile(a[2].clone()), RunOptions { seconds: Some(16.0), base_dir: base });
    std::thread::sleep(Duration::from_secs(6));
    let mut c = cfg.clone();
    c.services[0].name = "Renamed Card".into();
    c.services[1].resolution = Some("1280x720".into());
    c.services[1].audio_codec = Some("aac".into());
    c.services.remove(2);
    let mut n = c.services[0].clone();
    n.name = "New Channel".into();
    n.lcn = 7;
    n.video_kbps = Some(1500);
    c.services.push(n);
    eprintln!(">>> applying update");
    e.update(c);
    while e.is_running() { std::thread::sleep(Duration::from_millis(200)); }
    if let Some(err) = e.wait() { panic!("{err}"); }
}
