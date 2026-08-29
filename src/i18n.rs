//! 界面语言：默认中文；`arch-expo --english` 切到英文。

use std::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set_english(on: bool) {
    ENGLISH.store(on, Ordering::SeqCst);
}

pub fn is_en() -> bool {
    ENGLISH.load(Ordering::SeqCst)
}

#[macro_export]
macro_rules! tr {
    ($zh:expr, $en:expr) => {
        if $crate::i18n::is_en() {
            $en
        } else {
            $zh
        }
    };
}

#[macro_export]
macro_rules! tr_fmt {
    ($zh:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::is_en() {
            format!($en $(, $arg)*)
        } else {
            format!($zh $(, $arg)*)
        }
    };
}
