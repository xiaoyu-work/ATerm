use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

/// Where ATerm keeps its files. An embedding product picks its own name.
#[derive(Clone, Debug)]
pub struct Paths {
    pub config: PathBuf,
    pub cache: PathBuf,
    pub runtime: PathBuf,
}

impl Paths {
    pub fn new(name: &str) -> Self {
        let temp = std::env::temp_dir();
        let run = format!("{name}-{}", std::process::id());
        Self {
            config: dirs::config_dir().unwrap_or_else(|| temp.clone()).join(name),
            cache: dirs::cache_dir().unwrap_or_else(|| temp.clone()).join(name),
            runtime: dirs::runtime_dir().unwrap_or(temp).join(run),
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CursorShape {
    #[default]
    Block,
    Bar,
    Underline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RightClick {
    #[default]
    Menu,
    Paste,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Config {
    pub theme: Theme,
    pub dark_scheme: String,
    pub light_scheme: String,
    pub font: String,
    pub font_size: f32,
    pub line_height: f32,
    pub ligatures: bool,
    pub cursor: CursorShape,
    pub cursor_blink: bool,
    pub scrollback: usize,
    pub copy_on_select: bool,
    pub paste_on_middle_click: bool,
    pub right_click: RightClick,
    pub warn_on_multiline_paste: bool,
    pub bold_is_bright: bool,
    pub alt_is_meta: bool,
    pub notify: bool,
    pub restore_tabs: bool,
    pub shell: String,
    pub ai: Ai,
    pub keys: BTreeMap<String, Vec<String>>,
    pub profiles: Vec<Profile>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            dark_scheme: crate::scheme::DARK.into(),
            light_scheme: crate::scheme::LIGHT.into(),
            font: "JetBrains Mono".into(),
            font_size: 13.0,
            line_height: 1.6,
            ligatures: false,
            cursor: CursorShape::Block,
            cursor_blink: true,
            scrollback: 25_000,
            copy_on_select: cfg!(windows),
            paste_on_middle_click: !cfg!(windows),
            right_click: if cfg!(windows) { RightClick::Paste } else { RightClick::Menu },
            warn_on_multiline_paste: true,
            bold_is_bright: true,
            alt_is_meta: !cfg!(target_os = "macos"),
            notify: true,
            restore_tabs: true,
            shell: String::new(),
            ai: Ai::default(),
            keys: BTreeMap::new(),
            profiles: Vec::new(),
        }
    }
}

impl Config {
    pub fn load(paths: &Paths) -> io::Result<Self> {
        match fs::read_to_string(paths.config_file()) {
            Ok(text) => toml::from_str(&text).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(&self, paths: &Paths) -> io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        write_private(&paths.config_file(), text.as_bytes())
    }
}

/// Write a file only its owner can read, replacing it in one step.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let next = path.with_extension(format!("new-{}", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    io::Write::write_all(&mut options.open(&next)?, bytes)?;
    fs::rename(next, path)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Ai {
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub keys: BTreeMap<String, String>,
    pub api_version: String,
    /// How many recent commands a question carries along.
    pub context_blocks: usize,
}

impl Default for Ai {
    fn default() -> Self {
        Self {
            provider: "openai".into(),
            base_url: String::new(),
            model: String::new(),
            keys: BTreeMap::new(),
            api_version: "2024-12-01-preview".into(),
            context_blocks: 5,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    #[serde(flatten)]
    pub target: Target,
}

/// What a tab talks to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Target {
    Local {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        command: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<PathBuf>,
    },
    Ssh {
        host: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        user: String,
        #[serde(default = "ssh_port")]
        port: u16,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        key: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        jump: String,
        /// `L8080:localhost:80`, `R9000:localhost:9000` or `D1080`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        forwards: Vec<String>,
    },
    Serial {
        port: String,
        #[serde(default = "baud")]
        baud: u32,
    },
    Telnet {
        host: String,
        #[serde(default = "telnet_port")]
        port: u16,
        /// A plain socket, with no telnet negotiation.
        #[serde(default)]
        raw: bool,
    },
}

fn ssh_port() -> u16 {
    22
}

fn telnet_port() -> u16 {
    23
}

fn baud() -> u32 {
    115_200
}

impl Default for Target {
    fn default() -> Self {
        Self::Local { command: String::new(), args: Vec::new(), cwd: None }
    }
}

impl Target {
    pub fn title(&self) -> String {
        match self {
            Self::Local { command, .. } => Path::new(command)
                .file_stem()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            Self::Ssh { host, user, port, .. } => {
                let user = if user.is_empty() { String::new() } else { format!("{user}@") };
                let port = if *port == 22 { String::new() } else { format!(":{port}") };
                format!("{user}{host}{port}")
            }
            Self::Serial { port, .. } => port.rsplit('/').next().unwrap_or(port).into(),
            Self::Telnet { host, port, .. } => format!("{host}:{port}"),
        }
    }

    /// Read what someone types to connect: `user@host:22`, `telnet host 23`,
    /// or a serial port's name.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let mut words = text.split_whitespace();
        let first = words.next()?;
        if first == "telnet" {
            let mut parts = text[6..].split([' ', ':']).filter(|part| !part.is_empty());
            let host = parts.next()?.to_owned();
            let port = parts.next().and_then(|port| port.parse().ok()).unwrap_or(23);
            return Some(Self::Telnet { host, port, raw: false });
        }
        let serial = first.starts_with("/dev/") || (cfg!(windows) && first.to_uppercase().starts_with("COM"));
        if serial {
            let baud = words.next().and_then(|rate| rate.parse().ok()).unwrap_or(115_200);
            return Some(Self::Serial { port: first.into(), baud });
        }
        let text = text.strip_prefix("ssh ").unwrap_or(text).trim();
        let text = text.strip_prefix("ssh://").unwrap_or(text);
        if text.is_empty() || text.starts_with('-') || text.contains(char::is_whitespace) {
            return None;
        }
        let (user, host) = text.rsplit_once('@').unwrap_or(("", text));
        let (host, port) = match host.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') => (host, port.parse().ok()?),
            _ => (host, 22),
        };
        (!host.is_empty()).then(|| Self::Ssh {
            host: host.into(),
            user: user.into(),
            port,
            key: String::new(),
            jump: String::new(),
            forwards: Vec::new(),
        })
    }
}
