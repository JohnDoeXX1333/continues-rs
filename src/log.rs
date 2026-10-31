//! Logger (`src/logger.ts`): silent by default, `--verbose` = info, `--debug` = debug, all to stderr.

use std::sync::atomic::{AtomicU8, Ordering};

static LEVEL: AtomicU8 = AtomicU8::new(0);

pub fn set_level(l: u8) {
    LEVEL.store(l, Ordering::Relaxed);
}

pub fn init_from_env() {
    if matches!(std::env::var("CONTINUES_DEBUG").as_deref(), Ok("1") | Ok("true")) {
        set_level(4);
    }
}

fn emit(level: u8, tag: &str, msg: &str) {
    if LEVEL.load(Ordering::Relaxed) >= level {
        eprintln!("[continues:{tag}] {msg}");
    }
}

pub fn error(msg: &str) {
    emit(1, "error", msg)
}
pub fn warn(msg: &str) {
    emit(2, "warn", msg)
}
pub fn info(msg: &str) {
    emit(3, "info", msg)
}
pub fn debug(msg: &str) {
    emit(4, "debug", msg)
}
