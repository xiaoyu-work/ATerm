//! The terminal itself: the grid, the commands in it, the agent's cards, and
//! everything a hand does to them.

use std::{
    cell::{Cell as Shared, RefCell},
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    rc::Rc,
    time::{Duration, Instant},
};

use aterm_term::{
    Mark, Rgb, Scheme, Terminal,
    alacritty::{
        grid::Dimensions,
        index::{Column, Line, Point as Cell, Side},
        selection::{Selection, SelectionType},
        term::{TermMode, cell::Flags},
        vte::ansi::{Color as Ink, CursorShape, NamedColor},
    },
    config::RightClick,
    session::Size as Fit,
    terminal::{Ask, State as Screen},
};
use iced::{
    Border, Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Size, Theme, Vector,
    advanced::{
        Clipboard, InputMethod, Layout, Renderer as _, Shell, Widget,
        input_method::{self, Purpose},
        layout, mouse, renderer,
        renderer::Quad,
        text::{self, LineHeight, Paragraph as _, Renderer as _, Shaping, Text, Wrapping},
        widget::{Operation, Tree, tree},
    },
    alignment::Vertical,
    font::{Style as Slant, Weight},
    keyboard, touch, window,
};

use crate::{
    keys::{self, Shortcuts, Stroke},
    look::{self, Look},
    shapes, tr,
};

type Paragraph = <iced::Renderer as text::Renderer>::Paragraph;

const LEFT: f32 = 26.0;
const RIGHT: f32 = 18.0;
const TOP: f32 = 10.0;
/// The marks in the margin sit here.
const MARGIN: f32 = 11.0;
/// Between two commands, and around the agent's words.
const BETWEEN: f32 = 14.0;
/// Between a question, its answer and the decisions in it.
const WITHIN: f32 = 8.0;

/// What the grid asks of the window.
#[derive(Clone, Debug)]
pub enum Act {
    Focus,
    /// Open the question box, already holding this text.
    Ask(String),
    /// Ask why this command failed.
    Explain(u32),
    Menu(Point),
    Copy(String),
    Paste,
    PastePrimary,
    Open(String),
    Drop(std::path::PathBuf),
}

pub struct Style<'a> {
    pub look: Look,
    pub scheme: &'a Scheme,
    pub font: Font,
    pub size: f32,
    pub line: f32,
    pub ligatures: bool,
    pub bold_is_bright: bool,
    pub alt_is_meta: bool,
    pub copy_on_select: bool,
    pub paste_on_middle_click: bool,
    pub right_click: RightClick,
}

pub struct Grid<'a, Message> {
    terminal: &'a Terminal,
    style: Style<'a>,
    shortcuts: &'a Shortcuts,
    focused: bool,
    composer: Option<Element<'a, Message>>,
    act: Box<dyn Fn(Act) -> Message + 'a>,
}

impl<'a, Message> Grid<'a, Message> {
    pub fn new(
        terminal: &'a Terminal,
        style: Style<'a>,
        shortcuts: &'a Shortcuts,
        focused: bool,
        composer: Option<Element<'a, Message>>,
        act: impl Fn(Act) -> Message + 'a,
    ) -> Self {
        Self { terminal, style, shortcuts, focused, composer, act: Box::new(act) }
    }
}

/// A piece of one row that is drawn in one go.
struct Piece {
    x: f32,
    y: f32,
    text: Rc<Paragraph>,
    color: Color,
}

struct Shaped {
    pieces: Vec<Piece>,
    used: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Zone {
    Explain(u32),
    Key(&'static [u8]),
    Bottom,
}

struct State {
    /// The width of one cell; its height comes with the style.
    width: f32,
    measured: (Option<Font>, f32),
    rows: RefCell<HashMap<u64, Shaped>>,
    letters: RefCell<HashMap<(char, bool, bool), Rc<Paragraph>>>,
    labels: RefCell<HashMap<(String, u32, bool), Rc<Paragraph>>>,
    zones: RefCell<Vec<(Rectangle, Zone)>>,
    drawn: Shared<u64>,
    modifiers: keyboard::Modifiers,
    /// `@` was typed at an empty prompt and nothing after it yet.
    asked: bool,
    preedit: Option<String>,
    selecting: bool,
    reporting: Option<mouse::Button>,
    reported: Option<(usize, usize)>,
    click: Option<mouse::Click>,
    pointer: Point,
    wheel: f32,
    active: bool,
    blink: Instant,
}

impl Default for State {
    fn default() -> Self {
        Self {
            width: 8.0,
            measured: (None, 0.0),
            rows: RefCell::default(),
            letters: RefCell::default(),
            labels: RefCell::default(),
            zones: RefCell::default(),
            drawn: Shared::new(0),
            modifiers: keyboard::Modifiers::empty(),
            asked: false,
            preedit: None,
            selecting: false,
            reporting: None,
            reported: None,
            click: None,
            pointer: Point::ORIGIN,
            wheel: 0.0,
            active: true,
            blink: Instant::now(),
        }
    }
}

const BLINK: Duration = Duration::from_millis(560);

// ---- Where each row goes

#[derive(Clone, Copy)]
struct Row {
    line: Line,
    y: f32,
    mark: Option<Mark>,
    above: Option<Mark>,
}

/// The space a row keeps above itself.
fn above(previous: Option<Mark>, this: Option<Mark>) -> f32 {
    let asks = |mark: Option<Mark>| matches!(mark, Some(Mark::Ask(..)));
    let head = |mark: Option<Mark>| matches!(mark, Some(Mark::Head(_)));
    match (previous.and_then(Mark::answer), this.and_then(Mark::answer)) {
        (Some(a), Some(b)) if a == b => {
            if asks(previous) != asks(this) || head(previous) != head(this) { WITHIN } else { 0.0 }
        }
        (None, None) => match this {
            Some(Mark::Prompt(_)) if previous != this => BETWEEN,
            _ => 0.0,
        },
        _ => BETWEEN,
    }
}

struct Plan<'a> {
    screen: &'a Screen,
    height: f32,
    line: f32,
    plain: bool,
    top: Line,
    bottom: Line,
}

impl<'a> Plan<'a> {
    fn new(screen: &'a Screen, height: f32, line: f32) -> Self {
        let grid = screen.term.grid();
        let plain = screen.term.mode().contains(TermMode::ALT_SCREEN);
        let top = if plain { Line(0) } else { grid.topmost_line() };
        Self { screen, height, line, plain, top, bottom: grid.bottommost_line() }
    }

    fn mark(&self, line: Line) -> Option<Mark> {
        if self.plain || line < self.top || line > self.bottom { None } else { self.screen.mark(line) }
    }

    fn gap(&self, line: Line) -> f32 {
        if self.plain {
            0.0
        } else if line == self.top {
            0.0
        } else {
            let (previous, this) = (self.mark(line - 1), self.mark(line));
            // Prompts nothing was run at stay together.
            let unused = matches!((previous, this), (Some(Mark::Prompt(id)), Some(Mark::Prompt(_))) if !self.screen.blocks.contains_key(&id));
            if unused { 0.0 } else { above(previous, this) }
        }
    }

    fn tall(&self, line: Line) -> f32 {
        self.gap(line) + self.line
    }

    /// Where the view rests: the newest rows, starting at the screen's top as
    /// long as they fit.
    fn rest(&self) -> (Line, f32) {
        if self.plain {
            return (Line(0), 0.0);
        }
        let last = self.screen.last_line();
        let room = self.height - TOP * 2.0;
        // What is at the very top needs no room above it.
        let start = self.gap(Line(0));
        let mut needed = -start;
        let mut line = Line(0);
        while line <= last {
            needed += self.tall(line);
            line += 1;
        }
        if needed <= room {
            return (Line(0), start);
        }
        let mut sum = 0.0;
        let mut line = last;
        loop {
            sum += self.tall(line);
            if sum >= room || line == self.top {
                return (line, (sum - room).max(0.0));
            }
            line -= 1;
        }
    }

    fn start(&self) -> (Line, f32) {
        self.screen.anchor.unwrap_or_else(|| self.rest())
    }

    /// Move the view; upwards is positive.
    fn moved(&self, by: f32) -> Option<(Line, f32)> {
        if self.plain {
            return None;
        }
        let rest = self.rest();
        let (mut line, mut hidden) = self.start();
        hidden -= by;
        while hidden < 0.0 && line > self.top {
            line -= 1;
            hidden += self.tall(line);
        }
        hidden = hidden.max(0.0);
        while line < rest.0 && hidden >= self.tall(line) {
            hidden -= self.tall(line);
            line += 1;
        }
        let resting = line > rest.0 || (line == rest.0 && hidden >= rest.1 - 0.5);
        (!resting).then_some((line, hidden))
    }

    fn rows(&self) -> Vec<Row> {
        let (line, hidden) = self.start();
        let mut rows = Vec::with_capacity((self.height / self.line) as usize + 2);
        let mut push = |line: Line, y: f32| {
            let above = if line > self.top { self.mark(line - 1) } else { None };
            rows.push(Row { line, y, mark: self.mark(line), above });
        };
        // One row more, for what shows through the padding.
        if line > self.top {
            push(line - 1, TOP - hidden - self.line);
        }
        let mut y = TOP - hidden;
        let mut line = line;
        while line <= self.bottom && y < self.height {
            y += self.gap(line);
            push(line, y);
            y += self.line;
            line += 1;
        }
        rows
    }
}

fn row_at(rows: &[Row], y: f32) -> Option<&Row> {
    rows.iter().rev().find(|row| row.y <= y).or(rows.first())
}

fn cell_at(rows: &[Row], at: Point, width: f32, columns: usize) -> Option<(Cell, Side)> {
    let row = row_at(rows, at.y)?;
    let x = ((at.x - LEFT) / width).max(0.0);
    let column = (x as usize).min(columns - 1);
    let side = if x - column as f32 > 0.5 { Side::Right } else { Side::Left };
    Some((Cell::new(row.line, Column(column)), side))
}

// ---- Colours

struct Colors<'a> {
    style: &'a Style<'a>,
    screen: &'a Screen,
}

impl Colors<'_> {
    fn of(&self, ink: Ink, bold: bool) -> Color {
        let own = |index: usize| self.screen.term.colors()[index].map(|c| Rgb(c.r, c.g, c.b));
        let scheme = self.style.scheme;
        look::color(match ink {
            Ink::Spec(rgb) => Rgb(rgb.r, rgb.g, rgb.b),
            Ink::Indexed(index) => {
                let index = if bold && self.style.bold_is_bright && index < 8 { index + 8 } else { index };
                own(index as usize).unwrap_or_else(|| scheme.indexed(index))
            }
            Ink::Named(name) => match name {
                NamedColor::Foreground | NamedColor::BrightForeground => {
                    own(NamedColor::Foreground as usize).unwrap_or(scheme.foreground)
                }
                NamedColor::Background => own(NamedColor::Background as usize).unwrap_or(scheme.background),
                NamedColor::Cursor => own(NamedColor::Cursor as usize).unwrap_or(scheme.cursor),
                NamedColor::DimForeground => scheme.foreground.mix(scheme.background, 0.4),
                name if (name as usize) < 16 => {
                    let index = name as usize;
                    let index = if bold && self.style.bold_is_bright && index < 8 { index + 8 } else { index };
                    own(index).unwrap_or(scheme.colors[index])
                }
                name => scheme.colors[(name as usize - NamedColor::DimBlack as usize).min(7)].mix(scheme.background, 0.4),
            },
        })
    }
}

fn mixed(a: Color, b: Color, amount: f32) -> Color {
    Color {
        r: a.r + (b.r - a.r) * amount,
        g: a.g + (b.g - a.g) * amount,
        b: a.b + (b.b - a.b) * amount,
        a: a.a,
    }
}

/// Whether a letter keeps the grid's width in any monospaced font.
fn regular(letter: char) -> bool {
    (' '..='~').contains(&letter) || ('\u{a0}'..'\u{250}').contains(&letter)
}

impl<Message> Grid<'_, Message> {
    fn font(&self, bold: bool, italic: bool) -> Font {
        Font {
            weight: if bold { Weight::Bold } else { Weight::Normal },
            style: if italic { Slant::Italic } else { Slant::Normal },
            ..self.style.font
        }
    }

    fn shape(&self, content: &str, font: Font, size: f32, shaping: Shaping) -> Paragraph {
        Paragraph::with_text(Text {
            content,
            bounds: Size::INFINITE,
            size: Pixels(size),
            line_height: LineHeight::Absolute(Pixels(self.style.line)),
            font,
            align_x: text::Alignment::Left,
            align_y: Vertical::Top,
            shaping,
            wrapping: Wrapping::None,
        })
    }

    fn letter(&self, state: &State, letter: char, bold: bool, italic: bool) -> Rc<Paragraph> {
        let mut letters = state.letters.borrow_mut();
        if letters.len() > 8000 {
            letters.clear();
        }
        letters
            .entry((letter, bold, italic))
            .or_insert_with(|| {
                let text = letter.encode_utf8(&mut [0; 4]).to_owned();
                // Wide letters are drawn for a square; the two cells they get are wider.
                let size = if letter as u32 >= 0x1100 { (state.width * 1.88).min(self.style.size * 1.12) } else { self.style.size };
                Rc::new(self.shape(&text, self.font(bold, italic), size, Shaping::Advanced))
            })
            .clone()
    }

    fn label(&self, state: &State, content: &str, size: f32, medium: bool) -> Rc<Paragraph> {
        let key = (content.to_owned(), (size * 10.0) as u32, medium);
        let mut labels = state.labels.borrow_mut();
        if labels.len() > 400 {
            labels.clear();
        }
        labels
            .entry(key)
            .or_insert_with(|| {
                let font = if medium { look::MEDIUM } else { look::UI };
                Rc::new(self.shape(content, font, size, Shaping::Advanced))
            })
            .clone()
    }

    fn fit(&self, bounds: Rectangle, width: f32) -> Fit {
        Fit {
            cols: ((bounds.width - LEFT - RIGHT) / width).floor().max(2.0) as u16,
            rows: ((bounds.height - TOP * 2.0) / self.style.line).floor().max(1.0) as u16,
            cell: (width.round() as u16, self.style.line.round() as u16),
        }
    }

    /// Draw one row's text, shaping it only when it changed.
    fn row(
        &self,
        renderer: &mut iced::Renderer,
        state: &State,
        screen: &Screen,
        row: &Row,
        bounds: Rectangle,
    ) {
        let colors = Colors { style: &self.style, screen };
        let cells = &screen.term.grid()[row.line][..];
        let (width, line) = (state.width, self.style.line);
        let origin = Point::new(bounds.x + LEFT, bounds.y + row.y);
        let paper = colors.of(Ink::Named(NamedColor::Background), false);
        let mut hasher = DefaultHasher::new();
        let mut inks = Vec::with_capacity(cells.len());
        let mut fill: Option<(usize, usize, Color)> = None;

        let flush = |fill: &mut Option<(usize, usize, Color)>, renderer: &mut iced::Renderer| {
            if let Some((from, to, color)) = fill.take() {
                let x = origin.x + from as f32 * width;
                let bounds = Rectangle::new(Point::new(x, origin.y), Size::new((to - from) as f32 * width, line));
                renderer.fill_quad(Quad { bounds, snap: true, ..Quad::default() }, color);
            }
        };

        for (column, cell) in cells.iter().enumerate() {
            let bold = cell.flags.contains(Flags::BOLD);
            let mut ink = colors.of(cell.fg, bold);
            let mut under = colors.of(cell.bg, false);
            let mut filled = cell.bg != Ink::Named(NamedColor::Background);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut ink, &mut under);
                filled = true;
            }
            if cell.flags.contains(Flags::DIM) {
                ink = mixed(ink, under, 0.4);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                ink = under;
            }
            if filled && under != paper {
                match &mut fill {
                    Some((_, to, color)) if *color == under => *to = column + 1,
                    _ => {
                        flush(&mut fill, renderer);
                        fill = Some((column, column + 1, under));
                    }
                }
            } else {
                flush(&mut fill, renderer);
            }
            let letter = cell.c;
            let shown = (cell.flags & (Flags::BOLD | Flags::ITALIC | Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER)).bits();
            letter.hash(&mut hasher);
            shown.hash(&mut hasher);
            ink.into_rgba8().hash(&mut hasher);
            cell.zerowidth().hash(&mut hasher);
            inks.push((letter, ink));
        }
        flush(&mut fill, renderer);

        for (column, cell) in cells.iter().enumerate() {
            let (letter, ink) = inks[column];
            let x = origin.x + column as f32 * width;
            if shapes::handles(letter) {
                shapes::draw(renderer, letter, Rectangle::new(Point::new(x, origin.y), Size::new(width, line)), ink);
            }
            if cell.flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT) {
                let color = cell.underline_color().map_or(ink, |color| colors.of(color, false));
                let mut rule = |y: f32, height: f32, color: Color| {
                    let bounds = Rectangle::new(Point::new(x, origin.y + y), Size::new(width, height));
                    renderer.fill_quad(Quad { bounds, snap: true, ..Quad::default() }, color);
                };
                let base = (line + self.style.size) / 2.0 + 1.0;
                if cell.flags.contains(Flags::STRIKEOUT) {
                    rule(line / 2.0, 1.0, ink);
                }
                if cell.flags.contains(Flags::DOUBLE_UNDERLINE) {
                    rule(base, 1.0, color);
                    rule(base + 2.0, 1.0, color);
                } else if cell.flags.contains(Flags::UNDERCURL) {
                    rule(base + (column % 2) as f32, 1.5, color);
                } else if cell.flags.intersects(Flags::ALL_UNDERLINES) {
                    rule(base, 1.0, color);
                }
            }
        }

        let key = hasher.finish();
        let mut rows = state.rows.borrow_mut();
        let shaped = rows.entry(key).or_insert_with(|| Shaped { pieces: self.pieces(state, cells, &inks), used: 0 });
        shaped.used = state.drawn.get();
        for piece in &shaped.pieces {
            renderer.fill_paragraph(&piece.text, Point::new(origin.x + piece.x, origin.y + piece.y), piece.color, bounds);
        }
    }

    fn pieces(&self, state: &State, cells: &[aterm_term::alacritty::term::cell::Cell], inks: &[(char, Color)]) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let mut run = String::new();
        let mut start = 0;
        let mut current: Option<(Color, bool, bool)> = None;
        let shaping = if self.style.ligatures { Shaping::Advanced } else { Shaping::Basic };
        let end = |run: &mut String, start: usize, current: Option<(Color, bool, bool)>, pieces: &mut Vec<Piece>| {
            if let Some((color, bold, italic)) = current
                && !run.trim().is_empty()
            {
                let text = Rc::new(self.shape(run.trim_end(), self.font(bold, italic), self.style.size, shaping));
                pieces.push(Piece { x: start as f32 * state.width, y: 0.0, text, color });
            }
            run.clear();
        };
        for (column, cell) in cells.iter().enumerate() {
            let (letter, color) = inks[column];
            let look = (color, cell.flags.contains(Flags::BOLD), cell.flags.contains(Flags::ITALIC));
            let marks = cell.zerowidth();
            if regular(letter) && marks.is_none() {
                // Blanks take any colour, so they never split a run.
                if current != Some(look) && letter != ' ' {
                    if !run.trim().is_empty() || current.is_none() || run.is_empty() {
                        end(&mut run, start, current, &mut pieces);
                        start = column;
                    }
                    current = Some(look);
                }
                if current.is_some() {
                    if run.is_empty() {
                        start = column;
                    }
                    run.push(letter);
                }
                continue;
            }
            end(&mut run, start, current, &mut pieces);
            current = None;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) || shapes::handles(letter) || letter < ' ' {
                continue;
            }
            let text = match marks {
                Some(marks) => {
                    let whole: String = std::iter::once(letter).chain(marks.iter().copied()).collect();
                    Rc::new(self.shape(&whole, self.font(look.1, look.2), self.style.size, Shaping::Advanced))
                }
                None => self.letter(state, letter, look.1, look.2),
            };
            let room = state.width * if cell.flags.contains(Flags::WIDE_CHAR) { 2.0 } else { 1.0 };
            let nudge = ((room - text.min_bounds().width) / 2.0).clamp(0.0, state.width);
            // Their own font sits a little lower than the Latin next to it.
            let y = if cell.flags.contains(Flags::WIDE_CHAR) { -1.0 } else { 0.0 };
            pieces.push(Piece { x: column as f32 * state.width + nudge, y, text, color });
        }
        end(&mut run, start, current, &mut pieces);
        pieces
    }

    /// The marks in the margin: how a command went, and where the agent speaks.
    fn margin(&self, renderer: &mut iced::Renderer, state: &State, screen: &Screen, rows: &[Row], bounds: Rectangle) {
        let look = &self.style.look;
        let line = self.style.line;
        for row in rows.iter().filter(|row| row.mark != row.above) {
            let middle = bounds.y + row.y + line / 2.0;
            match row.mark {
                Some(Mark::Head(_)) => self.sign(renderer, state, bounds.x + MARGIN - 4.0, bounds.y + row.y, bounds),
                Some(Mark::Prompt(id)) => {
                    let Some(block) = screen.blocks.get(&id) else { continue };
                    let dot = Rectangle::new(Point::new(bounds.x + MARGIN - 1.0, middle - 3.0), Size::new(6.0, 6.0));
                    let (fill, border) = match block.code {
                        None => (Color::TRANSPARENT, Border { color: look::NOW, width: 1.6, radius: 3.0.into() }),
                        Some(0) => (look.ok, Border::default().rounded(3.0)),
                        Some(_) => (look.bad, Border::default().rounded(3.0)),
                    };
                    renderer.fill_quad(Quad { bounds: dot, border, ..Quad::default() }, fill);
                }
                _ => {}
            }
        }
    }

    /// The `@` that stands for the agent.
    fn sign(&self, renderer: &mut iced::Renderer, state: &State, x: f32, y: f32, clip: Rectangle) {
        let sign = self.letter(state, '@', true, false);
        renderer.fill_paragraph(&sign, Point::new(x, y), look::NOW, clip);
    }

    /// Words that can be pressed, starting at `x`; returns where they end.
    #[allow(clippy::too_many_arguments)]
    fn word(&self, renderer: &mut iced::Renderer, state: &State, x: f32, y: f32, label: &str, hint: &str, color: Color, zone: Zone, clip: Rectangle) -> f32 {
        let look = &self.style.look;
        let size = self.style.size;
        let (text, side) = (self.label(state, label, size, true), self.label(state, hint, size - 1.0, false));
        let (first, second) = (text.min_bounds().width, side.min_bounds().width);
        let end = x + first + 6.0 + second;
        let bounds = Rectangle::new(Point::new(x - 6.0, y), Size::new(end - x + 12.0, self.style.line));
        let color = if bounds.contains(state.pointer) { look.ink } else { color };
        renderer.fill_paragraph(&text, Point::new(x, y), color, clip);
        renderer.fill_paragraph(&side, Point::new(x + first + 6.0, y), look.ink3, clip);
        state.zones.borrow_mut().push((bounds, zone));
        end
    }

    /// What can be pressed: decisions, failures, the way back down.
    fn buttons(&self, renderer: &mut iced::Renderer, state: &State, screen: &Screen, rows: &[Row], bounds: Rectangle) {
        let look = &self.style.look;
        let columns = screen.term.grid().columns();
        for (index, row) in rows.iter().enumerate() {
            let y = bounds.y + row.y;
            match row.mark {
                Some(Mark::Prompt(id)) if row.above != row.mark => {
                    let Some(block) = screen.blocks.get(&id) else { continue };
                    let (Some(took), Some(code)) = (block.took, block.code) else { continue };
                    let failed = !matches!(code, 0 | 130 | 141) && self.terminal.integrated;
                    let cells = &screen.term.grid()[row.line];
                    let room = if failed { 190.0 } else { 70.0 };
                    let free = columns.saturating_sub((room / state.width).ceil() as usize);
                    if cells[..][free..].iter().any(|cell| cell.c != ' ') {
                        continue;
                    }
                    let mut right = bounds.x + bounds.width - RIGHT;
                    if failed {
                        let label = tr("What went wrong?", "问问怎么了");
                        let width = self.label(state, label, self.style.size, true).min_bounds().width + 6.0;
                        self.word(renderer, state, right - width, y, label, "", look.ink3, Zone::Explain(id), bounds);
                        self.sign(renderer, state, right - width - state.width - 6.0, y, bounds);
                        right -= width + state.width + 22.0;
                    }
                    if took >= Duration::from_secs(1) {
                        let text = self.label(state, &spell(took), self.style.size - 1.0, false);
                        renderer.fill_paragraph(&text, Point::new(right - text.min_bounds().width, y), look.ink3, bounds);
                    }
                }
                Some(Mark::Ask(_, kind)) => {
                    let ends = rows.get(index + 1).is_none_or(|next| !matches!(next.mark, Some(Mark::Ask(..))));
                    if !ends || !screen.is_running() {
                        continue;
                    }
                    // The last row of a decision is left empty for these.
                    let accept = match kind {
                        Ask::Run => tr("Run", "运行"),
                        Ask::Edit => tr("Apply", "应用"),
                        Ask::Plan => tr("Start", "开始"),
                        Ask::Visit => tr("Open", "打开"),
                    };
                    let mut x = bounds.x + LEFT;
                    x = self.word(renderer, state, x, y, accept, "↵", look::NOW, Zone::Key(b"\r"), bounds) + 22.0;
                    if kind != Ask::Plan {
                        let always = tr("Always allow", "总是允许");
                        x = self.word(renderer, state, x, y, always, "A", look.ink2, Zone::Key(b"a"), bounds) + 22.0;
                    }
                    let refuse = if kind == Ask::Plan { tr("Keep planning", "再改改") } else { tr("Cancel", "取消") };
                    self.word(renderer, state, x, y, refuse, "Esc", look.ink2, Zone::Key(b"\x1b"), bounds);
                }
                _ => {}
            }
        }
        if screen.anchor.is_some() && !screen.term.mode().contains(TermMode::ALT_SCREEN) {
            let text = self.label(state, tr("↓ Latest", "↓ 最新"), 12.0, true);
            let size = Size::new(text.min_bounds().width + 24.0, 26.0);
            let at = Point::new(bounds.center_x() - size.width / 2.0, bounds.y + bounds.height - 38.0);
            let place = Rectangle::new(at, size);
            renderer.fill_quad(Quad { bounds: place, border: Border::default().rounded(13.0), ..Quad::default() }, look.ink);
            let y = place.center_y() - self.style.line / 2.0;
            renderer.fill_paragraph(&text, Point::new(at.x + 12.0, y), look.card, bounds);
            state.zones.borrow_mut().push((place, Zone::Bottom));
        }
    }

    fn cursor(&self, screen: &Screen, rows: &[Row], width: f32, bounds: Rectangle) -> Option<(Rectangle, Cell)> {
        let point = screen.term.grid().cursor.point;
        let row = rows.iter().find(|row| row.line == point.line)?;
        let wide = screen.term.grid()[point.line][point.column].flags.contains(Flags::WIDE_CHAR);
        let at = Point::new(bounds.x + LEFT + point.column.0 as f32 * width, bounds.y + row.y);
        Some((Rectangle::new(at, Size::new(width * if wide { 2.0 } else { 1.0 }, self.style.line)), point))
    }

    fn draw_cursor(&self, renderer: &mut iced::Renderer, state: &State, screen: &Screen, cell: Rectangle, point: Cell, clip: Rectangle) {
        let mut cell = cell;
        if state.asked {
            self.sign(renderer, state, cell.x, cell.y, clip);
            cell.x += state.width * 2.0;
            if state.preedit.is_none() {
                return;
            }
        }
        if let Some(preedit) = state.preedit.as_ref().filter(|text| !text.is_empty()) {
            let text = Rc::new(self.shape(preedit, self.style.font, self.style.size, Shaping::Advanced));
            let width = text.min_bounds().width;
            // The composed text must outlive this frame.
            state.labels.borrow_mut().insert((String::from("\0preedit"), 0, false), text.clone());
            renderer.with_layer(clip, |renderer| {
                let under = Rectangle::new(cell.position(), Size::new(width, cell.height));
                renderer.fill_quad(Quad { bounds: under, ..Quad::default() }, self.style.look.card);
                let rule = Rectangle::new(Point::new(cell.x, cell.y + cell.height - 3.0), Size::new(width, 1.0));
                renderer.fill_quad(Quad { bounds: rule, snap: true, ..Quad::default() }, self.style.look.ink2);
                renderer.fill_paragraph(&text, cell.position(), self.style.look.ink, clip);
            });
            return;
        }
        let mode = screen.term.mode();
        let style = screen.term.cursor_style();
        if !mode.contains(TermMode::SHOW_CURSOR) || style.shape == CursorShape::Hidden {
            return;
        }
        let focused = self.focused && state.active;
        let hidden = focused && style.blinking && (state.blink.elapsed().as_millis() / BLINK.as_millis()) % 2 == 1;
        if hidden {
            return;
        }
        let color = Colors { style: &self.style, screen }.of(Ink::Named(NamedColor::Cursor), false);
        let tall = (self.style.size * 1.36).round();
        let body = Rectangle::new(Point::new(cell.x, (cell.center_y() - tall / 2.0).round()), Size::new(cell.width, tall));
        let quad = |bounds: Rectangle| Quad { bounds, border: Border::default().rounded(1.5), ..Quad::default() };
        if !focused {
            let border = Border { color: color.scale_alpha(0.5), width: 1.0, radius: 1.5.into() };
            renderer.fill_quad(Quad { bounds: body, border, ..Quad::default() }, Color::TRANSPARENT);
            return;
        }
        match style.shape {
            CursorShape::Beam => renderer.fill_quad(quad(Rectangle { width: 2.0, ..body }), color),
            CursorShape::Underline => {
                renderer.fill_quad(quad(Rectangle { y: body.y + body.height - 2.0, height: 2.0, ..body }), color);
            }
            _ => renderer.with_layer(clip, |renderer| {
                renderer.fill_quad(quad(body), color);
                let under = &screen.term.grid()[point.line][point.column];
                if under.c > ' ' && !shapes::handles(under.c) {
                    let flags = under.flags;
                    let text = self.letter(state, under.c, flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC));
                    let nudge = if flags.contains(Flags::WIDE_CHAR) {
                        ((cell.width - text.min_bounds().width) / 2.0).max(0.0)
                    } else {
                        0.0
                    };
                    let paper = Colors { style: &self.style, screen }.of(Ink::Named(NamedColor::Background), false);
                    renderer.fill_paragraph(&text, Point::new(cell.x + nudge, cell.y), paper, clip);
                }
            }),
        }
    }

    /// Tint the cells between two points.
    fn tint(&self, renderer: &mut iced::Renderer, rows: &[Row], width: f32, bounds: Rectangle, columns: usize, tint: Tint) {
        for row in rows.iter().filter(|row| row.line >= tint.start.line && row.line <= tint.end.line) {
            let from = if tint.block || row.line == tint.start.line { tint.start.column.0 } else { 0 };
            let to = if tint.block || row.line == tint.end.line { tint.end.column.0 + 1 } else { columns };
            let at = Point::new(bounds.x + LEFT + from as f32 * width, bounds.y + row.y);
            let size = Size::new(to.saturating_sub(from) as f32 * width, self.style.line);
            renderer.fill_quad(Quad { bounds: Rectangle::new(at, size), snap: true, ..Quad::default() }, tint.color);
        }
    }

    /// Tell a program about the mouse, when it asked to hear about it.
    fn report(&self, screen: &Screen, rows: &[Row], state: &State, at: Point, code: u8, released: bool) {
        let columns = screen.term.grid().columns();
        let Some((cell, _)) = cell_at(rows, at, state.width, columns) else { return };
        if cell.line < Line(0) {
            return;
        }
        let modifiers = 4 * u8::from(state.modifiers.shift())
            + 8 * u8::from(state.modifiers.alt())
            + 16 * u8::from(state.modifiers.control());
        let (x, y, code) = (cell.column.0 + 1, cell.line.0 + 1, code + modifiers);
        if screen.term.mode().contains(TermMode::SGR_MOUSE) {
            let end = if released { 'm' } else { 'M' };
            self.terminal.write(format!("\x1b[<{code};{x};{y}{end}"));
        } else if x < 224 && y < 224 {
            let code = if released { 3 + modifiers } else { code };
            self.terminal.write(vec![0x1b, b'[', b'M', 32 + code, 32 + x as u8, 32 + y as u8]);
        }
    }
}

struct Tint {
    start: Cell,
    end: Cell,
    block: bool,
    color: Color,
}

/// `4.2s`, `3m 12s`, `1h 04m`.
fn spell(took: Duration) -> String {
    let seconds = took.as_secs();
    match seconds {
        0..=9 => format!("{:.1}s", took.as_secs_f32()),
        10..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3600, seconds % 3600 / 60),
    }
}

/// The address under the pointer, whether marked up or just written out.
fn link_at(screen: &Screen, cell: Cell) -> Option<(String, Cell, Cell)> {
    let grid = screen.term.grid();
    let row = &grid[cell.line][..];
    let marked = |column: usize| row[column].hyperlink().filter(|link| !link.uri().starts_with("aterm:"));
    let at = cell.column.0;
    if let Some(link) = marked(at) {
        let same = |column: &usize| marked(*column).is_some_and(|other| other == link);
        let from = (0..=at).rev().take_while(same).last()?;
        let to = (at..row.len()).take_while(same).last()?;
        return Some((link.uri().into(), Cell::new(cell.line, Column(from)), Cell::new(cell.line, Column(to))));
    }
    let start = screen.term.line_search_left(cell);
    let end = screen.term.line_search_right(cell);
    let text = screen.term.bounds_to_string(start, end);
    let columns = grid.columns();
    let index = (cell.line - start.line).0 as usize * columns + at;
    let letters: Vec<char> = text.chars().collect();
    let allowed = |letter: char| !letter.is_whitespace() && letter.is_ascii() && !"<>\"'`{}|\\^".contains(letter);
    // Wide letters take two cells, so walk both together.
    let mut spans = Vec::new();
    let mut position = 0;
    for letter in &letters {
        spans.push(position);
        position += if (*letter as u32) >= 0x1100 && !allowed(*letter) { 2 } else { 1 };
    }
    let hit = spans.iter().rposition(|start| *start <= index)?;
    if !letters.get(hit).copied().is_some_and(allowed) {
        return None;
    }
    let from = (0..=hit).rev().take_while(|at| allowed(letters[*at])).last()?;
    let to = (hit..letters.len()).take_while(|at| allowed(letters[*at])).last()?;
    let word: String = letters[from..=to].iter().collect();
    let begin = ["https://", "http://", "file://"].iter().filter_map(|scheme| word.find(scheme)).min()?;
    let address = word[begin..].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
    let first = spans[from + begin];
    let last = first + address.len() - 1;
    if !(first..=last).contains(&index) {
        return None;
    }
    let place = |index: usize| Cell::new(start.line + index / columns, Column(index % columns));
    Some((address.into(), place(first), place(last)))
}

impl<Message> Widget<Message, Theme, iced::Renderer> for Grid<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.composer.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        match &self.composer {
            Some(composer) => tree.diff_children(std::slice::from_ref(composer)),
            None => tree.children.clear(),
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &iced::Renderer, limits: &layout::Limits) -> layout::Node {
        let size = limits.max();
        let state = tree.state.downcast_mut::<State>();
        if state.measured != (Some(self.style.font), self.style.size) {
            let sample = self.shape("MMMMMMMMMMMMMMMMMMMM", self.style.font, self.style.size, Shaping::Basic);
            state.width = (sample.min_bounds().width / 20.0).max(2.0);
            state.measured = (Some(self.style.font), self.style.size);
            state.rows.borrow_mut().clear();
            state.letters.borrow_mut().clear();
        }
        let Some(composer) = &mut self.composer else {
            return layout::Node::new(size);
        };
        let room = Size::new(size.width, (size.height - TOP).max(self.style.line));
        let node = composer.as_widget_mut().layout(&mut tree.children[0], renderer, &layout::Limits::new(Size::ZERO, room));
        let line = self.style.line;
        let wanted = self.terminal.with(|screen| {
            let plan = Plan::new(screen, size.height, line);
            let prompt = screen.prompt_line()?;
            plan.rows().iter().find(|row| row.line == prompt).map(|row| row.y)
        });
        let height = node.size().height;
        let y = wanted.unwrap_or(size.height).min(size.height - TOP - height).max(0.0);
        layout::Node::with_children(size, vec![node.move_to(Point::new(0.0, y))])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &iced::Renderer, operation: &mut dyn Operation) {
        if let (Some(composer), Some(place)) = (&mut self.composer, layout.children().next()) {
            composer.as_widget_mut().operate(&mut tree.children[0], place, renderer, operation);
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();
        state.drawn.set(state.drawn.get() + 1);
        state.zones.borrow_mut().clear();
        self.terminal.with(|screen| {
            screen.hold_anchor();
            let screen = &*screen;
            let rows = Plan::new(screen, bounds.height, self.style.line).rows();
            let columns = screen.term.grid().columns();
            renderer.with_layer(bounds, |renderer| {
                self.margin(renderer, state, screen, &rows, bounds);
                for row in &rows {
                    self.row(renderer, state, screen, row, bounds);
                }
                let look = &self.style.look;
                if let Some(range) = screen.term.selection.as_ref().and_then(|selection| selection.to_range(&screen.term)) {
                    let color = look.ink.scale_alpha(if look.dark { 0.2 } else { 0.14 });
                    let tint = Tint { start: range.start, end: range.end, block: range.is_block, color };
                    self.tint(renderer, &rows, state.width, bounds, columns, tint);
                }
                if let Some(search) = &screen.search {
                    let shown = rows.first().map_or(Line(0), |row| row.line)..=rows.last().map_or(Line(0), |row| row.line);
                    for (index, found) in search.matches.iter().enumerate() {
                        if shown.contains(&found.start().line) || shown.contains(&found.end().line) {
                            let color = look::NOW.scale_alpha(if index == search.current { 0.45 } else { 0.16 });
                            let tint = Tint { start: *found.start(), end: *found.end(), block: false, color };
                            self.tint(renderer, &rows, state.width, bounds, columns, tint);
                        }
                    }
                }
                if state.modifiers.command()
                    && let Some(at) = cursor.position_in(bounds)
                    && let Some((cell, _)) = cell_at(&rows, at, state.width, columns)
                    && let Some((_, start, end)) = link_at(screen, cell)
                {
                    for row in rows.iter().filter(|row| row.line >= start.line && row.line <= end.line) {
                        let from = if row.line == start.line { start.column.0 } else { 0 };
                        let to = if row.line == end.line { end.column.0 + 1 } else { columns };
                        let y = bounds.y + row.y + (self.style.line + self.style.size) / 2.0 + 1.0;
                        let rule = Rectangle::new(
                            Point::new(bounds.x + LEFT + from as f32 * state.width, y),
                            Size::new((to - from) as f32 * state.width, 1.0),
                        );
                        renderer.fill_quad(Quad { bounds: rule, snap: true, ..Quad::default() }, look.ink);
                    }
                }
                if self.composer.is_none()
                    && let Some((cell, point)) = self.cursor(screen, &rows, state.width, bounds)
                {
                    self.draw_cursor(renderer, state, screen, cell, point, bounds);
                }
            });
            renderer.with_layer(bounds, |renderer| self.buttons(renderer, state, screen, &rows, bounds));
        });
        let now = state.drawn.get();
        if now % 64 == 0 {
            state.rows.borrow_mut().retain(|_, row| now - row.used < 240);
        }
        if let (Some(composer), Some(place)) = (&self.composer, layout.children().next()) {
            renderer.with_layer(*viewport, |renderer| {
                composer.as_widget().draw(&tree.children[0], renderer, theme, style, place, cursor, viewport);
            });
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let composing = self.composer.is_some();
        if let (Some(composer), Some(place)) = (&mut self.composer, layout.children().next()) {
            let child = &mut tree.children[0];
            composer.as_widget_mut().update(child, event, place, cursor, renderer, clipboard, shell, viewport);
            if shell.is_event_captured() || (cursor.is_over(place.bounds()) && matches!(event, Event::Mouse(_))) {
                return;
            }
        }
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let (width, line) = (state.width, self.style.line);
        let typing = self.focused && state.active && !composing;

        match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                let fit = self.fit(bounds, width);
                if self.terminal.size() != fit {
                    self.terminal.resize(fit);
                    shell.request_redraw();
                }
                if state.selecting && !bounds.contains(state.pointer) {
                    let past = if state.pointer.y < bounds.y { bounds.y - state.pointer.y } else { bounds.y + bounds.height - state.pointer.y };
                    let at = Point::new(state.pointer.x - bounds.x, (state.pointer.y - bounds.y).clamp(0.0, bounds.height));
                    self.terminal.with(|screen| {
                        screen.anchor = Plan::new(screen, bounds.height, line).moved(past.clamp(-60.0, 60.0) * 0.3);
                        select_to(screen, bounds.height, line, width, at);
                    });
                    shell.request_redraw();
                }
                if typing {
                    let (at, blinking) = self.terminal.with(|screen| {
                        let rows = Plan::new(screen, bounds.height, line).rows();
                        (self.cursor(screen, &rows, width, bounds), screen.term.cursor_style().blinking)
                    });
                    if let Some((cursor, _)) = at {
                        shell.request_input_method::<String>(&InputMethod::Enabled {
                            cursor,
                            purpose: Purpose::Terminal,
                            preedit: None,
                        });
                    }
                    if blinking {
                        let into = state.blink.elapsed().as_millis() % BLINK.as_millis();
                        shell.request_redraw_at(*now + BLINK - Duration::from_millis(into as u64));
                    }
                }
            }
            Event::Window(window::Event::Focused | window::Event::Unfocused) => {
                state.active = matches!(event, Event::Window(window::Event::Focused));
                state.modifiers = keyboard::Modifiers::empty();
                state.blink = Instant::now();
                if self.focused && self.terminal.with(|screen| screen.term.mode().contains(TermMode::FOCUS_IN_OUT)) {
                    self.terminal.write(if state.active { b"\x1b[I" } else { b"\x1b[O" }.to_vec());
                }
                shell.request_redraw();
            }
            Event::Window(window::Event::FileDropped(path)) if self.focused => {
                shell.publish((self.act)(Act::Drop(path.clone())));
            }
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                state.modifiers = *modifiers;
                shell.request_redraw();
            }
            Event::Keyboard(event) if typing => self.key(state, event, shell),
            Event::InputMethod(event) if typing => {
                match event {
                    input_method::Event::Preedit(text, _) => state.preedit = Some(text.clone()),
                    input_method::Event::Commit(text) => {
                        state.preedit = None;
                        if std::mem::take(&mut state.asked) {
                            shell.publish((self.act)(Act::Ask(text.clone())));
                        } else if text == "@" && self.terminal.with(|screen| screen.at_empty_prompt()) {
                            state.asked = true;
                        } else {
                            self.typed(state, text.as_bytes().to_vec());
                        }
                    }
                    _ => state.preedit = None,
                }
                shell.capture_event();
                shell.request_redraw();
            }
            Event::Mouse(event) => self.mouse(state, event, bounds, cursor, shell),
            Event::Touch(touch::Event::FingerPressed { .. }) if cursor.is_over(bounds) => {
                shell.publish((self.act)(Act::Focus));
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let bounds = layout.bounds();
        if let (Some(composer), Some(place)) = (&self.composer, layout.children().next())
            && cursor.is_over(place.bounds())
        {
            return composer.as_widget().mouse_interaction(&tree.children[0], place, cursor, viewport, renderer);
        }
        let Some(at) = cursor.position_over(bounds) else {
            return mouse::Interaction::None;
        };
        let state = tree.state.downcast_ref::<State>();
        if state.zones.borrow().iter().any(|(zone, _)| zone.contains(at)) {
            return mouse::Interaction::Pointer;
        }
        self.terminal.with(|screen| {
            if screen.term.mode().intersects(TermMode::MOUSE_MODE) && !state.modifiers.shift() {
                return mouse::Interaction::Idle;
            }
            if state.modifiers.command() {
                let rows = Plan::new(screen, bounds.height, self.style.line).rows();
                let cell = cell_at(&rows, at - Vector::new(bounds.x, bounds.y), state.width, screen.term.grid().columns());
                if cell.is_some_and(|(cell, _)| link_at(screen, cell).is_some()) {
                    return mouse::Interaction::Pointer;
                }
            }
            mouse::Interaction::Text
        })
    }
}

fn select_to(screen: &mut Screen, height: f32, line: f32, width: f32, at: Point) {
    let rows = Plan::new(screen, height, line).rows();
    let columns = screen.term.grid().columns();
    if let Some((cell, side)) = cell_at(&rows, at, width, columns)
        && let Some(selection) = &mut screen.term.selection
    {
        selection.update(cell, side);
    }
}

impl<Message> Grid<'_, Message> {
    /// Send what was typed, and bring the view back to where it lands.
    fn typed(&self, state: &mut State, bytes: Vec<u8>) {
        state.blink = Instant::now();
        self.terminal.with(|screen| {
            screen.anchor = None;
            screen.term.selection = None;
        });
        self.terminal.write(bytes);
    }

    fn key(&self, state: &mut State, event: &keyboard::Event, shell: &mut Shell<'_, Message>) {
        let (key, modifiers, text, stroke) = match event {
            keyboard::Event::KeyPressed { key, modifiers, text, repeat, .. } => {
                (key, *modifiers, text.as_deref(), if *repeat { Stroke::Repeat } else { Stroke::Press })
            }
            keyboard::Event::KeyReleased { key, modifiers, .. } => (key, *modifiers, None, Stroke::Release),
            _ => return,
        };
        // Shortcuts belong to the window.
        if self.shortcuts.find(key, modifiers).is_some() {
            return;
        }
        let (mode, empty) = self.terminal.with(|screen| (*screen.term.mode(), screen.at_empty_prompt()));
        // What copies and pastes everywhere else does so here too, when that
        // takes nothing away from the program.
        if cfg!(not(target_os = "macos")) && modifiers == keyboard::Modifiers::CTRL && stroke == Stroke::Press {
            let selected = || self.terminal.with(|screen| screen.term.selection_to_string()).filter(|text| !text.is_empty());
            match key.as_ref() {
                keyboard::Key::Character("c") => {
                    if let Some(text) = selected() {
                        self.terminal.with(|screen| screen.term.selection = None);
                        shell.publish((self.act)(Act::Copy(text)));
                        shell.capture_event();
                        return;
                    }
                }
                keyboard::Key::Character("v") if !mode.contains(TermMode::ALT_SCREEN) => {
                    shell.publish((self.act)(Act::Paste));
                    shell.capture_event();
                    return;
                }
                _ => {}
            }
        }
        let bytes = keys::encode(key, modifiers, text, stroke, mode, self.style.alt_is_meta);
        if state.asked {
            let Some(mut bytes) = bytes else { return };
            state.asked = false;
            match text {
                Some(" ") => shell.publish((self.act)(Act::Ask(String::new()))),
                Some(text) if !text.is_ascii() => shell.publish((self.act)(Act::Ask(text.into()))),
                // The sign was only shown so far; the shell gets it now.
                Some(text) if !text.starts_with(char::is_control) => {
                    bytes.insert(0, b'@');
                    self.typed(state, bytes);
                }
                _ => {}
            }
        } else if text == Some("@") && empty && stroke != Stroke::Release {
            state.asked = true;
        } else if let Some(bytes) = bytes {
            if stroke == Stroke::Release {
                self.terminal.write(bytes);
            } else {
                self.typed(state, bytes);
            }
        } else {
            return;
        }
        shell.capture_event();
        shell.request_redraw();
    }

    fn mouse(&self, state: &mut State, event: &mouse::Event, bounds: Rectangle, cursor: mouse::Cursor, shell: &mut Shell<'_, Message>) {
        let (width, line) = (state.width, self.style.line);
        let over = cursor.position_over(bounds);
        let at = |point: Point| Point::new(point.x - bounds.x, point.y - bounds.y);
        let (mode, reports) = self.terminal.with(|screen| {
            let mode = *screen.term.mode();
            (mode, mode.intersects(TermMode::MOUSE_MODE) && !state.modifiers.shift())
        });
        match event {
            mouse::Event::ButtonPressed(button) => {
                let Some(point) = over else { return };
                state.pointer = point;
                state.asked = false;
                shell.publish((self.act)(Act::Focus));
                let zone = state.zones.borrow().iter().find(|(zone, _)| zone.contains(point)).map(|(_, zone)| *zone);
                if let (Some(zone), mouse::Button::Left) = (zone, button) {
                    match zone {
                        Zone::Explain(id) => shell.publish((self.act)(Act::Explain(id))),
                        Zone::Key(bytes) => self.typed(state, bytes.to_vec()),
                        Zone::Bottom => self.terminal.with(|screen| screen.anchor = None),
                    }
                    shell.capture_event();
                    shell.request_redraw();
                    return;
                }
                if reports {
                    let code = match button {
                        mouse::Button::Left => 0,
                        mouse::Button::Middle => 1,
                        mouse::Button::Right => 2,
                        _ => return,
                    };
                    state.reporting = Some(*button);
                    self.terminal.with(|screen| {
                        let rows = Plan::new(screen, bounds.height, line).rows();
                        self.report(screen, &rows, state, at(point), code, false);
                    });
                    shell.capture_event();
                    return;
                }
                match button {
                    mouse::Button::Left => {
                        let click = mouse::Click::new(point, mouse::Button::Left, state.click);
                        state.click = Some(click);
                        let link = self.terminal.with(|screen| {
                            let rows = Plan::new(screen, bounds.height, line).rows();
                            let (cell, side) = cell_at(&rows, at(point), width, screen.term.grid().columns())?;
                            if state.modifiers.command()
                                && let Some((address, _, _)) = link_at(screen, cell)
                            {
                                return Some(address);
                            }
                            let kind = match click.kind() {
                                _ if state.modifiers.alt() => SelectionType::Block,
                                mouse::click::Kind::Single => SelectionType::Simple,
                                mouse::click::Kind::Double => SelectionType::Semantic,
                                mouse::click::Kind::Triple => SelectionType::Lines,
                            };
                            match &mut screen.term.selection {
                                Some(selection) if state.modifiers.shift() => selection.update(cell, side),
                                selection => *selection = Some(Selection::new(kind, cell, side)),
                            }
                            None
                        });
                        match link {
                            Some(address) => shell.publish((self.act)(Act::Open(address))),
                            None => state.selecting = true,
                        }
                    }
                    mouse::Button::Middle if self.style.paste_on_middle_click => {
                        shell.publish((self.act)(Act::PastePrimary));
                    }
                    mouse::Button::Right => shell.publish((self.act)(match self.style.right_click {
                        RightClick::Menu => Act::Menu(point),
                        RightClick::Paste => Act::Paste,
                    })),
                    _ => {}
                }
                shell.capture_event();
                shell.request_redraw();
            }
            mouse::Event::ButtonReleased(button) => {
                if state.reporting.take() == Some(*button) {
                    let code = match button {
                        mouse::Button::Middle => 1,
                        mouse::Button::Right => 2,
                        _ => 0,
                    };
                    self.terminal.with(|screen| {
                        let rows = Plan::new(screen, bounds.height, line).rows();
                        self.report(screen, &rows, state, at(state.pointer), code, true);
                    });
                } else if *button == mouse::Button::Left && std::mem::take(&mut state.selecting) {
                    let text = self.terminal.with(|screen| screen.term.selection_to_string());
                    if let Some(text) = text.filter(|text| !text.is_empty() && self.style.copy_on_select) {
                        shell.publish((self.act)(Act::Copy(text)));
                    }
                    shell.request_redraw();
                }
            }
            mouse::Event::CursorMoved { position } => {
                let before = state.pointer;
                state.pointer = *position;
                if state.selecting {
                    if bounds.contains(*position) {
                        self.terminal.with(|screen| select_to(screen, bounds.height, line, width, at(*position)));
                    }
                    shell.request_redraw();
                } else if reports && over.is_some() {
                    let drag = state.reporting.is_some() && mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION);
                    if drag || mode.contains(TermMode::MOUSE_MOTION) {
                        let held = match state.reporting {
                            Some(mouse::Button::Left) => 0,
                            Some(mouse::Button::Middle) => 1,
                            Some(mouse::Button::Right) => 2,
                            _ => 3,
                        };
                        let place = ((position.x / width) as usize, (position.y / line) as usize);
                        if state.reported.replace(place) != Some(place) {
                            self.terminal.with(|screen| {
                                let rows = Plan::new(screen, bounds.height, line).rows();
                                self.report(screen, &rows, state, at(*position), 32 + held, false);
                            });
                        }
                    }
                }
                let zones = state.zones.borrow();
                let lit = |point: Point| zones.iter().position(|(zone, _)| zone.contains(point));
                if lit(before) != lit(*position) || state.modifiers.command() {
                    shell.request_redraw();
                }
            }
            mouse::Event::WheelScrolled { delta } if over.is_some() => {
                let by = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => y * line * 3.0,
                    mouse::ScrollDelta::Pixels { y, .. } => *y,
                };
                let keys = mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL);
                if reports || keys {
                    state.wheel += by;
                    let steps = (state.wheel / line) as i32;
                    state.wheel -= steps as f32 * line;
                    let steps = if reports { steps.signum() * (steps.abs() + 2) / 3 } else { steps };
                    self.terminal.with(|screen| {
                        let rows = Plan::new(screen, bounds.height, line).rows();
                        for _ in 0..steps.abs() {
                            if reports {
                                let code = if steps > 0 { 64 } else { 65 };
                                self.report(screen, &rows, state, at(state.pointer), code, false);
                            } else {
                                let lead = if mode.contains(TermMode::APP_CURSOR) { 'O' } else { '[' };
                                self.terminal.write(format!("\x1b{lead}{}", if steps > 0 { 'A' } else { 'B' }));
                            }
                        }
                    });
                } else {
                    self.terminal.with(|screen| {
                        screen.hold_anchor();
                        screen.anchor = Plan::new(screen, bounds.height, line).moved(by);
                    });
                }
                shell.capture_event();
                shell.request_redraw();
            }
            _ => {}
        }
    }
}

/// Move a view by whole pages, or to one of its ends.
pub fn scroll(screen: &mut Screen, height: f32, line: f32, pages: f32) {
    screen.hold_anchor();
    screen.anchor = Plan::new(screen, height, line).moved(pages * (height - line * 3.0));
}

/// Bring the previous or next command's prompt to the top.
pub fn step(screen: &mut Screen, height: f32, line: f32, down: bool) {
    screen.hold_anchor();
    let plan = Plan::new(screen, height, line);
    let start = plan.start().0;
    let begins = |at: &Line| {
        matches!(plan.mark(*at), Some(Mark::Prompt(_))) && (*at == plan.top || plan.mark(*at - 1) != plan.mark(*at))
    };
    let mut at = start;
    let found = loop {
        at = if down { at + 1 } else { at - 1 };
        if at < plan.top || at > plan.bottom {
            break None;
        }
        if begins(&at) {
            break Some(at);
        }
    };
    match found {
        Some(at) => {
            let rest = plan.rest();
            let place = (at, plan.gap(at));
            screen.anchor = (place < rest).then_some(place);
        }
        None => screen.anchor = if down { None } else { Some((plan.top, 0.0)) },
    }
}

/// Scroll so that a line is in the middle of the view, unless it already shows.
pub fn reveal(screen: &mut Screen, height: f32, line: f32, target: Line) {
    screen.hold_anchor();
    let plan = Plan::new(screen, height, line);
    let shown = plan.rows();
    if shown.iter().any(|row| row.line == target && row.y >= 0.0 && row.y + line <= height) {
        return;
    }
    let half = (height / line / 2.0) as usize;
    let place = ((target - half).max(plan.top), 0.0);
    screen.anchor = (place < plan.rest()).then_some(place);
}

impl<'a, Message: 'a> From<Grid<'a, Message>> for Element<'a, Message> {
    fn from(grid: Grid<'a, Message>) -> Self {
        Self::new(grid)
    }
}
