//! One terminal: the grid, the commands that were run in it, and the thread
//! that keeps both up to date.

use std::{
    collections::{HashMap, hash_map::RandomState},
    hash::{BuildHasher, Hasher},
    io::{self, Read},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use alacritty_terminal::{
    event::{Event as GridEvent, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point},
    sync::FairMutex,
    term::{Config as GridConfig, Osc52, Term, TermMode, cell::Cell, search::Match, search::RegexIter, search::RegexSearch},
    vte::ansi::{self, CursorStyle, NamedColor, Processor},
};

use crate::{
    config::{Config, CursorShape, Target},
    filter::{Filter, Piece},
    scheme::Scheme,
    session::{self, Control, Host, Session, Size},
};

/// What the window has to react to.
pub enum Event {
    /// Something changed on screen.
    Wake,
    Bell,
    Copy(String),
    /// A program asks for the clipboard; the reply goes back to it.
    Paste(Arc<dyn Fn(&str) -> String + Send + Sync>),
    Notify(String),
    Finished(u32),
    Exited(Option<i32>),
}

pub type Listener = Arc<dyn Fn(Event) + Send + Sync>;

/// One command and how it went.
#[derive(Clone, Debug)]
pub struct Block {
    pub command: String,
    pub cwd: Option<PathBuf>,
    pub started: Instant,
    pub took: Option<Duration>,
    pub code: Option<i32>,
}

/// What a row of the grid belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Prompt(u32),
    /// The question at the top of the agent's card.
    Head(u32),
    Answer(u32),
    /// The agent waits for a decision; the kind says which buttons it takes.
    Ask(u32, Ask),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Run,
    Edit,
    Plan,
    Visit,
}

impl Mark {
    fn uri(self) -> String {
        match self {
            Self::Prompt(id) => format!("aterm:p/{id}"),
            Self::Head(id) => format!("aterm:h/{id}"),
            Self::Answer(id) => format!("aterm:a/{id}"),
            Self::Ask(id, Ask::Run) => format!("aterm:r/{id}"),
            Self::Ask(id, Ask::Edit) => format!("aterm:e/{id}"),
            Self::Ask(id, Ask::Plan) => format!("aterm:l/{id}"),
            Self::Ask(id, Ask::Visit) => format!("aterm:v/{id}"),
        }
    }

    pub fn of(cell: &Cell) -> Option<Self> {
        let link = cell.hyperlink()?;
        let (kind, id) = link.uri().strip_prefix("aterm:")?.split_once('/')?;
        let id = id.parse().ok()?;
        Some(match kind {
            "p" => Self::Prompt(id),
            "h" => Self::Head(id),
            "a" => Self::Answer(id),
            "r" => Self::Ask(id, Ask::Run),
            "e" => Self::Ask(id, Ask::Edit),
            "l" => Self::Ask(id, Ask::Plan),
            "v" => Self::Ask(id, Ask::Visit),
            _ => return None,
        })
    }

    /// Rows with the same id share a card, whatever they are asking.
    pub fn answer(self) -> Option<u32> {
        match self {
            Self::Head(id) | Self::Answer(id) | Self::Ask(id, _) => Some(id),
            Self::Prompt(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// No prompt was ever reported.
    Unknown,
    Prompt,
    Running,
}

/// Answers what programs ask of their terminal.
#[derive(Clone)]
pub struct Proxy {
    writer: mpsc::Sender<Vec<u8>>,
    listener: Listener,
    scheme: Arc<Mutex<Scheme>>,
    size: Arc<Mutex<Size>>,
    title: Arc<Mutex<Option<String>>>,
}

impl EventListener for Proxy {
    fn send_event(&self, event: GridEvent) {
        let write = |text: String| {
            let _ = self.writer.send(text.into_bytes());
        };
        match event {
            GridEvent::PtyWrite(text) => write(text),
            GridEvent::Title(title) => *self.title.lock().unwrap() = Some(title).filter(|title| !title.is_empty()),
            GridEvent::ResetTitle => *self.title.lock().unwrap() = None,
            GridEvent::ClipboardStore(_, text) => (self.listener)(Event::Copy(text)),
            GridEvent::ClipboardLoad(_, format) => (self.listener)(Event::Paste(format)),
            GridEvent::ColorRequest(index, format) => {
                let scheme = self.scheme.lock().unwrap();
                let color = match index {
                    0..=255 => scheme.indexed(index as u8),
                    index if index == NamedColor::Background as usize => scheme.background,
                    index if index == NamedColor::Cursor as usize => scheme.cursor,
                    _ => scheme.foreground,
                };
                write(format(ansi::Rgb { r: color.0, g: color.1, b: color.2 }));
            }
            GridEvent::TextAreaSizeRequest(format) => {
                let size = *self.size.lock().unwrap();
                write(format(WindowSize {
                    num_lines: size.rows,
                    num_cols: size.cols,
                    cell_width: size.cell.0,
                    cell_height: size.cell.1,
                }));
            }
            GridEvent::Bell => (self.listener)(Event::Bell),
            _ => {}
        }
    }
}

struct Dim(Size);

impl Dimensions for Dim {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        self.0.rows as usize
    }
    fn columns(&self) -> usize {
        self.0.cols as usize
    }
}

pub struct Search {
    regex: RegexSearch,
    pub matches: Vec<Match>,
    pub current: usize,
}

pub struct State {
    pub term: Term<Proxy>,
    parser: Processor,
    filter: Filter,
    token: String,
    phase: Phase,
    /// The prompt on screen now, or the command it started.
    block: u32,
    answers: u32,
    region: Option<Mark>,
    pub blocks: HashMap<u32, Block>,
    pub cwd: Option<PathBuf>,
    pub search: Option<Search>,
    /// The row at the top of a view scrolled away from the bottom, and how much
    /// of it is hidden.
    pub anchor: Option<(Line, f32)>,
    title: Arc<Mutex<Option<String>>>,
}

impl State {
    /// Keep a scrolled view on the same rows while new ones arrive below.
    pub fn hold_anchor(&mut self) {
        let offset = self.term.grid().display_offset() as i32;
        match &mut self.anchor {
            Some((line, _)) => {
                *line = (*line - (offset - 1).max(0) as usize).max(self.term.grid().topmost_line());
                self.term.scroll_display(Scroll::Delta(1 - offset));
            }
            None if offset > 0 => self.term.scroll_display(Scroll::Bottom),
            None => {}
        }
    }

    fn feed(&mut self, bytes: &[u8], listener: &Listener) {
        let mut filter = std::mem::take(&mut self.filter);
        filter.feed(bytes, |piece| match piece {
            Piece::Bytes(bytes) => self.parser.advance(&mut self.term, bytes),
            Piece::Osc(body) => self.osc(body, listener),
        });
        self.filter = filter;
    }

    fn osc(&mut self, body: &[u8], listener: &Listener) {
        let text = String::from_utf8_lossy(body);
        let (number, rest) = text.split_once(';').unwrap_or((&text, ""));
        match number {
            "133" => self.command_mark(rest, listener),
            "7" => {
                let path = rest.strip_prefix("file://").and_then(|rest| rest.find('/').map(|at| &rest[at..]));
                if let Some(path) = path {
                    let path = decode(path);
                    let windows = cfg!(windows) && path.as_bytes().get(2) == Some(&b':');
                    self.cwd = Some(PathBuf::from(if windows { &path[1..] } else { &path }));
                }
            }
            "8" => {
                let uri = rest.split_once(';').map_or("", |(_, uri)| uri);
                if uri.is_empty() {
                    self.link(self.region);
                } else if !uri.starts_with("aterm:") {
                    self.raw(format!("\x1b]8;{rest}\x1b\\").as_bytes());
                }
            }
            // ConEmu's progress reports share this number; they are not messages.
            "9" if rest.starts_with(|first: char| first.is_ascii_digit()) => {}
            "9" => listener(Event::Notify(rest.into())),
            "777" => {
                if let Some(message) = rest.strip_prefix("notify;") {
                    listener(Event::Notify(message.replace(';', "\n")));
                }
            }
            "1337" => {
                if let Some(path) = rest.strip_prefix("CurrentDir=") {
                    self.cwd = Some(PathBuf::from(path));
                }
            }
            "7700" => {
                if let Some(command) = rest.strip_prefix(&self.token).and_then(|rest| rest.strip_prefix(';')) {
                    self.agent_mark(&command.to_owned());
                }
            }
            _ => {}
        }
    }

    fn command_mark(&mut self, mark: &str, listener: &Listener) {
        match mark.as_bytes().first() {
            Some(b'A') => {
                // Drawn again in place it is still the same prompt.
                let again = self.phase == Phase::Prompt
                    && self.input().is_none_or(|input| input.line == self.term.grid().cursor.point.line);
                if !again {
                    self.phase = Phase::Prompt;
                    self.block += 1;
                }
                if self.term.grid().cursor.point.column != Column(0) {
                    self.raw(b"\r\n");
                }
                self.region = Some(Mark::Prompt(self.block));
                self.link(self.region);
            }
            Some(b'B') => {
                self.region = None;
                self.link(None);
            }
            Some(b'C') if self.phase == Phase::Prompt => {
                let command = self.typed().unwrap_or_default();
                self.phase = Phase::Running;
                self.blocks.insert(self.block, Block {
                    command,
                    cwd: self.cwd.clone(),
                    started: Instant::now(),
                    took: None,
                    code: None,
                });
            }
            Some(b'D') => {
                self.region = None;
                self.link(None);
                if self.phase == Phase::Running {
                    self.phase = Phase::Unknown;
                    if let Some(block) = self.blocks.get_mut(&self.block) {
                        block.took = Some(block.started.elapsed());
                        block.code = mark.get(2..).and_then(|code| code.trim().parse().ok());
                        listener(Event::Finished(self.block));
                    }
                }
            }
            _ => {}
        }
    }

    fn agent_mark(&mut self, command: &str) {
        match command {
            "begin" => {
                self.answers += 1;
                self.erase_prompt();
                self.region = Some(Mark::Head(self.answers));
            }
            "answer" => self.region = Some(Mark::Answer(self.answers)),
            "run" => self.region = Some(Mark::Ask(self.answers, Ask::Run)),
            "edit" => self.region = Some(Mark::Ask(self.answers, Ask::Edit)),
            "plan" => self.region = Some(Mark::Ask(self.answers, Ask::Plan)),
            "visit" => self.region = Some(Mark::Ask(self.answers, Ask::Visit)),
            _ => self.region = None,
        }
        self.link(self.region);
    }

    /// The agent's card takes the place of the prompt that called it.
    fn erase_prompt(&mut self) {
        let cursor = self.term.grid().cursor.point.line;
        let mark = Some(Mark::Prompt(self.block));
        let mut top = None;
        let mut line = cursor;
        while line >= Line(0) && cursor.0 - line.0 < 12 {
            if self.mark(line) == mark {
                top = Some(line);
            } else if top.is_some() {
                break;
            }
            line -= 1;
        }
        if let Some(top) = top {
            self.raw(format!("\x1b[{};1H\x1b[J", top.0 + 1).as_bytes());
        }
        self.blocks.remove(&self.block);
    }

    fn raw(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    fn link(&mut self, mark: Option<Mark>) {
        let uri = mark.map(Mark::uri).unwrap_or_default();
        self.raw(format!("\x1b]8;;{uri}\x1b\\").as_bytes());
    }

    pub fn mark(&self, line: Line) -> Option<Mark> {
        Mark::of(&self.term.grid()[line][Column(0)])
    }

    /// The cell right after the prompt, where typing begins.
    fn input(&self) -> Option<Point> {
        let grid = self.term.grid();
        let mark = Some(Mark::Prompt(self.block));
        let mut line = grid.cursor.point.line;
        for _ in 0..50 {
            let last = (0..grid.columns()).rev().find(|column| Mark::of(&grid[line][Column(*column)]) == mark);
            if let Some(column) = last {
                return Some(Point::new(line, Column(column + 1)));
            }
            line -= 1;
            if line < grid.topmost_line() {
                break;
            }
        }
        None
    }

    fn typed(&self) -> Option<String> {
        let grid = self.term.grid();
        let start = self.input()?;
        let cursor = grid.cursor.point;
        let end = if cursor.column == Column(0) {
            Point::new(cursor.line - 1, grid.last_column())
        } else {
            Point::new(cursor.line, cursor.column - 1)
        };
        (start <= end && start.column < grid.columns())
            .then(|| self.term.bounds_to_string(start, end).trim().to_owned())
    }

    /// Whether the cursor sits at a prompt with nothing typed yet.
    pub fn at_empty_prompt(&self) -> bool {
        self.phase == Phase::Prompt
            && !self.term.mode().contains(TermMode::ALT_SCREEN)
            && self.input() == Some(self.term.grid().cursor.point)
    }

    /// The first row of the prompt on screen.
    pub fn prompt_line(&self) -> Option<Line> {
        let mut line = self.input()?.line;
        while line > self.term.grid().topmost_line() && self.mark(line - 1) == Some(Mark::Prompt(self.block)) {
            line -= 1;
        }
        Some(line)
    }

    pub fn is_running(&self) -> bool {
        self.phase == Phase::Running
    }

    /// The command that runs now, unless that is the agent.
    pub fn running(&self) -> Option<&Block> {
        (self.phase == Phase::Running).then(|| self.blocks.get(&self.block)).flatten()
    }

    /// How the last finished command ended.
    pub fn last_code(&self) -> Option<i32> {
        let last = self.blocks.iter().filter(|(_, block)| block.code.is_some()).max_by_key(|(id, _)| **id);
        last.and_then(|(_, block)| block.code)
    }

    pub fn title(&self) -> Option<String> {
        self.title.lock().unwrap().clone()
    }

    /// The last row that has anything on it, counting the cursor.
    pub fn last_line(&self) -> Line {
        let grid = self.term.grid();
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            return grid.bottommost_line();
        }
        let mut line = grid.bottommost_line();
        while line > grid.cursor.point.line && line > Line(0) && blank(&grid[line][..]) {
            line -= 1;
        }
        line
    }

    fn rows(&self, from: Line, to: Line) -> String {
        if from > to {
            return String::new();
        }
        let end = Point::new(to, self.term.grid().last_column());
        self.term.bounds_to_string(Point::new(from, Column(0)), end).trim_end().to_owned()
    }

    /// The rows a command printed, from below its prompt to the next one.
    fn output(&self, id: u32) -> Option<(Line, Line)> {
        let grid = self.term.grid();
        let bottom = self.last_line();
        let mut end = bottom;
        let mut line = bottom;
        loop {
            match self.mark(line) {
                Some(Mark::Prompt(found)) if found == id => {
                    let command = self.blocks.get(&id).map_or(0, |block| block.command.lines().count().max(1) - 1);
                    let mut first: Line = line + (1 + command);
                    // A long command wraps onto rows of its own.
                    while first <= end && grid[first - 1_usize][grid.last_column()].flags.contains(WRAPS) {
                        first += 1;
                    }
                    return Some((first, end));
                }
                Some(Mark::Prompt(_)) => end = line - 1,
                _ => {}
            }
            if line == grid.topmost_line() {
                return None;
            }
            line -= 1;
        }
    }

    pub fn output_text(&self, id: u32) -> Option<String> {
        let (from, to) = self.output(id)?;
        Some(self.rows(from, to))
    }

    /// The most recent finished commands, oldest first.
    pub fn recent(&self, count: usize) -> Vec<(Block, String)> {
        let mut ids: Vec<u32> = self.blocks.keys().copied().collect();
        ids.sort_unstable();
        ids.iter()
            .rev()
            .filter_map(|id| Some((self.blocks[id].clone(), self.output_text(*id)?)))
            .take(count)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    }

    pub fn tail(&self, lines: i32) -> String {
        let bottom = self.last_line();
        self.rows((bottom - lines as usize).max(self.term.grid().topmost_line()), bottom)
    }

    pub fn find(&mut self, query: &str, regex: bool, case: bool) {
        if query.is_empty() {
            self.search = None;
            return;
        }
        let pattern = if regex { query.to_owned() } else { escape(query) };
        let pattern = if case { format!("(?-i){pattern}") } else { format!("(?i){pattern}") };
        self.search = RegexSearch::new(&pattern).ok().map(|regex| Search { regex, matches: Vec::new(), current: 0 });
        self.refresh_search();
        if let Some(search) = &mut self.search {
            search.current = search.matches.len().saturating_sub(1);
        }
    }

    pub fn refresh_search(&mut self) {
        let Some(mut search) = self.search.take() else { return };
        let grid = self.term.grid();
        let start = Point::new(grid.topmost_line(), Column(0));
        let end = Point::new(grid.bottommost_line(), grid.last_column());
        let right = alacritty_terminal::index::Direction::Right;
        search.matches = RegexIter::new(start, end, right, &self.term, &mut search.regex).take(5000).collect();
        search.current = search.current.min(search.matches.len().saturating_sub(1));
        self.search = Some(search);
    }
}

const WRAPS: alacritty_terminal::term::cell::Flags = alacritty_terminal::term::cell::Flags::WRAPLINE;

fn blank(row: &[Cell]) -> bool {
    row.iter().all(|cell| cell.c == ' ' && cell.bg == ansi::Color::Named(NamedColor::Background))
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for letter in text.chars() {
        if letter.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(letter);
    }
    out
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = (bytes[at] == b'%').then(|| text.get(at + 1..at + 3)).flatten();
        match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub struct Terminal {
    state: Arc<FairMutex<State>>,
    writer: mpsc::Sender<Vec<u8>>,
    control: Mutex<Control>,
    dirty: Arc<AtomicBool>,
    scheme: Arc<Mutex<Scheme>>,
    size: Arc<Mutex<Size>>,
    /// Where this terminal and its agent exchange questions.
    pub dir: PathBuf,
    pub integrated: bool,
}

impl Terminal {
    pub fn open(
        target: &Target,
        size: Size,
        mut host: Host,
        config: &Config,
        scheme: &Scheme,
        dir: PathBuf,
        listener: Listener,
    ) -> io::Result<Self> {
        let token = token();
        for (name, value) in [
            ("TERM", "xterm-256color"),
            ("COLORTERM", "truecolor"),
            ("TERM_PROGRAM", "ATerm"),
            ("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION")),
            ("ATERM_TOKEN", &token),
        ] {
            host.env.push((name.into(), value.into()));
        }
        host.env.push(("ATERM_DIR".into(), dir.clone().into_os_string()));
        if let Ok(mut binary) = std::env::current_exe() {
            if cfg!(windows) {
                binary.set_file_name("aterm-agent.exe");
            }
            host.env.push(("ATERM_BIN".into(), binary.into_os_string()));
        }
        let Session { mut reader, writer: mut output, control, wait, integrated } = session::open(target, size, &host)?;

        let (writer, inbox) = mpsc::channel::<Vec<u8>>();
        thread::spawn(move || {
            while let Ok(bytes) = inbox.recv() {
                if output.write_all(&bytes).and_then(|()| output.flush()).is_err() {
                    break;
                }
            }
        });

        let scheme = Arc::new(Mutex::new(scheme.clone()));
        let shared_size = Arc::new(Mutex::new(size));
        let title = Arc::new(Mutex::new(None));
        let proxy = Proxy {
            writer: writer.clone(),
            listener: listener.clone(),
            scheme: scheme.clone(),
            size: shared_size.clone(),
            title: title.clone(),
        };
        let state = Arc::new(FairMutex::new(State {
            term: Term::new(grid_config(config), &Dim(size), proxy),
            parser: Processor::new(),
            filter: Filter::default(),
            token,
            phase: Phase::Unknown,
            block: 0,
            answers: 0,
            region: None,
            blocks: HashMap::new(),
            cwd: None,
            search: None,
            anchor: None,
            title,
        }));
        let dirty = Arc::new(AtomicBool::new(false));

        thread::spawn({
            let state = state.clone();
            let dirty = dirty.clone();
            move || {
                let mut buffer = vec![0; 64 * 1024];
                loop {
                    let count = match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => count,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    };
                    let mut held = state.lock();
                    held.feed(&buffer[..count], &listener);
                    let waiting = held.parser.sync_timeout().sync_timeout().is_some();
                    drop(held);
                    if waiting {
                        release_sync(&state, &dirty, &listener);
                    }
                    if !dirty.swap(true, Ordering::AcqRel) {
                        listener(Event::Wake);
                    }
                }
                let code = wait();
                listener(Event::Exited(code));
            }
        });

        Ok(Self { state, writer, control: Mutex::new(control), dirty, scheme, size: shared_size, dir, integrated })
    }

    /// Look at the screen, marking it as seen.
    pub fn with<R>(&self, look: impl FnOnce(&mut State) -> R) -> R {
        self.dirty.store(false, Ordering::Release);
        look(&mut self.state.lock())
    }

    pub fn write(&self, bytes: impl Into<Vec<u8>>) {
        let _ = self.writer.send(bytes.into());
    }

    pub fn resize(&self, size: Size) {
        let mut known = self.size.lock().unwrap();
        if *known == size || size.cols < 2 || size.rows < 1 {
            return;
        }
        *known = size;
        drop(known);
        self.state.lock().term.resize(Dim(size));
        self.control.lock().unwrap().resize(size);
    }

    pub fn size(&self) -> Size {
        *self.size.lock().unwrap()
    }

    pub fn configure(&self, config: &Config, scheme: &Scheme) {
        *self.scheme.lock().unwrap() = scheme.clone();
        self.state.lock().term.set_options(grid_config(config));
    }

    /// Where the shell is, asking the system when it does not say.
    pub fn cwd(&self) -> Option<PathBuf> {
        let told = self.state.lock().cwd.clone();
        #[cfg(target_os = "linux")]
        let told = told.or_else(|| {
            let pid = self.control.lock().unwrap().pid()?;
            std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
        });
        told
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.control.lock().unwrap().close();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A program may hold the screen still while it redraws; never for long.
fn release_sync(state: &Arc<FairMutex<State>>, dirty: &Arc<AtomicBool>, listener: &Listener) {
    let (state, dirty, listener) = (state.clone(), dirty.clone(), listener.clone());
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(160));
        let mut held = state.lock();
        let State { parser, term, .. } = &mut *held;
        if parser.sync_timeout().sync_timeout().is_some_and(|until| until <= Instant::now()) {
            parser.stop_sync(term);
            drop(held);
            if !dirty.swap(true, Ordering::AcqRel) {
                listener(Event::Wake);
            }
        }
    });
}

fn grid_config(config: &Config) -> GridConfig {
    let shape = match config.cursor {
        CursorShape::Block => ansi::CursorShape::Block,
        CursorShape::Bar => ansi::CursorShape::Beam,
        CursorShape::Underline => ansi::CursorShape::Underline,
    };
    GridConfig {
        scrolling_history: config.scrollback,
        default_cursor_style: CursorStyle { shape, blinking: config.cursor_blink },
        kitty_keyboard: true,
        osc52: Osc52::OnlyCopy,
        ..GridConfig::default()
    }
}

/// Lets the agent draw cards that other programs cannot imitate.
fn token() -> String {
    let random = || RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", random(), random())
}
