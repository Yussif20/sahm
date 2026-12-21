//! Arabic or English, from the settings. Messages that reach the user
//! (errors, notifications, the tray menu) are written in both with `tr!`.

use std::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set(language: &str) {
    ENGLISH.store(language == "en", Ordering::Relaxed);
}

pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// `tr!("عربي {x}", "English {x}")`, formatted like `format!`.
macro_rules! tr {
    ($ar:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::english() { format!($en $(, $arg)*) } else { format!($ar $(, $arg)*) }
    };
}
