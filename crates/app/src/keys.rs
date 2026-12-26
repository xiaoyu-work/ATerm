//! What keys mean: ATerm's own shortcuts, and the bytes everything else sends.

use std::collections::BTreeMap;

use aterm_term::alacritty::term::TermMode;
use iced::keyboard::{Key, Modifiers, key::Named};

macro_rules! actions {
    ($($action:ident $name:literal $other:literal $mac:literal $en:literal $zh:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Action { $($action,)* Tab(u8) }

        impl Action {
            pub const ALL: &[Self] = &[$(Self::$action,)*];

            pub fn name(self) -> &'static str {
                match self { $(Self::$action => $name,)* Self::Tab(_) => "tab" }
            }

            pub fn label(self) -> &'static str {
                match self { $(Self::$action => crate::tr($en, $zh),)* Self::Tab(_) => "" }
            }

            fn default(self) -> &'static str {
                let mac = cfg!(target_os = "macos");
                match self { $(Self::$action => if mac { $mac } else { $other },)* Self::Tab(_) => "" }
            }
        }
    };
}

actions! {
    NewTab "new-tab" "Ctrl-Shift-T" "Cmd-T" "New tab" "新标签",
    NewWindow "new-window" "Ctrl-Shift-N" "Cmd-N" "New window" "新窗口",
    CloseTab "close-tab" "Ctrl-Shift-W" "Cmd-W" "Close" "关闭",
    ReopenTab "reopen-tab" "Ctrl-Shift-Z" "Cmd-Shift-T" "Reopen closed tab" "重新打开关掉的标签",
    RenameTab "rename-tab" "Ctrl-Shift-R" "Cmd-R" "Rename tab" "给标签改名",
    NextTab "next-tab" "Ctrl-Tab, Ctrl-Shift-Right" "Ctrl-Tab" "Next tab" "下一个标签",
    PreviousTab "previous-tab" "Ctrl-Shift-Tab, Ctrl-Shift-Left" "Ctrl-Shift-Tab" "Previous tab" "上一个标签",
    MoveTabLeft "move-tab-left" "Ctrl-Shift-PageUp" "Cmd-Shift-Left" "Move tab left" "标签左移",
    MoveTabRight "move-tab-right" "Ctrl-Shift-PageDown" "Cmd-Shift-Right" "Move tab right" "标签右移",
    SplitRight "split-right" "Ctrl-Shift-S" "Cmd-Shift-D" "Split right" "向右分屏",
    SplitDown "split-bottom" "Ctrl-Shift-D" "Cmd-D" "Split down" "向下分屏",
    PaneLeft "pane-nav-left" "Ctrl-Alt-Left" "Cmd-Alt-Left" "Go to left pane" "到左边分屏",
    PaneRight "pane-nav-right" "Ctrl-Alt-Right" "Cmd-Alt-Right" "Go to right pane" "到右边分屏",
    PaneUp "pane-nav-up" "Ctrl-Alt-Up" "Cmd-Alt-Up" "Go to upper pane" "到上面分屏",
    PaneDown "pane-nav-down" "Ctrl-Alt-Down" "Cmd-Alt-Down" "Go to lower pane" "到下面分屏",
    PaneMaximize "pane-maximize" "Ctrl-Alt-Enter" "Cmd-Alt-Enter" "Maximize pane" "放大当前分屏",
    Palette "command-selector" "Ctrl-Shift-P" "Cmd-Shift-P" "Commands" "命令面板",
    Connect "profile-selector" "Ctrl-Shift-E" "Cmd-E" "Connect" "连接",
    Settings "settings" "Ctrl-," "Cmd-," "Settings" "设置",
    Copy "copy" "Ctrl-Shift-C" "Cmd-C" "Copy" "复制",
    Paste "paste" "Ctrl-Shift-V, Shift-Insert" "Cmd-V" "Paste" "粘贴",
    SelectAll "select-all" "Ctrl-Shift-A" "Cmd-A" "Select all" "全选",
    Find "search" "Ctrl-Shift-F" "Cmd-F" "Find" "查找",
    Clear "clear" "Ctrl-Shift-K" "Cmd-K" "Clear" "清屏",
    ZoomIn "zoom-in" "Ctrl-=, Ctrl-Shift-=" "Cmd-=, Cmd-Shift-=" "Bigger text" "放大文字",
    ZoomOut "zoom-out" "Ctrl--" "Cmd--" "Smaller text" "缩小文字",
    ZoomReset "reset-zoom" "Ctrl-0" "Cmd-0" "Normal text size" "恢复文字大小",
    PreviousCommand "previous-command" "Ctrl-Shift-Up" "Cmd-Up" "Previous command" "上一条命令",
    NextCommand "next-command" "Ctrl-Shift-Down" "Cmd-Down" "Next command" "下一条命令",
    PageUp "scroll-page-up" "Shift-PageUp" "Shift-PageUp" "Page up" "上翻一页",
    PageDown "scroll-page-down" "Shift-PageDown" "Shift-PageDown" "Page down" "下翻一页",
    Top "scroll-to-top" "Ctrl-Shift-Home" "Cmd-Home" "Go to top" "到最上面",
    Bottom "scroll-to-bottom" "Ctrl-Shift-End" "Cmd-End" "Go to bottom" "到最下面",
    Fullscreen "toggle-fullscreen" "F11" "Ctrl-Cmd-F" "Full screen" "全屏",
}

/// `Ctrl-Shift-T`, as ATerm has always written its shortcuts.
#[derive(Clone, Debug, PartialEq)]
pub struct Chord {
    modifiers: Modifiers,
    key: String,
}

impl Chord {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (before, key) = match text.strip_suffix("--") {
            Some(before) => (before, "-"),
            None => text.rsplit_once('-').unwrap_or(("", text)),
        };
        let mut modifiers = Modifiers::empty();
        for part in before.split('-').filter(|part| !part.is_empty()) {
            modifiers |= match part.to_lowercase().as_str() {
                "ctrl" => Modifiers::CTRL,
                "shift" => Modifiers::SHIFT,
                "alt" | "⌥" | "option" => Modifiers::ALT,
                "cmd" | "⌘" | "super" | "win" => Modifiers::LOGO,
                _ => return None,
            };
        }
        (!key.is_empty()).then(|| Self { modifiers, key: key.to_lowercase() })
    }

    pub fn of(key: &Key, modifiers: Modifiers) -> Option<Self> {
        let key = match key.as_ref() {
            Key::Character(text) => text.to_lowercase(),
            Key::Named(named) => name(named)?.to_lowercase(),
            Key::Unidentified => return None,
        };
        Some(Self { modifiers, key })
    }
}

impl Chord {
    /// The way settings store it, readable by [`Chord::parse`].
    pub fn written(&self) -> String {
        let mut out = String::new();
        for (flag, name) in
            [(Modifiers::CTRL, "Ctrl-"), (Modifiers::ALT, "Alt-"), (Modifiers::SHIFT, "Shift-"), (Modifiers::LOGO, "Cmd-")]
        {
            if self.modifiers.contains(flag) {
                out.push_str(name);
            }
        }
        out + &self.key
    }
}

impl std::fmt::Display for Chord {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let mac = cfg!(target_os = "macos");
        for (flag, plain, symbol) in [
            (Modifiers::CTRL, "Ctrl ", "⌃"),
            (Modifiers::ALT, "Alt ", "⌥"),
            (Modifiers::SHIFT, "Shift ", "⇧"),
            (Modifiers::LOGO, "Super ", "⌘"),
        ] {
            if self.modifiers.contains(flag) {
                f.write_str(if mac { symbol } else { plain })?;
            }
        }
        let mut letters = self.key.chars();
        match self.key.as_str() {
            "left" => f.write_str("←"),
            "right" => f.write_str("→"),
            "up" => f.write_str("↑"),
            "down" => f.write_str("↓"),
            _ => write!(f, "{}{}", letters.next().map_or(String::new(), |c| c.to_uppercase().collect()), letters.as_str()),
        }
    }
}

fn name(named: Named) -> Option<&'static str> {
    Some(match named {
        Named::ArrowLeft => "Left",
        Named::ArrowRight => "Right",
        Named::ArrowUp => "Up",
        Named::ArrowDown => "Down",
        Named::Enter => "Enter",
        Named::Tab => "Tab",
        Named::Space => "Space",
        Named::Backspace => "Backspace",
        Named::Delete => "Delete",
        Named::Insert => "Insert",
        Named::Home => "Home",
        Named::End => "End",
        Named::PageUp => "PageUp",
        Named::PageDown => "PageDown",
        Named::Escape => "Escape",
        _ => return function(named).map(|number| FUNCTION[number as usize - 1]),
    })
}

const FUNCTION: [&str; 12] = ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12"];

fn function(named: Named) -> Option<u8> {
    const KEYS: [Named; 12] = [
        Named::F1,
        Named::F2,
        Named::F3,
        Named::F4,
        Named::F5,
        Named::F6,
        Named::F7,
        Named::F8,
        Named::F9,
        Named::F10,
        Named::F11,
        Named::F12,
    ];
    KEYS.iter().position(|key| *key == named).map(|at| at as u8 + 1)
}

pub struct Shortcuts(Vec<(Chord, Action)>);

impl Shortcuts {
    pub fn new(changed: &BTreeMap<String, Vec<String>>) -> Self {
        let mut all = Vec::new();
        for action in Action::ALL.iter().copied() {
            let chords: Vec<Chord> = match changed.get(action.name()) {
                Some(own) => own.iter().filter_map(|text| Chord::parse(text)).collect(),
                None => action.default().split(", ").filter_map(Chord::parse).collect(),
            };
            all.extend(chords.into_iter().map(|chord| (chord, action)));
        }
        let modifier = if cfg!(target_os = "macos") { "Cmd" } else { "Alt" };
        for number in 1..=9 {
            all.extend(Chord::parse(&format!("{modifier}-{number}")).map(|chord| (chord, Action::Tab(number))));
        }
        Self(all)
    }

    pub fn find(&self, key: &Key, modifiers: Modifiers) -> Option<Action> {
        let pressed = Chord::of(key, modifiers)?;
        self.0.iter().find(|(chord, _)| *chord == pressed).map(|(_, action)| *action)
    }

    pub fn of(&self, action: Action) -> Option<String> {
        self.0.iter().find(|(_, own)| *own == action).map(|(chord, _)| chord.to_string())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stroke {
    Press,
    Repeat,
    Release,
}

/// The bytes a key sends to the program on the other side.
pub fn encode(
    key: &Key,
    modifiers: Modifiers,
    text: Option<&str>,
    stroke: Stroke,
    mode: TermMode,
    alt_is_meta: bool,
) -> Option<Vec<u8>> {
    let all = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    let events = mode.contains(TermMode::REPORT_EVENT_TYPES);
    let kitty = all || mode.contains(TermMode::DISAMBIGUATE_ESC_CODES);
    if stroke == Stroke::Release && !events {
        return None;
    }
    let number = 1
        + u8::from(modifiers.shift())
        + 2 * u8::from(modifiers.alt())
        + 4 * u8::from(modifiers.control())
        + 8 * u8::from(modifiers.logo());
    let event = match stroke {
        Stroke::Repeat if events => ":2",
        Stroke::Release => ":3",
        _ => "",
    };
    let plain = number == 1 && event.is_empty();
    let csi_u = |code: u32| {
        let tail = if plain { String::new() } else { format!(";{number}{event}") };
        Some(format!("\x1b[{code}{tail}u").into_bytes())
    };

    if let Key::Named(named) = key.as_ref() {
        let letter = match named {
            Named::ArrowUp => Some('A'),
            Named::ArrowDown => Some('B'),
            Named::ArrowRight => Some('C'),
            Named::ArrowLeft => Some('D'),
            Named::End => Some('F'),
            Named::Home => Some('H'),
            Named::F1 => Some('P'),
            Named::F2 => Some('Q'),
            Named::F3 if !kitty => Some('R'),
            Named::F4 => Some('S'),
            _ => None,
        };
        if let Some(letter) = letter {
            let single = letter >= 'P' || mode.contains(TermMode::APP_CURSOR);
            return Some(match (plain, single && !kitty) {
                (true, true) => format!("\x1bO{letter}"),
                (true, false) => format!("\x1b[{letter}"),
                (false, _) => format!("\x1b[1;{number}{event}{letter}"),
            }.into_bytes());
        }
        let tilde = match named {
            Named::Insert => Some(2),
            Named::Delete => Some(3),
            Named::PageUp => Some(5),
            Named::PageDown => Some(6),
            _ => function(named).map(|f| match f {
                3 => 13,
                5 => 15,
                6..=10 => 11 + f,
                _ => 12 + f,
            }),
        };
        if let Some(code) = tilde {
            let tail = if plain { String::new() } else { format!(";{number}{event}") };
            return Some(format!("\x1b[{code}{tail}~").into_bytes());
        }
        let (code, legacy): (u32, &[u8]) = match named {
            Named::Escape => (27, b"\x1b"),
            Named::Enter => (13, b"\r"),
            Named::Tab => (9, if modifiers.shift() { b"\x1b[Z" } else { b"\t" }),
            Named::Backspace => (127, if modifiers.control() { b"\x08" } else { b"\x7f" }),
            Named::Space => (32, if modifiers.control() { b"\0" } else { b" " }),
            _ => return None,
        };
        let modified = number != 1 && !(named == Named::Space && number == 2);
        if all || (kitty && (named == Named::Escape || modified)) {
            return csi_u(code);
        }
        if stroke == Stroke::Release {
            return None;
        }
        let mut out = Vec::new();
        if modifiers.alt() {
            out.push(0x1b);
        }
        out.extend(legacy);
        return Some(out);
    }

    let Key::Character(base) = key.as_ref() else {
        return None;
    };
    let letter = base.chars().next()?;
    let meta = modifiers.alt() && alt_is_meta;
    if all || (kitty && (modifiers.control() || meta || modifiers.logo())) {
        return csi_u(letter.to_lowercase().next()? as u32);
    }
    if stroke == Stroke::Release || modifiers.logo() {
        return None;
    }
    let mut out = Vec::new();
    if modifiers.control() {
        let control = match letter.to_ascii_lowercase() {
            c @ 'a'..='z' => c as u8 - b'a' + 1,
            '@' | '2' | ' ' => 0,
            '[' | '3' => 27,
            '\\' | '4' => 28,
            ']' | '5' => 29,
            '^' | '6' => 30,
            '_' | '/' | '7' | '-' => 31,
            '?' | '8' => 127,
            _ => return None,
        };
        if modifiers.alt() {
            out.push(0x1b);
        }
        out.push(control);
        return Some(out);
    }
    if meta {
        out.push(0x1b);
        let shifted = text.filter(|text| !text.is_empty() && !text.starts_with(char::is_control));
        out.extend(shifted.unwrap_or(base).as_bytes());
        return Some(out);
    }
    let text = text.filter(|text| !text.is_empty())?;
    Some(text.as_bytes().to_vec())
}
