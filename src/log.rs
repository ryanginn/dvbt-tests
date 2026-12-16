//! Tiny logger: everything goes to stderr and to a ring buffer the GUI shows.

use std::collections::VecDeque;
use std::sync::Mutex;

pub static LINES: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
/// Bumped on every new line so the GUI can tell when to scroll.
pub static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn log(s: String) {
    eprintln!("{s}");
    let mut l = LINES.lock().unwrap();
    l.push_back(s);
    while l.len() > 1000 {
        l.pop_front();
    }
    COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

#[macro_export]
macro_rules! logln {
    ($($t:tt)*) => { $crate::log::log(format!($($t)*)) };
}
