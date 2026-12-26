//! ATerm's terminal core: sessions, command blocks, shell integration and
//! settings. Nothing in here knows about windows or widgets.

pub mod config;
pub mod filter;
pub mod scheme;
pub mod session;
pub mod shell;
pub mod terminal;

pub use alacritty_terminal as alacritty;
pub use config::{Config, Paths, Profile, Target};
pub use scheme::{Rgb, Scheme};
pub use terminal::{Block, Event, Mark, Terminal};

/// Pick the wording for the language the system speaks.
pub fn tr(english: &'static str, chinese: &'static str) -> &'static str {
    static CHINESE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let is_chinese = *CHINESE.get_or_init(|| {
        // A desktop may choose a language for one program only.
        let own = std::env::var("LANGUAGE").ok().filter(|names| !names.is_empty());
        own.or_else(sys_locale::get_locale).is_some_and(|name| name.starts_with("zh"))
    });
    if is_chinese { chinese } else { english }
}
