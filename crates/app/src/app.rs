//! The state of every window and what changes it.

use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use aterm_term::{
    Config, Event as TermEvent, Paths, Profile, Scheme, Target, Terminal,
    alacritty::{selection::{Selection, SelectionType}, grid::Dimensions, index::{Column, Point as Cell, Side}, term::TermMode},
    config::Theme,
    session,
};
use iced::{
    Font, Point, Size, Subscription, Task, clipboard, event,
    futures::{SinkExt, StreamExt, channel::mpsc},
    keyboard::{self, Key, Modifiers, key::Named},
    system, theme, touch,
    widget::{operation, pane_grid, scrollable::AbsoluteOffset, text_editor},
    window,
};

use crate::{
    Host,
    grid::{self, Act},
    keys::{Action, Shortcuts},
    look::{self, Look},
    settings, tr, view,
};

pub type PaneId = u64;

pub struct App {
    pub host: Host,
    pub paths: Paths,
    pub config: Config,
    /// Yu OS brings its own model, so there is nothing to set up.
    pub on_yuos: bool,
    pub dark: bool,
    pub scheme: Scheme,
    pub look: Look,
    pub font: Font,
    pub shortcuts: Shortcuts,
    pub windows: BTreeMap<window::Id, Window>,
    pub problem: Option<String>,
    events: mpsc::UnboundedSender<(PaneId, TermEvent)>,
    next: u64,
}

pub struct Window {
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub closed: Vec<(Target, Option<String>)>,
    pub size: Size,
    pub maximized: bool,
    pub fullscreen: bool,
    pub focused: bool,
    pub over: Option<u64>,
    pub dragging: Option<u64>,
    pub renaming: Option<(u64, String)>,
    pub menu: Option<Menu>,
    pub palette: Option<Palette>,
    pub question: Option<Question>,
    pub settings: settings::State,
}

pub struct Tab {
    pub id: u64,
    pub name: Option<String>,
    pub content: Content,
}

pub enum Content {
    Panes { panes: pane_grid::State<Pane>, focus: pane_grid::Pane },
    Settings,
}

pub struct Pane {
    pub id: PaneId,
    pub target: Target,
    pub terminal: Option<Arc<Terminal>>,
    pub problem: Option<String>,
    pub ended: bool,
    started: Instant,
    pub composer: Option<Composer>,
    pub find: Option<Find>,
}

#[derive(Default)]
pub struct Composer {
    pub content: text_editor::Content,
    /// What long pastes stand for.
    pasted: Vec<(String, String)>,
    recall: usize,
}

pub struct Find {
    pub query: String,
    pub regex: bool,
    pub case: bool,
}

pub struct Menu {
    pub at: Point,
    pub items: Vec<Option<Item>>,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub label: String,
    pub hint: String,
    pub message: Message,
}

pub struct Palette {
    pub query: String,
    pub connect: bool,
    pub picked: usize,
}

/// Something that needs a yes before it happens.
pub struct Question {
    pub title: String,
    pub detail: String,
    pub accept: &'static str,
    pub message: Message,
}

#[derive(Clone, Debug)]
pub enum Message {
    Term(PaneId, TermWrap),
    Act(PaneId, Act),
    Do(window::Id, Action),
    Key(window::Id, Key, Modifiers),
    Window(window::Id, window::Event),
    Theme(theme::Mode),
    Opened,

    Open(window::Id, Target),
    Select(window::Id, u64),
    Close(window::Id, u64),
    CloseSure(window::Id, u64),
    CloseWindow(window::Id),
    Over(window::Id, Option<u64>),
    TabScroll(window::Id, iced::mouse::ScrollDelta),
    Drag(window::Id, u64),
    DragEnd(window::Id),
    Rename(window::Id, String),
    RenameDone(window::Id),

    PaneClick(window::Id, pane_grid::Pane),
    PaneResize(window::Id, pane_grid::ResizeEvent),
    Restart(PaneId),
    PaneSure(PaneId),

    Compose(PaneId, text_editor::Action),
    Send(PaneId),
    Dismiss(PaneId),
    Recall(PaneId, bool),

    Find(PaneId, String),
    FindStep(PaneId, bool),
    FindRegex(PaneId),
    FindCase(PaneId),
    FindClose(PaneId),

    Pasted(PaneId, Option<String>),
    PasteSure(PaneId, String),

    More(window::Id),
    Menu(window::Id, Box<Message>),
    Hide(window::Id),
    PaletteInput(window::Id, String),
    PaletteDone(window::Id),
    PalettePick(window::Id, usize),
    Answer(window::Id, bool),

    Move(window::Id),
    Resize(window::Id, window::Direction),
    Minimize(window::Id),
    Maximize(window::Id),
    Maximized(window::Id, bool),
    Settings(window::Id, settings::Message),
    Ignore,
}

/// Terminal events carry closures, which only need a name when printed.
#[derive(Clone)]
pub struct TermWrap(pub Arc<TermEvent>);

impl std::fmt::Debug for TermWrap {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("TermEvent")
    }
}

static INBOX: OnceLock<Mutex<Option<mpsc::UnboundedReceiver<(PaneId, TermEvent)>>>> = OnceLock::new();

pub fn run(host: Host, paths: Paths, target: Target, cwd: Option<PathBuf>) -> iced::Result {
    let boot = move || App::new(host, paths.clone(), target.clone(), cwd.clone());
    let mut daemon = iced::daemon(boot, App::update, view::window)
        .title(App::title)
        .theme(|app: &App, _| app.look.theme())
        // Transparent for the round corners, but iced shows text being composed
        // on this colour.
        .style(|app: &App, _| theme::Style { background_color: app.look.card.scale_alpha(0.0), text_color: app.look.ink })
        .subscription(App::subscription)
        .default_font(look::UI)
        .antialiasing(true);
    for font in look::FONTS {
        daemon = daemon.font(font);
    }
    daemon.run()
}

impl App {
    fn new(host: Host, paths: Paths, target: Target, cwd: Option<PathBuf>) -> (Self, Task<Message>) {
        let (config, problem) = match Config::load(&paths) {
            Ok(config) => (config, None),
            Err(error) => (Config::default(), Some(format!("{}: {error}", paths.config_file().display()))),
        };
        let (events, inbox) = mpsc::unbounded();
        INBOX.set(Mutex::new(Some(inbox))).ok();
        let dark = config.theme != Theme::Light;
        let scheme = Scheme::named(if dark { &config.dark_scheme } else { &config.light_scheme }, dark);
        let mut app = Self {
            host,
            on_yuos: aterm_agent::on_yuos(),
            dark,
            look: Look::of(&scheme),
            scheme,
            font: font(&config.font),
            shortcuts: Shortcuts::new(&config.keys),
            windows: BTreeMap::new(),
            problem,
            events,
            next: 1,
            paths,
            config,
        };
        let plain = matches!(&target, Target::Local { command, .. } if command.is_empty());
        let restored = (app.config.restore_tabs && plain && cwd.is_none()).then(|| app.saved_tabs()).unwrap_or_default();
        let (window, open) = app.open_window();
        if restored.is_empty() {
            app.open_tab(window, target, cwd);
        }
        for (target, cwd) in restored {
            app.open_tab(window, target, cwd);
        }
        (app, Task::batch([open, system::theme().map(Message::Theme)]))
    }

    fn title(&self, id: window::Id) -> String {
        let window = self.windows.get(&id);
        window.and_then(|window| window.tabs.get(window.active)).map_or("ATerm".into(), |tab| tab.title())
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            Subscription::run(|| {
                iced::stream::channel(64, async |mut out| {
                    let inbox = INBOX.get().and_then(|inbox| inbox.lock().unwrap().take());
                    let Some(mut inbox) = inbox else { return };
                    while let Some((pane, event)) = inbox.next().await {
                        let _ = out.send(Message::Term(pane, TermWrap(Arc::new(event)))).await;
                    }
                })
            }),
            event::listen_with(|event, status, window| match event {
                iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    let captured = status == event::Status::Captured;
                    let matters = !captured || key == Key::Named(Named::Escape);
                    matters.then_some(Message::Key(window, key, modifiers))
                }
                iced::Event::Window(event) => {
                    (!matches!(event, window::Event::RedrawRequested(_))).then_some(Message::Window(window, event))
                }
                iced::Event::Touch(touch::Event::FingerLifted { .. }) => Some(Message::DragEnd(window)),
                _ => None,
            }),
            system::theme_changes().map(Message::Theme),
        ])
    }

    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    // ---- Windows, tabs and panes

    fn open_window(&mut self) -> (window::Id, Task<Message>) {
        let size = Size::new(1000.0, 640.0);
        let mut settings = window::Settings {
            size,
            min_size: Some(Size::new(420.0, 240.0)),
            decorations: cfg!(target_os = "macos"),
            transparent: cfg!(not(windows)),
            exit_on_close_request: false,
            ..window::Settings::default()
        };
        #[cfg(target_os = "linux")]
        {
            settings.platform_specific.application_id = self.host.id.into();
        }
        #[cfg(target_os = "macos")]
        {
            settings.platform_specific.title_hidden = true;
            settings.platform_specific.titlebar_transparent = true;
            settings.platform_specific.fullsize_content_view = true;
        }
        #[cfg(windows)]
        {
            settings.platform_specific.undecorated_shadow = true;
        }
        let (id, open) = window::open(std::mem::take(&mut settings));
        self.windows.insert(id, Window {
            tabs: Vec::new(),
            active: 0,
            closed: Vec::new(),
            size,
            maximized: false,
            fullscreen: false,
            focused: true,
            over: None,
            dragging: None,
            renaming: None,
            menu: None,
            palette: None,
            question: None,
            settings: settings::State::default(),
        });
        (id, open.map(|_| Message::Opened))
    }

    fn open_tab(&mut self, window: window::Id, target: Target, cwd: Option<PathBuf>) {
        let size = self.windows.get(&window).map_or(Size::new(1000.0, 640.0), |window| window.size);
        let pane = self.open_pane(target, cwd, Size::new(size.width - 16.0, size.height - 54.0));
        let (panes, focus) = pane_grid::State::new(pane);
        let id = self.id();
        if let Some(window) = self.windows.get_mut(&window) {
            let at = (window.active + 1).min(window.tabs.len());
            window.tabs.insert(at, Tab { id, name: None, content: Content::Panes { panes, focus } });
            window.active = at;
        }
    }

    fn open_pane(&mut self, target: Target, cwd: Option<PathBuf>, size: Size) -> Pane {
        let id = self.id();
        let mut pane =
            Pane { id, target, terminal: None, problem: None, ended: false, started: Instant::now(), composer: None, find: None };
        self.start(&mut pane, cwd, size);
        pane
    }

    fn start(&mut self, pane: &mut Pane, cwd: Option<PathBuf>, size: Size) {
        let line = self.line();
        let cell = self.config.font_size * 0.6;
        let size = session::Size {
            cols: ((size.width - 38.0) / cell).max(20.0) as u16,
            rows: ((size.height - 28.0) / line).max(4.0) as u16,
            cell: (cell.round() as u16, line.round() as u16),
        };
        let host = session::Host {
            env: Vec::new(),
            env_remove: std::env::vars().map(|(name, _)| name).filter(|name| name.starts_with("YUOS_")).collect(),
            shell: self.config.shell.clone(),
            cwd,
            integration: Some(self.paths.cache.join("shell")),
            ssh_control: Some(self.paths.runtime.join(format!("ssh-{}", pane.id))),
        };
        let dir = self.paths.runtime.join(pane.id.to_string());
        if let Err(error) = std::fs::create_dir_all(&dir) {
            log::warn!("cannot create {}: {error}", dir.display());
        }
        let (events, id) = (self.events.clone(), pane.id);
        let listener = Arc::new(move |event| {
            let _ = events.unbounded_send((id, event));
        });
        pane.ended = false;
        match Terminal::open(&pane.target, size, host, &self.config, &self.scheme, dir, listener) {
            Ok(terminal) => (pane.terminal, pane.problem) = (Some(Arc::new(terminal)), None),
            Err(error) => (pane.terminal, pane.problem) = (None, Some(error.to_string())),
        }
    }

    pub fn line(&self) -> f32 {
        (self.config.font_size * self.config.line_height).round()
    }

    fn pane(&mut self, id: PaneId) -> Option<&mut Pane> {
        self.windows.values_mut().flat_map(|window| &mut window.tabs).find_map(|tab| match &mut tab.content {
            Content::Panes { panes, .. } => panes.iter_mut().map(|(_, pane)| pane).find(|pane| pane.id == id),
            Content::Settings => None,
        })
    }

    fn place(&self, id: PaneId) -> Option<(window::Id, usize, pane_grid::Pane)> {
        self.windows.iter().find_map(|(window, state)| {
            state.tabs.iter().enumerate().find_map(|(index, tab)| match &tab.content {
                Content::Panes { panes, .. } => {
                    panes.iter().find(|(_, pane)| pane.id == id).map(|(place, _)| (*window, index, *place))
                }
                Content::Settings => None,
            })
        })
    }

    fn focused(&self, window: window::Id) -> Option<&Pane> {
        let window = self.windows.get(&window)?;
        match &window.tabs.get(window.active)?.content {
            Content::Panes { panes, focus } => panes.get(*focus),
            Content::Settings => None,
        }
    }

    fn terminal(&mut self, id: PaneId) -> Option<Arc<Terminal>> {
        self.pane(id)?.terminal.clone()
    }

    /// How tall a pane is; close enough to scroll by pages.
    fn height(&self, terminal: &Terminal) -> f32 {
        terminal.size().rows as f32 * self.line() + 28.0
    }

    fn close_pane(&mut self, id: PaneId) -> Task<Message> {
        let Some((window, index, place)) = self.place(id) else { return Task::none() };
        let state = self.windows.get_mut(&window).expect("the pane was just found here");
        let tab = &mut state.tabs[index];
        if let Content::Panes { panes, focus } = &mut tab.content
            && panes.len() > 1
        {
            if let Some((_, next)) = panes.close(place) {
                *focus = next;
            }
            return Task::none();
        }
        let id = tab.id;
        self.close_tab(window, id)
    }

    fn close_tab(&mut self, id: window::Id, tab: u64) -> Task<Message> {
        let Some(window) = self.windows.get_mut(&id) else { return Task::none() };
        let Some(index) = window.tabs.iter().position(|open| open.id == tab) else { return Task::none() };
        let tab = window.tabs.remove(index);
        if let Content::Panes { panes, focus } = tab.content
            && let Some(pane) = panes.get(focus)
        {
            let cwd = pane.terminal.as_ref().and_then(|terminal| terminal.cwd());
            window.closed.push((placed(&pane.target, cwd), tab.name));
        }
        if window.active > index || window.active >= window.tabs.len() {
            window.active = window.active.saturating_sub(1);
        }
        if window.tabs.is_empty() { self.close_window(id) } else { Task::none() }
    }

    fn close_window(&mut self, id: window::Id) -> Task<Message> {
        if self.windows.len() == 1 {
            self.save_tabs(id);
        }
        self.windows.remove(&id);
        if self.windows.is_empty() {
            let _ = std::fs::remove_dir_all(&self.paths.runtime);
            return iced::exit();
        }
        window::close(id)
    }

    fn tabs_file(&self) -> PathBuf {
        self.paths.config.join("tabs.json")
    }

    fn saved_tabs(&self) -> Vec<(Target, Option<PathBuf>)> {
        std::fs::read(self.tabs_file()).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
    }

    fn save_tabs(&self, id: window::Id) {
        let Some(window) = self.windows.get(&id).filter(|_| self.config.restore_tabs) else { return };
        let tabs: Vec<(Target, Option<PathBuf>)> = window
            .tabs
            .iter()
            .filter_map(|tab| match &tab.content {
                Content::Panes { panes, focus } => panes.get(*focus),
                Content::Settings => None,
            })
            .map(|pane| (pane.target.clone(), pane.terminal.as_ref().and_then(|terminal| terminal.cwd())))
            .collect();
        let saved = serde_json::to_vec(&tabs).map_err(std::io::Error::other);
        if let Err(error) = saved.and_then(|text| aterm_term::config::write_private(&self.tabs_file(), &text)) {
            log::warn!("cannot remember the open tabs: {error}");
        }
    }

    /// The command still running in a tab, if there is one.
    fn busy(&self, window: &Window, tab: u64) -> Option<String> {
        let tab = window.tabs.iter().find(|open| open.id == tab)?;
        let Content::Panes { panes, .. } = &tab.content else { return None };
        panes.iter().find_map(|(_, pane)| running(pane))
    }

    // ---- Appearance and settings

    fn repaint(&mut self) {
        let dark = match self.config.theme {
            Theme::System => self.dark,
            Theme::Light => false,
            Theme::Dark => true,
        };
        let name = if dark { &self.config.dark_scheme } else { &self.config.light_scheme };
        self.scheme = Scheme::named(name, dark);
        self.look = Look::of(&self.scheme);
        self.font = font(&self.config.font);
        self.shortcuts = Shortcuts::new(&self.config.keys);
        for window in self.windows.values() {
            for tab in &window.tabs {
                if let Content::Panes { panes, .. } = &tab.content {
                    for terminal in panes.iter().filter_map(|(_, pane)| pane.terminal.as_ref()) {
                        terminal.configure(&self.config, &self.scheme);
                    }
                }
            }
        }
    }

    pub fn save(&mut self) {
        self.problem = self.config.save(&self.paths).err().map(|error| error.to_string());
        self.repaint();
    }

    fn open_settings(&mut self, id: window::Id, page: Option<settings::Page>) -> Task<Message> {
        let new = self.id();
        let Some(window) = self.windows.get_mut(&id) else { return Task::none() };
        if let Some(page) = page {
            window.settings.page = page;
        }
        match window.tabs.iter().position(|tab| matches!(tab.content, Content::Settings)) {
            Some(index) => window.active = index,
            None => {
                window.tabs.push(Tab { id: new, name: None, content: Content::Settings });
                window.active = window.tabs.len() - 1;
            }
        }
        self.show_tab(id)
    }

    // ---- Questions for the agent

    fn ask(&mut self, id: PaneId, shown: String, question: String) -> Task<Message> {
        if !self.on_yuos && !aterm_agent::ready(&self.config.ai) {
            let window = self.place(id).map(|(window, ..)| window);
            return window.map_or(Task::none(), |window| self.open_settings(window, Some(settings::Page::Ai)));
        }
        let count = self.config.ai.context_blocks;
        let number = self.id();
        let Some(terminal) = self.terminal(id) else { return Task::none() };
        let cwd = terminal.cwd();
        let (blocks, tail) = terminal.with(|screen| {
            screen.anchor = None;
            (screen.recent(count), screen.tail(80))
        });
        let blocks = blocks.into_iter().map(|(block, output)| aterm_agent::Command {
            command: block.command,
            output,
            code: block.code,
            cwd: block.cwd,
        });
        let request = aterm_agent::Question { shown, question, cwd, blocks: blocks.collect(), tail, on_yuos: self.on_yuos };
        let path = terminal.dir.join(format!("{number}.json"));
        let saved = serde_json::to_vec(&request).map_err(std::io::Error::other);
        match saved.and_then(|text| aterm_term::config::write_private(&path, &text)) {
            // The leading space keeps this out of the shell's history.
            Ok(()) => terminal.write(format!(" __aterm_ai {number}\r")),
            Err(error) => self.problem = Some(error.to_string()),
        }
        Task::none()
    }

    fn paste(&mut self, id: PaneId, text: String, sure: bool) -> Task<Message> {
        let warn = self.config.warn_on_multiline_paste && !sure;
        let Some(terminal) = self.terminal(id) else { return Task::none() };
        let bracketed = terminal.with(|screen| {
            screen.anchor = None;
            screen.term.selection = None;
            screen.term.mode().contains(TermMode::BRACKETED_PASTE)
        });
        let text = text.replace("\r\n", "\n");
        if bracketed {
            let clean = text.replace("\x1b[201~", "").replace('\n', "\r");
            terminal.write(format!("\x1b[200~{clean}\x1b[201~"));
        } else if warn && text.trim_end().contains('\n') {
            let detail: String = text.lines().take(6).collect::<Vec<_>>().join("\n");
            if let Some(window) = self.place(id).and_then(|(window, ..)| self.windows.get_mut(&window)) {
                window.question = Some(Question {
                    title: tr("Paste several lines? They run as they arrive.", "粘贴多行？粘贴后会逐行运行。").into(),
                    detail,
                    accept: tr("Paste", "粘贴"),
                    message: Message::PasteSure(id, text),
                });
            }
        } else {
            terminal.write(text.replace('\n', "\r"));
        }
        Task::none()
    }

    // ---- Everything that happens

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Ignore | Message::Opened => {}
            Message::Theme(mode) => {
                if mode != theme::Mode::None {
                    self.dark = mode == theme::Mode::Dark;
                    self.repaint();
                }
            }
            Message::Term(pane, event) => return self.term(pane, &event.0),
            Message::Act(pane, act) => return self.act(pane, act),
            Message::Do(window, action) => return self.perform(window, action),
            Message::Key(window, key, modifiers) => return self.key(window, key, modifiers),
            Message::Window(id, event) => return self.window(id, event),
            Message::Open(window, target) => {
                self.hide(window);
                let cwd = self.focused(window).and_then(|pane| pane.terminal.as_ref()).and_then(|terminal| terminal.cwd());
                self.open_tab(window, target, cwd);
                return self.show_tab(window);
            }
            Message::Select(id, tab) => {
                if let Some(window) = self.windows.get_mut(&id)
                    && let Some(index) = window.tabs.iter().position(|open| open.id == tab)
                {
                    window.active = index;
                }
            }
            Message::Close(id, tab) => {
                let busy = self.windows.get(&id).and_then(|window| self.busy(window, tab));
                if let (Some(command), Some(window)) = (busy, self.windows.get_mut(&id)) {
                    window.question = Some(Question {
                        title: tr("Close this tab? A command is still running.", "关闭标签？里面还有命令在运行。").into(),
                        detail: command,
                        accept: tr("Close", "关闭"),
                        message: Message::CloseSure(id, tab),
                    });
                } else {
                    return self.close_tab(id, tab);
                }
            }
            Message::CloseSure(id, tab) => return self.close_tab(id, tab),
            Message::CloseWindow(id) => return self.close_window(id),
            Message::Over(id, tab) => {
                if let Some(window) = self.windows.get_mut(&id) {
                    window.over = tab;
                    if let (Some(dragged), Some(over)) = (window.dragging, tab)
                        && dragged != over
                    {
                        let at = |tabs: &[Tab], id: u64| tabs.iter().position(|tab| tab.id == id);
                        if let (Some(from), Some(to)) = (at(&window.tabs, dragged), at(&window.tabs, over)) {
                            let tab = window.tabs.remove(from);
                            window.tabs.insert(to, tab);
                            window.active = to;
                        }
                    }
                }
            }
            Message::TabScroll(id, delta) => {
                // A wheel only turns up and down.
                let by = match delta {
                    iced::mouse::ScrollDelta::Lines { y, .. } => y * 60.0,
                    iced::mouse::ScrollDelta::Pixels { y, .. } => y,
                };
                return operation::scroll_by(view::tabs_id(id), AbsoluteOffset { x: -by, y: 0.0 });
            }
            Message::Drag(id, tab) => {
                if let Some(window) = self.windows.get_mut(&id) {
                    window.dragging = Some(tab);
                }
                return self.update(Message::Select(id, tab));
            }
            Message::DragEnd(id) => {
                if let Some(window) = self.windows.get_mut(&id) {
                    window.dragging = None;
                }
            }
            Message::Rename(id, text) => {
                if let Some(name) = self.windows.get_mut(&id).and_then(|window| window.renaming.as_mut()) {
                    name.1 = text;
                }
            }
            Message::RenameDone(id) => {
                if let Some(window) = self.windows.get_mut(&id)
                    && let Some((tab, name)) = window.renaming.take()
                    && let Some(tab) = window.tabs.iter_mut().find(|open| open.id == tab)
                {
                    tab.name = Some(name.trim().to_owned()).filter(|name| !name.is_empty());
                }
            }

            Message::PaneClick(id, place) => {
                if let Some(Content::Panes { focus, .. }) = self.content(id) {
                    *focus = place;
                }
            }
            Message::PaneResize(id, event) => {
                if let Some(Content::Panes { panes, .. }) = self.content(id) {
                    panes.resize(event.split, event.ratio);
                }
            }
            Message::Restart(id) => {
                let Some(pane) = self.pane(id) else { return Task::none() };
                let cwd = pane.terminal.as_ref().and_then(|terminal| terminal.cwd());
                let size = pane.terminal.as_ref().map(|terminal| terminal.size());
                let mut fresh = Pane {
                    id,
                    target: pane.target.clone(),
                    terminal: None,
                    problem: None,
                    ended: false,
                    started: Instant::now(),
                    composer: None,
                    find: None,
                };
                self.start(&mut fresh, cwd, Size::new(900.0, 560.0));
                if let (Some(size), Some(terminal)) = (size, &fresh.terminal) {
                    terminal.resize(size);
                }
                if let Some(pane) = self.pane(id) {
                    *pane = fresh;
                }
            }
            Message::PaneSure(id) => return self.close_pane(id),

            Message::Compose(id, action) => {
                if let Some(composer) = self.pane(id).and_then(|pane| pane.composer.as_mut()) {
                    composer.perform(action);
                }
            }
            Message::Send(id) => {
                let composer = self.pane(id).and_then(|pane| pane.composer.take());
                let Some((shown, question)) = composer.map(Composer::finish) else { return Task::none() };
                if question.is_empty() {
                    return Task::none();
                }
                remember(&self.paths, &question);
                return self.ask(id, shown, question);
            }
            Message::Dismiss(id) => {
                if let Some(pane) = self.pane(id) {
                    pane.composer = None;
                }
            }
            Message::Recall(id, older) => {
                let past = history(&self.paths);
                if let Some(composer) = self.pane(id).and_then(|pane| pane.composer.as_mut()) {
                    composer.recall = if older {
                        (composer.recall + 1).min(past.len())
                    } else {
                        composer.recall.saturating_sub(1)
                    };
                    let text = past.len().checked_sub(composer.recall).and_then(|at| past.get(at));
                    composer.content = text_editor::Content::with_text(text.map_or("", String::as_str));
                    composer.content.perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
                }
            }

            Message::Find(id, query) => {
                if let Some(find) = self.pane(id).and_then(|pane| pane.find.as_mut()) {
                    find.query = query;
                }
                self.search(id);
            }
            Message::FindRegex(id) => {
                if let Some(find) = self.pane(id).and_then(|pane| pane.find.as_mut()) {
                    find.regex = !find.regex;
                }
                self.search(id);
            }
            Message::FindCase(id) => {
                if let Some(find) = self.pane(id).and_then(|pane| pane.find.as_mut()) {
                    find.case = !find.case;
                }
                self.search(id);
            }
            Message::FindStep(id, older) => {
                let line = self.line();
                let Some(terminal) = self.terminal(id) else { return Task::none() };
                let height = self.height(&terminal);
                terminal.with(|screen| {
                    let Some(search) = screen.search.as_mut().filter(|search| !search.matches.is_empty()) else { return };
                    let count = search.matches.len();
                    search.current = if older { search.current + count - 1 } else { search.current + 1 } % count;
                    let target = search.matches[search.current].start().line;
                    grid::reveal(screen, height, line, target);
                });
            }
            Message::FindClose(id) => {
                if let Some(pane) = self.pane(id) {
                    pane.find = None;
                    if let Some(terminal) = &pane.terminal {
                        terminal.with(|screen| screen.search = None);
                    }
                }
            }

            Message::Pasted(id, Some(text)) if !text.is_empty() => return self.paste(id, text, false),
            Message::Pasted(..) => {}
            Message::PasteSure(id, text) => return self.paste(id, text, true),

            Message::More(id) => {
                let item = |action: Action| Some(self.item(id, action));
                let items = vec![
                    item(Action::NewWindow),
                    item(Action::Connect),
                    item(Action::Palette),
                    None,
                    item(Action::Settings),
                ];
                if let Some(window) = self.windows.get_mut(&id) {
                    let at = Point::new(window.size.width - 330.0, 42.0);
                    window.menu = Some(Menu { at, items });
                }
            }
            Message::Menu(id, message) => {
                self.hide(id);
                return self.update(*message);
            }
            Message::Hide(id) => self.hide(id),
            Message::PaletteInput(id, query) => {
                if let Some(palette) = self.windows.get_mut(&id).and_then(|window| window.palette.as_mut()) {
                    palette.query = query;
                    palette.picked = 0;
                }
            }
            Message::PaletteDone(id) => {
                let picked = self.windows.get(&id).and_then(|window| window.palette.as_ref()).map(|palette| palette.picked);
                return picked.map_or(Task::none(), |picked| self.update(Message::PalettePick(id, picked)));
            }
            Message::PalettePick(id, index) => {
                let picked = self.windows.get(&id).and_then(|window| window.palette.as_ref()).and_then(|palette| {
                    self.choices(id, palette).into_iter().nth(index)
                });
                self.hide(id);
                if let Some(item) = picked {
                    return self.update(item.message);
                }
            }
            Message::Answer(id, yes) => {
                let question = self.windows.get_mut(&id).and_then(|window| window.question.take());
                if let Some(question) = question.filter(|_| yes) {
                    return self.update(question.message);
                }
            }

            Message::Move(id) => return window::drag(id),
            Message::Resize(id, direction) => return window::drag_resize(id, direction),
            Message::Minimize(id) => return window::minimize(id, true),
            Message::Maximize(id) => {
                return window::toggle_maximize(id).chain(window::is_maximized(id).map(move |on| Message::Maximized(id, on)));
            }
            Message::Maximized(id, on) => {
                if let Some(window) = self.windows.get_mut(&id) {
                    window.maximized = on;
                }
            }
            Message::Settings(id, message) => return settings::update(self, id, message),
        }
        Task::none()
    }

    fn content(&mut self, id: window::Id) -> Option<&mut Content> {
        let window = self.windows.get_mut(&id)?;
        window.tabs.get_mut(window.active).map(|tab| &mut tab.content)
    }

    fn hide(&mut self, id: window::Id) {
        if let Some(window) = self.windows.get_mut(&id) {
            (window.menu, window.palette, window.question) = (None, None, None);
        }
    }

    fn search(&mut self, id: PaneId) {
        let line = self.line();
        let Some(terminal) = self.terminal(id) else { return };
        let height = self.height(&terminal);
        let Some(Find { query, regex, case }) = self.pane(id).and_then(|pane| pane.find.as_ref()) else { return };
        terminal.with(|screen| {
            screen.find(query, *regex, *case);
            let target = screen.search.as_ref().and_then(|search| search.matches.get(search.current)).map(|found| found.start().line);
            if let Some(target) = target {
                grid::reveal(screen, height, line, target);
            }
        });
    }

    pub fn item(&self, id: window::Id, action: Action) -> Item {
        Item {
            label: action.label().into(),
            hint: self.shortcuts.of(action).unwrap_or_default(),
            message: Message::Do(id, action),
        }
    }

    /// What the palette offers for the text typed so far.
    pub fn choices(&self, id: window::Id, palette: &Palette) -> Vec<Item> {
        let query = palette.query.trim().to_lowercase();
        let mut items = Vec::new();
        let open = |label: String, hint: &str, target: Target| Item { label, hint: hint.into(), message: Message::Open(id, target) };
        for Profile { name, target } in &self.config.profiles {
            let hint = target.title();
            items.push(open(name.clone(), if hint == *name { "" } else { &hint }, target.clone()));
        }
        if palette.connect {
            for shell in aterm_term::shell::installed() {
                items.push(open(shell.name, "", Target::Local { command: shell.program, args: shell.args, cwd: None }));
            }
        } else {
            let hidden = [Action::Palette];
            items.extend(Action::ALL.iter().filter(|action| !hidden.contains(action)).map(|action| self.item(id, *action)));
        }
        items.retain(|item| query.is_empty() || item.label.to_lowercase().contains(&query) || item.hint.to_lowercase().contains(&query));
        let typed = Target::parse(&palette.query).filter(|target| palette.connect && !matches!(target, Target::Local { .. }));
        if let Some(target) = typed {
            let label = format!("{} {}", tr("Connect to", "连接到"), target.title());
            items.insert(0, open(label, "↵", target));
        }
        items
    }

    fn term(&mut self, id: PaneId, event: &TermEvent) -> Task<Message> {
        match event {
            TermEvent::Wake => {
                if let Some(terminal) = self.terminal(id) {
                    terminal.with(|screen| screen.refresh_search());
                }
            }
            TermEvent::Copy(text) => return clipboard::write(text.clone()),
            TermEvent::Paste(format) => {
                let (terminal, format) = (self.terminal(id), format.clone());
                return clipboard::read().map(move |text| {
                    if let (Some(terminal), Some(text)) = (&terminal, text) {
                        terminal.write(format(&text));
                    }
                    Message::Ignore
                });
            }
            TermEvent::Bell => {
                if let Some((window, ..)) = self.place(id)
                    && self.windows.get(&window).is_some_and(|window| !window.focused)
                {
                    return window::request_user_attention(window, Some(window::UserAttention::Informational));
                }
            }
            TermEvent::Notify(text) => self.notify(id, text.clone()),
            TermEvent::Finished(block) => {
                let block = self.terminal(id).and_then(|terminal| terminal.with(|screen| screen.blocks.get(block).cloned()));
                if let Some(block) = block.filter(|block| block.took.is_some_and(|took| took >= Duration::from_secs(10))) {
                    let done = if block.code == Some(0) { tr("Finished", "已完成") } else { tr("Failed", "失败") };
                    self.notify(id, format!("{done}: {}", block.command));
                }
            }
            TermEvent::Exited(code) => {
                let Some(pane) = self.pane(id) else { return Task::none() };
                // Keep what it said when a connection dropped or nothing ever ran.
                let remote = !matches!(pane.target, Target::Local { .. });
                let failed = pane.started.elapsed() < Duration::from_secs(3);
                if (remote || failed) && *code != Some(0) {
                    pane.ended = true;
                    pane.composer = None;
                } else {
                    return self.close_pane(id);
                }
            }
        }
        Task::none()
    }

    fn notify(&self, id: PaneId, text: String) {
        let seen = self.place(id).and_then(|(window, ..)| self.windows.get(&window)).is_some_and(|window| window.focused);
        if seen || !self.config.notify {
            return;
        }
        let id = self.host.id;
        std::thread::spawn(move || {
            let mut notice = notify_rust::Notification::new();
            notice.appname("ATerm").summary("ATerm").body(&text);
            #[cfg(target_os = "linux")]
            notice.icon(id).hint(notify_rust::Hint::DesktopEntry(id.into()));
            #[cfg(not(target_os = "linux"))]
            let _ = id;
            if let Err(error) = notice.show() {
                log::warn!("cannot show a notification: {error}");
            }
        });
    }

    fn act(&mut self, id: PaneId, act: Act) -> Task<Message> {
        let Some((window, tab, place)) = self.place(id) else { return Task::none() };
        match act {
            Act::Focus => {
                if let Some(state) = self.windows.get_mut(&window)
                    && let Some(Content::Panes { focus, .. }) = state.tabs.get_mut(tab).map(|tab| &mut tab.content)
                {
                    *focus = place;
                }
            }
            Act::Ask(text) => {
                if let Some(pane) = self.pane(id) {
                    pane.composer = Some(Composer {
                        content: text_editor::Content::with_text(&text),
                        ..Composer::default()
                    });
                    if let Some(composer) = &mut pane.composer {
                        composer.content.perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
                    }
                    return operation::focus(view::composer_id(id));
                }
            }
            Act::Explain(number) => {
                let Some(terminal) = self.terminal(id) else { return Task::none() };
                let Some((free, failed, output)) = terminal.with(|screen| {
                    let block = screen.blocks.get(&number)?.clone();
                    Some((screen.at_empty_prompt(), block, screen.output_text(number)))
                }) else {
                    return Task::none();
                };
                if free {
                    let shown = format!("{} {}", failed.command, tr("— what went wrong?", "为什么失败了？"));
                    let tail: String = output.unwrap_or_default().chars().rev().take(6000).collect::<Vec<_>>().into_iter().rev().collect();
                    let question = format!(
                        "{}\n\n$ {}\n{tail}\n[exit {}]",
                        tr("Why did this command fail, and how do I fix it?", "这条命令为什么失败了，怎么修好？"),
                        failed.command,
                        failed.code.unwrap_or_default(),
                    );
                    return self.ask(id, shown, question);
                }
            }
            Act::Menu(at) => {
                let selected = self.terminal(id).is_some_and(|terminal| {
                    terminal.with(|screen| screen.term.selection.as_ref().is_some_and(|selection| !selection.is_empty()))
                });
                let mut items = Vec::new();
                if selected {
                    items.push(Some(self.item(window, Action::Copy)));
                }
                items.extend([Some(self.item(window, Action::Paste)), Some(self.item(window, Action::SelectAll)), None]);
                items.extend([Action::Find, Action::Clear].map(|action| Some(self.item(window, action))));
                items.push(None);
                items.extend([Action::SplitRight, Action::SplitDown, Action::CloseTab].map(|action| Some(self.item(window, action))));
                if let Some(window) = self.windows.get_mut(&window) {
                    window.menu = Some(Menu { at, items });
                }
            }
            Act::Copy(text) => return clipboard::write(text),
            Act::Paste => return clipboard::read().map(move |text| Message::Pasted(id, text)),
            Act::PastePrimary => return clipboard::read_primary().map(move |text| Message::Pasted(id, text)),
            Act::Open(address) => {
                if let Err(error) = open::that_detached(&address) {
                    self.problem = Some(error.to_string());
                }
            }
            Act::Drop(path) => {
                let path = path.to_string_lossy();
                let plain = path.chars().all(|letter| letter.is_alphanumeric() || "/._-+:\\".contains(letter));
                let text = if plain { format!("{path} ") } else { format!("'{}' ", path.replace('\'', "'\\''")) };
                return self.paste(id, text, true);
            }
        }
        Task::none()
    }

    fn window(&mut self, id: window::Id, event: window::Event) -> Task<Message> {
        let Some(window) = self.windows.get_mut(&id) else { return Task::none() };
        match event {
            window::Event::Resized(size) | window::Event::Opened { size, .. } => {
                window.size = size;
                let maximized = window::is_maximized(id).map(move |on| Message::Maximized(id, on));
                return Task::batch([maximized, self.show_tab(id)]);
            }
            window::Event::Focused => {
                window.focused = true;
                return window::is_maximized(id).map(move |on| Message::Maximized(id, on));
            }
            window::Event::Unfocused => {
                window.focused = false;
                window.dragging = None;
            }
            window::Event::CloseRequested => {
                let busy = window.tabs.iter().find_map(|tab| match &tab.content {
                    Content::Panes { panes, .. } => panes.iter().find_map(|(_, pane)| running(pane)),
                    Content::Settings => None,
                });
                if let Some(command) = busy {
                    window.question = Some(Question {
                        title: tr("Close this window? A command is still running.", "关闭窗口？里面还有命令在运行。").into(),
                        detail: command,
                        accept: tr("Close", "关闭"),
                        message: Message::CloseWindow(id),
                    });
                } else {
                    return self.close_window(id);
                }
            }
            window::Event::Closed => return self.close_window(id),
            _ => {}
        }
        Task::none()
    }

    fn key(&mut self, id: window::Id, key: Key, modifiers: Modifiers) -> Task<Message> {
        let Some(window) = self.windows.get_mut(&id) else { return Task::none() };
        if window.settings.recording.is_some() && matches!(window.tabs.get(window.active).map(|tab| &tab.content), Some(Content::Settings)) {
            return settings::record(self, id, &key, modifiers);
        }
        if window.question.is_some() {
            return match key.as_ref() {
                Key::Named(Named::Enter) => self.update(Message::Answer(id, true)),
                Key::Named(Named::Escape) => self.update(Message::Answer(id, false)),
                _ => Task::none(),
            };
        }
        if key == Key::Named(Named::Escape) {
            if window.menu.is_some() || window.palette.is_some() || window.renaming.is_some() {
                window.renaming = None;
                self.hide(id);
                return Task::none();
            }
            let find = self.focused(id).filter(|pane| pane.find.is_some()).map(|pane| pane.id);
            return find.map_or(Task::none(), |pane| self.update(Message::FindClose(pane)));
        }
        if let Some(palette) = self.windows.get(&id).and_then(|window| window.palette.as_ref()) {
            let count = self.choices(id, palette).len().max(1);
            let step = match key.as_ref() {
                Key::Named(Named::ArrowDown) => 1,
                Key::Named(Named::ArrowUp) => count - 1,
                _ => 0,
            };
            if let Some(palette) = self.windows.get_mut(&id).and_then(|window| window.palette.as_mut())
                && step > 0
            {
                palette.picked = (palette.picked + step) % count;
                return operation::scroll_to(view::PALETTE, AbsoluteOffset {
                    x: Some(0.0),
                    y: Some((palette.picked as f32 - 5.0).max(0.0) * 34.0),
                });
            }
        }
        if key == Key::Named(Named::Enter)
            && let Some(ended) = self.focused(id).filter(|pane| pane.ended).map(|pane| pane.id)
        {
            return self.update(Message::Restart(ended));
        }
        match self.shortcuts.find(&key, modifiers) {
            Some(action) => self.perform(id, action),
            None => Task::none(),
        }
    }

    fn show_tab(&self, id: window::Id) -> Task<Message> {
        let Some(window) = self.windows.get(&id) else { return Task::none() };
        let x = view::tab_offset(window);
        operation::scroll_to(view::tabs_id(id), AbsoluteOffset { x: Some(x), y: None })
    }

    fn perform(&mut self, id: window::Id, action: Action) -> Task<Message> {
        let place = |app: &Self| app.windows.get(&id).map(view::tab_offset);
        let before = place(self);
        let task = self.act_on(id, action);
        if place(self) == before { task } else { Task::batch([task, self.show_tab(id)]) }
    }

    fn act_on(&mut self, id: window::Id, action: Action) -> Task<Message> {
        self.hide(id);
        let line = self.line();
        let pane = self.focused(id).map(|pane| pane.id);
        let terminal = self.focused(id).and_then(|pane| pane.terminal.clone());
        let Some(window) = self.windows.get_mut(&id) else { return Task::none() };
        let count = window.tabs.len().max(1);
        let scroll = |app: &Self, pages: f32| {
            if let Some(terminal) = &terminal {
                let height = app.height(terminal);
                terminal.with(|screen| grid::scroll(screen, height, line, pages));
            }
        };
        match action {
            Action::NewTab => {
                let cwd = terminal.as_ref().and_then(|terminal| terminal.cwd());
                self.open_tab(id, Target::default(), cwd);
            }
            Action::NewWindow => {
                let (window, open) = self.open_window();
                self.open_tab(window, Target::default(), terminal.as_ref().and_then(|terminal| terminal.cwd()));
                return open;
            }
            Action::CloseTab => {
                let tab = window.tabs.get(window.active).map(|tab| tab.id);
                if let Some(Content::Panes { panes, focus }) = window.tabs.get(window.active).map(|tab| &tab.content)
                    && panes.len() > 1
                    && let Some(pane) = panes.get(*focus)
                {
                    let (command, pane) = (running(pane), pane.id);
                    let Some(command) = command else { return self.close_pane(pane) };
                    window.question = Some(Question {
                        title: tr("Close this pane? A command is still running.", "关闭这个分屏？里面还有命令在运行。").into(),
                        detail: command,
                        accept: tr("Close", "关闭"),
                        message: Message::PaneSure(pane),
                    });
                } else if let Some(tab) = tab {
                    return self.update(Message::Close(id, tab));
                }
            }
            Action::ReopenTab => {
                if let Some((target, name)) = window.closed.pop() {
                    self.open_tab(id, target, None);
                    if let Some(window) = self.windows.get_mut(&id) {
                        window.tabs[window.active].name = name;
                    }
                }
            }
            Action::RenameTab => {
                if let Some(tab) = window.tabs.get(window.active) {
                    window.renaming = Some((tab.id, tab.title()));
                    return Task::batch([operation::focus(view::RENAME), operation::select_all(view::RENAME)]);
                }
            }
            Action::NextTab => window.active = (window.active + 1) % count,
            Action::PreviousTab => window.active = (window.active + count - 1) % count,
            Action::MoveTabLeft if window.active > 0 => {
                window.tabs.swap(window.active, window.active - 1);
                window.active -= 1;
            }
            Action::MoveTabRight if window.active + 1 < window.tabs.len() => {
                window.tabs.swap(window.active, window.active + 1);
                window.active += 1;
            }
            Action::MoveTabLeft | Action::MoveTabRight => {}
            Action::Tab(number) => {
                let index = if number == 9 { count } else { number as usize };
                if index <= window.tabs.len() {
                    window.active = index - 1;
                }
            }
            Action::SplitRight | Action::SplitDown => {
                let axis = if action == Action::SplitRight { pane_grid::Axis::Vertical } else { pane_grid::Axis::Horizontal };
                let Some(source) = self.focused(id) else { return Task::none() };
                let target = match &source.target {
                    // A split of a tab that ran one program gets a shell.
                    Target::Local { command, .. } if aterm_term::shell::kind(command) == aterm_term::shell::Kind::Other => {
                        Target::default()
                    }
                    target => target.clone(),
                };
                let cwd = terminal.as_ref().and_then(|terminal| terminal.cwd());
                let pane = self.open_pane(target, cwd, Size::new(480.0, 400.0));
                if let Some(Content::Panes { panes, focus }) = self.content(id)
                    && let Some((place, _)) = panes.split(axis, *focus, pane)
                {
                    *focus = place;
                }
            }
            Action::PaneLeft | Action::PaneRight | Action::PaneUp | Action::PaneDown => {
                let direction = match action {
                    Action::PaneLeft => pane_grid::Direction::Left,
                    Action::PaneRight => pane_grid::Direction::Right,
                    Action::PaneUp => pane_grid::Direction::Up,
                    _ => pane_grid::Direction::Down,
                };
                if let Some(Content::Panes { panes, focus }) = self.content(id)
                    && let Some(place) = panes.adjacent(*focus, direction)
                {
                    *focus = place;
                }
            }
            Action::PaneMaximize => {
                if let Some(Content::Panes { panes, focus }) = self.content(id) {
                    if panes.maximized().is_some() { panes.restore() } else { panes.maximize(*focus) }
                }
            }
            Action::Palette | Action::Connect => {
                window.palette = Some(Palette { query: String::new(), connect: action == Action::Connect, picked: 0 });
                return operation::focus(view::SEARCH);
            }
            Action::Settings => return self.open_settings(id, None),
            Action::Copy => {
                let text = terminal.and_then(|terminal| terminal.with(|screen| screen.term.selection_to_string()));
                if let Some(text) = text.filter(|text| !text.is_empty()) {
                    return clipboard::write(text);
                }
            }
            Action::Paste => {
                if let Some(pane) = pane {
                    return clipboard::read().map(move |text| Message::Pasted(pane, text));
                }
            }
            Action::SelectAll => {
                if let Some(terminal) = terminal {
                    terminal.with(|screen| {
                        let start = Cell::new(screen.term.grid().topmost_line(), Column(0));
                        let end = Cell::new(screen.last_line(), screen.term.grid().last_column());
                        let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
                        selection.update(end, Side::Right);
                        screen.term.selection = Some(selection);
                    });
                }
            }
            Action::Find => {
                if let Some(pane) = pane {
                    if let Some(pane) = self.pane(pane) {
                        pane.find.get_or_insert(Find { query: String::new(), regex: false, case: false });
                    }
                    return Task::batch([operation::focus(view::FIND), operation::select_all(view::FIND)]);
                }
            }
            Action::Clear => {
                if let Some(terminal) = terminal {
                    terminal.with(|screen| {
                        screen.anchor = None;
                        screen.term.grid_mut().clear_history();
                    });
                    terminal.write(b"\x0c".to_vec());
                }
            }
            Action::ZoomIn | Action::ZoomOut | Action::ZoomReset => {
                let size = match action {
                    Action::ZoomIn => self.config.font_size + 1.0,
                    Action::ZoomOut => self.config.font_size - 1.0,
                    _ => Config::default().font_size,
                };
                self.config.font_size = size.clamp(8.0, 40.0);
                self.save();
            }
            Action::PreviousCommand | Action::NextCommand => {
                if let Some(terminal) = &terminal {
                    let height = self.height(terminal);
                    terminal.with(|screen| grid::step(screen, height, line, action == Action::NextCommand));
                }
            }
            Action::PageUp => scroll(self, 1.0),
            Action::PageDown => scroll(self, -1.0),
            Action::Top => scroll(self, 1e6),
            Action::Bottom => {
                if let Some(terminal) = &terminal {
                    terminal.with(|screen| screen.anchor = None);
                }
            }
            Action::Fullscreen => {
                window.fullscreen = !window.fullscreen;
                let mode = if window.fullscreen { window::Mode::Fullscreen } else { window::Mode::Windowed };
                return window::set_mode(id, mode);
            }
        }
        Task::none()
    }
}

/// The same target, remembering where its shell was.
fn placed(target: &Target, at: Option<PathBuf>) -> Target {
    match target {
        Target::Local { command, args, cwd } => {
            Target::Local { command: command.clone(), args: args.clone(), cwd: at.or_else(|| cwd.clone()) }
        }
        target => target.clone(),
    }
}

fn running(pane: &Pane) -> Option<String> {
    pane.terminal.as_ref()?.with(|screen| {
        let command = screen.running().map(|block| block.command.clone());
        screen.is_running().then(|| command.unwrap_or_else(|| "@".into()))
    })
}

fn font(name: &str) -> Font {
    static NAMES: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();
    let mut names = NAMES.get_or_init(Mutex::default).lock().unwrap();
    // Font names live as long as the program; there are only ever a few.
    let name = *names.entry(name.trim().to_owned()).or_insert_with_key(|name| name.clone().leak());
    if name.is_empty() { Font::MONOSPACE } else { Font::with_name(name) }
}

impl Tab {
    pub fn title(&self) -> String {
        if let Some(name) = &self.name {
            return name.clone();
        }
        let Content::Panes { panes, focus } = &self.content else {
            return tr("Settings", "设置").into();
        };
        panes.get(*focus).map(Pane::title).unwrap_or_default()
    }
}

impl Pane {
    pub fn title(&self) -> String {
        let Some(terminal) = self.terminal.as_ref() else { return self.target.title() };
        let (command, told) =
            terminal.with(|screen| (screen.running().map(|block| block.command.clone()), screen.title()));
        if let Some(command) = command.filter(|command| !command.is_empty()) {
            return command.lines().next().unwrap_or_default().into();
        }
        if !matches!(self.target, Target::Local { .. }) {
            return self.target.title();
        }
        if !terminal.integrated {
            let own = self.target.title();
            return told.unwrap_or(if own.is_empty() { "sh".into() } else { own });
        }
        match terminal.cwd() {
            Some(dir) if Some(&dir) == home().as_ref() => "~".into(),
            Some(dir) => dir.file_name().map_or_else(|| dir.display().to_string(), |name| name.to_string_lossy().into_owned()),
            None => "~".into(),
        }
    }
}

fn home() -> Option<PathBuf> {
    std::env::home_dir()
}

impl Composer {
    fn perform(&mut self, action: text_editor::Action) {
        if let text_editor::Action::Edit(text_editor::Edit::Paste(text)) = &action {
            let lines = text.trim_end().lines().count();
            if lines > 5 || text.chars().count() > 600 {
                let number = self.pasted.len() + 1;
                let name = format!("[{} {number}: {lines} {}]", tr("Pasted", "粘贴"), tr("lines", "行"));
                self.pasted.push((name.clone(), text.to_string()));
                self.content.perform(text_editor::Action::Edit(text_editor::Edit::Paste(Arc::new(name))));
                return;
            }
        }
        self.content.perform(action);
    }

    /// What the card shows, and what the agent reads.
    fn finish(self) -> (String, String) {
        let shown = self.content.text().trim().to_owned();
        let mut question = shown.clone();
        for (name, text) in &self.pasted {
            question = question.replace(name.as_str(), text);
        }
        (shown, question)
    }
}

fn history(paths: &Paths) -> Vec<String> {
    let text = std::fs::read(paths.config.join("questions.json")).unwrap_or_default();
    serde_json::from_slice(&text).unwrap_or_default()
}

fn remember(paths: &Paths, question: &str) {
    let mut past = history(paths);
    past.retain(|old| old != question);
    past.push(question.to_owned());
    let from = past.len().saturating_sub(100);
    let saved = serde_json::to_vec(&past[from..]).map_err(std::io::Error::other);
    if let Err(error) = saved.and_then(|text| aterm_term::config::write_private(&paths.config.join("questions.json"), &text)) {
        log::warn!("cannot remember the question: {error}");
    }
}
