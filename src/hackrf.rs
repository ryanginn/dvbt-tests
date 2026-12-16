//! Minimal HackRF TX driver. libhackrf is loaded at runtime (hackrf.dll /
//! libhackrf.so / libhackrf.dylib), so nothing extra is needed at build time.

use anyhow::{anyhow, bail, Result};
use libloading::{Library, Symbol};
use std::ffi::{c_int, c_void};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::Mutex;

#[repr(C)]
struct Transfer {
    device: *mut c_void,
    buffer: *mut u8,
    buffer_length: c_int,
    valid_length: c_int,
    rx_ctx: *mut c_void,
    tx_ctx: *mut c_void,
}

type Cb = extern "C" fn(*mut Transfer) -> c_int;

struct TxCtx {
    rx: Mutex<Receiver<Vec<u8>>>,
    cur: Mutex<(Vec<u8>, usize)>,
    underruns: std::sync::atomic::AtomicU64,
}

extern "C" fn tx_callback(t: *mut Transfer) -> c_int {
    unsafe {
        let t = &mut *t;
        let ctx = &*(t.tx_ctx as *const TxCtx);
        let out = std::slice::from_raw_parts_mut(t.buffer, t.buffer_length as usize);
        let mut filled = 0;
        let mut cur = ctx.cur.lock().unwrap();
        let rx = ctx.rx.lock().unwrap();
        while filled < out.len() {
            if cur.1 >= cur.0.len() {
                match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                    Ok(v) => *cur = (v, 0),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        ctx.underruns.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        out[filled..].fill(0);
                        break;
                    }
                    Err(_) => return -1, // sender gone: stop
                }
            }
            let n = (cur.0.len() - cur.1).min(out.len() - filled);
            out[filled..filled + n].copy_from_slice(&cur.0[cur.1..cur.1 + n]);
            cur.1 += n;
            filled += n;
        }
        t.valid_length = t.buffer_length;
    }
    0
}

pub struct HackRf {
    lib: Library,
    dev: *mut c_void,
    ctx: Option<Box<TxCtx>>,
}

unsafe impl Send for HackRf {}

pub struct TxConfig {
    pub freq_hz: u64,
    pub sample_rate: f64,
    pub txvga_db: u32,
    pub amp: bool,
    pub baseband_filter_hz: u32,
}

fn lib_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["hackrf.dll", "libhackrf.dll"]
    } else if cfg!(target_os = "macos") {
        &["libhackrf.dylib", "libhackrf.0.dylib", "/opt/homebrew/lib/libhackrf.dylib", "/usr/local/lib/libhackrf.dylib"]
    } else {
        &["libhackrf.so.0", "libhackrf.so"]
    }
}

impl HackRf {
    pub fn open(serial: Option<&str>) -> Result<Self> {
        let mut last = None;
        let mut lib = None;
        let custom = std::env::var("DVBT_HACKRF_LIB").ok();
        let names: Vec<&str> = custom.as_deref().into_iter().chain(lib_names().iter().copied()).collect();
        for n in &names {
            match unsafe { Library::new(*n) } {
                Ok(l) => {
                    lib = Some(l);
                    break;
                }
                Err(e) => last = Some(e),
            }
        }
        let lib = lib.ok_or_else(|| {
            anyhow!(
                "could not load libhackrf ({:?}). On Windows put hackrf.dll (+ libusb-1.0.dll, pthreadVC2.dll) next to dvbt-tx.exe, add its folder to PATH, or set DVBT_HACKRF_LIB to the full path of hackrf.dll",
                last
            )
        })?;
        let mut dev: *mut c_void = std::ptr::null_mut();
        unsafe {
            let init: Symbol<extern "C" fn() -> c_int> = lib.get(b"hackrf_init")?;
            check(init(), "hackrf_init")?;
            match serial {
                Some(s) => {
                    let f: Symbol<extern "C" fn(*const i8, *mut *mut c_void) -> c_int> = lib.get(b"hackrf_open_by_serial")?;
                    let cs = std::ffi::CString::new(s)?;
                    check(f(cs.as_ptr(), &mut dev), "hackrf_open_by_serial")?;
                }
                None => {
                    let f: Symbol<extern "C" fn(*mut *mut c_void) -> c_int> = lib.get(b"hackrf_open")?;
                    check(f(&mut dev), "open")?;
                }
            }
        }
        Ok(HackRf { lib, dev, ctx: None })
    }

    /// Configure and start transmitting. Feed interleaved int8 IQ through the returned sender.
    pub fn start_tx(&mut self, c: &TxConfig) -> Result<SyncSender<Vec<u8>>> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(64);
        unsafe {
            let l = &self.lib;
            let sr: Symbol<extern "C" fn(*mut c_void, f64) -> c_int> = l.get(b"hackrf_set_sample_rate")?;
            check(sr(self.dev, c.sample_rate), "set_sample_rate")?;
            let bw: Symbol<extern "C" fn(*mut c_void, u32) -> c_int> = l.get(b"hackrf_set_baseband_filter_bandwidth")?;
            check(bw(self.dev, c.baseband_filter_hz), "set_baseband_filter_bandwidth")?;
            let f: Symbol<extern "C" fn(*mut c_void, u64) -> c_int> = l.get(b"hackrf_set_freq")?;
            check(f(self.dev, c.freq_hz), "set_freq")?;
            let g: Symbol<extern "C" fn(*mut c_void, u32) -> c_int> = l.get(b"hackrf_set_txvga_gain")?;
            check(g(self.dev, c.txvga_db.min(47)), "set_txvga_gain")?;
            let a: Symbol<extern "C" fn(*mut c_void, u8) -> c_int> = l.get(b"hackrf_set_amp_enable")?;
            check(a(self.dev, c.amp as u8), "set_amp_enable")?;
            let ctx = Box::new(TxCtx {
                rx: Mutex::new(rx),
                cur: Mutex::new((Vec::new(), 0)),
                underruns: Default::default(),
            });
            let st: Symbol<extern "C" fn(*mut c_void, Cb, *mut c_void) -> c_int> = l.get(b"hackrf_start_tx")?;
            check(st(self.dev, tx_callback, &*ctx as *const TxCtx as *mut c_void), "start_tx")?;
            self.ctx = Some(ctx);
        }
        Ok(tx)
    }

    /// Board name and firmware version, for a "Check HackRF" button.
    pub fn describe(&self) -> String {
        unsafe {
            let mut id: u8 = 0xff;
            let mut ver = [0u8; 64];
            if let Ok(f) = self.lib.get::<extern "C" fn(*mut c_void, *mut u8) -> c_int>(b"hackrf_board_id_read") {
                f(self.dev, &mut id);
            }
            if let Ok(f) = self.lib.get::<extern "C" fn(*mut c_void, *mut u8, u8) -> c_int>(b"hackrf_version_string_read") {
                f(self.dev, ver.as_mut_ptr(), 63);
            }
            let ver = std::ffi::CStr::from_bytes_until_nul(&ver).map(|c| c.to_string_lossy().to_string()).unwrap_or_default();
            let board = match id {
                0 => "Jellybean",
                1 => "Jawbreaker",
                2 | 4 => "HackRF One",
                3 => "rad1o",
                5 => "HackRF One (r9)",
                _ => "HackRF",
            };
            format!("{board}, firmware {ver}")
        }
    }

    /// Change frequency / gain / amp while transmitting.
    pub fn retune(&self, freq_hz: u64, txvga_db: u32, amp: bool) -> Result<()> {
        unsafe {
            let f: Symbol<extern "C" fn(*mut c_void, u64) -> c_int> = self.lib.get(b"hackrf_set_freq")?;
            check(f(self.dev, freq_hz), "set_freq")?;
            let g: Symbol<extern "C" fn(*mut c_void, u32) -> c_int> = self.lib.get(b"hackrf_set_txvga_gain")?;
            check(g(self.dev, txvga_db.min(47)), "set_txvga_gain")?;
            let a: Symbol<extern "C" fn(*mut c_void, u8) -> c_int> = self.lib.get(b"hackrf_set_amp_enable")?;
            check(a(self.dev, amp as u8), "set_amp_enable")?;
        }
        Ok(())
    }

    pub fn underruns(&self) -> u64 {
        self.ctx.as_ref().map(|c| c.underruns.load(std::sync::atomic::Ordering::Relaxed)).unwrap_or(0)
    }

    pub fn is_streaming(&self) -> bool {
        unsafe {
            match self.lib.get::<extern "C" fn(*mut c_void) -> c_int>(b"hackrf_is_streaming") {
                Ok(f) => f(self.dev) == 1, // HACKRF_TRUE
                Err(_) => true,
            }
        }
    }
}

impl Drop for HackRf {
    fn drop(&mut self) {
        unsafe {
            if self.ctx.is_some() {
                if let Ok(f) = self.lib.get::<extern "C" fn(*mut c_void) -> c_int>(b"hackrf_stop_tx") {
                    f(self.dev);
                }
            }
            if let Ok(f) = self.lib.get::<extern "C" fn(*mut c_void) -> c_int>(b"hackrf_close") {
                f(self.dev);
            }
            if let Ok(f) = self.lib.get::<extern "C" fn() -> c_int>(b"hackrf_exit") {
                f();
            }
        }
    }
}

fn check(rc: c_int, what: &str) -> Result<()> {
    if rc == 0 {
        return Ok(());
    }
    let name = match rc {
        -2 => "invalid parameter",
        -5 => "no HackRF found",
        -6 => "HackRF is busy (another program is using it?)",
        -11 => "out of memory",
        -1000 => "USB error (driver missing or cable/port problem)",
        -1001 => "thread error",
        -1002 => "streaming thread error",
        -1003 => "streaming stopped",
        -1005 => "libusb too old",
        _ => "error",
    };
    let hint = if (rc == -5 || rc == -1000) && cfg!(windows) {
        ". Check it shows up in Device Manager; if not, or if hackrf_info can't see it, install the WinUSB driver for \"HackRF One\" with Zadig (zadig.akeo.ie)"
    } else if rc == -5 {
        ". Is it plugged in?"
    } else {
        ""
    };
    bail!("HackRF: {name} ({what}, code {rc}){hint}");
}
