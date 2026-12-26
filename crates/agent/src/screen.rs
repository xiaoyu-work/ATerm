//! What the agent shows: words as they arrive, steps as they finish, and
//! questions that wait for a key.

use std::{
    io::{self, Write},
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

pub use aterm_term::tr;
use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal,
};
use unicode_width::UnicodeWidthChar;

const DIM: &str = "\x1b[2m";
const RESET: &str = "\x1b[0m";
const GREEN: &str = "\x1b[32m";
const RED: &str = "\x1b[31m";
const FRAMES: [char; 8] = ['⠋', '⠙', '⠸', '⠴', '⠦', '⠇', '⠏', '⠹'];

/// Whether a key answers something now, instead of stopping the agent.
static ASKING: AtomicBool = AtomicBool::new(false);
/// The process group of a command that must not outlive the agent.
pub static CHILD: AtomicU32 = AtomicU32::new(0);

pub enum Decision {
    Yes,
    Always,
    No,
}

pub struct Screen {
    token: String,
    width: usize,
    /// The words of the line still being written.
    line: String,
    /// Rows that will be painted again.
    open: usize,
    fence: bool,
    table: Vec<String>,
    /// Whether the last finished row was blank, or a step.
    blank: bool,
    step: bool,
    /// Nothing was written under the question yet.
    fresh: bool,
    keys: mpsc::Receiver<KeyEvent>,
    spinner: Option<(mpsc::Sender<()>, thread::JoinHandle<()>)>,
}

fn put(text: &str) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}

fn mark(token: &str, what: &str) {
    put(&format!("\x1b]7700;{token};{what}\x07"));
}

fn leave(token: &str) {
    put(&format!("{RESET}\r\n\x1b[?25h"));
    mark(token, "end");
    let _ = terminal::disable_raw_mode();
}

impl Screen {
    pub fn begin(question: &str) -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let token = std::env::var("ATERM_TOKEN").unwrap_or_default();
        let (sender, keys) = mpsc::channel();
        thread::spawn({
            let token = token.clone();
            move || listen(&token, &sender)
        });
        let columns = terminal::size().map_or(80, |(columns, _)| columns as usize);
        let mut screen = Self {
            token,
            width: columns.saturating_sub(2).max(20),
            line: String::new(),
            open: 0,
            fence: false,
            table: Vec::new(),
            blank: false,
            step: true,
            fresh: true,
            keys,
            spinner: None,
        };
        put("\x1b[?25l");
        mark(&screen.token, "begin");
        for line in question.lines() {
            for row in wrap(&plain(line, ""), screen.width) {
                put(&format!("{row}\r\n"));
            }
        }
        mark(&screen.token, "answer");
        screen.blank = true;
        Ok(screen)
    }

    pub fn end(&mut self) {
        self.finish_text();
        if self.blank {
            // A card ends with its words, not with a gap.
            self.take_back();
        }
        put("\x1b[A");
        leave(&self.token);
    }

    // ---- Rows

    /// Paint the rows still in flux again.
    fn paint(&mut self, rows: &[String]) {
        let mut out = String::from("\r");
        if self.open > 1 {
            out.push_str(&format!("\x1b[{}A", self.open - 1));
        }
        out.push_str("\x1b[J");
        for (index, row) in rows.iter().enumerate() {
            if index > 0 {
                out.push_str("\r\n");
            }
            // An empty row still needs a letter to carry the card's mark.
            out.push_str(if row.is_empty() { " " } else { row });
            out.push_str(RESET);
        }
        put(&out);
        self.open = rows.len();
    }

    fn commit(&mut self) {
        if self.open > 0 {
            put("\r\n");
            self.open = 0;
        }
    }

    fn row(&mut self, content: &str) {
        self.commit();
        put(&format!("{}{RESET}\r\n", if content.is_empty() { " " } else { content }));
        (self.blank, self.step) = (false, false);
    }

    /// Undo the last empty row.
    fn take_back(&mut self) {
        if !self.fresh {
            put("\x1b[A\r\x1b[2K");
        }
        self.blank = false;
    }

    /// One empty row, never two.
    fn space(&mut self) {
        if !self.blank {
            self.commit();
            put(" \r\n");
            (self.blank, self.fresh) = (true, false);
        }
    }

    // ---- Waiting

    pub fn think(&mut self) {
        self.rest();
        let (stop, stopped) = mpsc::channel();
        let thread = thread::spawn(move || {
            for frame in FRAMES.iter().cycle() {
                put(&format!("\r{DIM}{frame}{RESET}"));
                if stopped.recv_timeout(Duration::from_millis(90)) != Err(mpsc::RecvTimeoutError::Timeout) {
                    break;
                }
            }
            put("\r\x1b[2K");
        });
        self.spinner = Some((stop, thread));
    }

    pub fn rest(&mut self) {
        if let Some((stop, thread)) = self.spinner.take() {
            let _ = stop.send(());
            let _ = thread.join();
        }
    }

    // ---- Words

    pub fn text(&mut self, text: &str) {
        self.rest();
        for (index, part) in text.split('\n').enumerate() {
            if index > 0 {
                self.finish_line();
            }
            self.line.push_str(&part.replace('\r', "").replace('\t', "    "));
        }
        // Rows of a table and the edges of code are only known once complete.
        let line = self.line.trim();
        let edge = line.starts_with("```") || line.bytes().all(|byte| byte == b'`');
        if !line.is_empty() && !edge && !line.starts_with('|') {
            self.lead();
            let rows = self.line_rows(&self.line, true);
            self.paint(&rows);
        }
    }

    /// Words after steps start a new paragraph.
    fn lead(&mut self) {
        if self.step && self.open == 0 {
            self.space();
        }
        self.step = false;
    }

    pub fn finish_text(&mut self) {
        self.rest();
        self.finish_line();
        self.flush_table();
        self.fence = false;
        self.commit();
    }

    fn finish_line(&mut self) {
        let line = std::mem::take(&mut self.line);
        let trimmed = line.trim();
        if trimmed.starts_with('|') && !self.fence {
            self.table.push(trimmed.to_owned());
            return;
        }
        self.flush_table();
        if trimmed.starts_with("```") {
            self.fence = !self.fence;
            return;
        }
        if trimmed.is_empty() {
            if self.fence {
                self.row(&format!("{DIM}▏"));
            } else if !self.step {
                self.space();
            }
            return;
        }
        self.lead();
        let rows = self.line_rows(&line, false);
        self.paint(&rows);
        self.commit();
        self.blank = false;
    }

    fn line_rows(&self, line: &str, open: bool) -> Vec<String> {
        if self.fence {
            return wrap(&plain(line, ""), self.width - 2).into_iter().map(|row| format!("{DIM}▏{RESET} {row}")).collect();
        }
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if trimmed.starts_with('#') && trimmed.trim_start_matches('#').starts_with(' ') {
            return wrap(&styled(trimmed.trim_start_matches('#').trim(), "\x1b[1m", open), self.width);
        }
        if trimmed.len() >= 3 && trimmed.bytes().all(|byte| byte == b'-') {
            return vec![String::new()];
        }
        if let Some(quote) = trimmed.strip_prefix('>') {
            let rows = wrap(&styled(quote.trim(), DIM, open), self.width - 2);
            return rows.into_iter().map(|row| format!("{DIM}▏{RESET} {row}")).collect();
        }
        let (sign, rest) = if let Some(rest) = trimmed.strip_prefix("- [ ] ") {
            ("○ ".to_owned(), rest)
        } else if let Some(rest) = trimmed.strip_prefix("- [x] ").or(trimmed.strip_prefix("- [X] ")) {
            ("✓ ".to_owned(), rest)
        } else if let Some(rest) = trimmed.strip_prefix("- ").or(trimmed.strip_prefix("* ")).or(trimmed.strip_prefix("+ ")) {
            ("• ".to_owned(), rest)
        } else {
            match trimmed.split_once(". ") {
                Some((number, rest)) if !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()) => {
                    (format!("{number}. "), rest)
                }
                _ => (String::new(), trimmed),
            }
        };
        let indent = if sign.is_empty() { 0 } else { indent.min(12) };
        let hang = indent + sign.chars().count();
        let rows = wrap(&styled(rest, "", open), self.width.saturating_sub(hang).max(10));
        rows.into_iter()
            .enumerate()
            .map(|(index, row)| {
                let lead = if index == 0 { format!("{}{DIM}{sign}{RESET}", " ".repeat(indent)) } else { " ".repeat(hang) };
                lead + &row
            })
            .collect()
    }

    fn flush_table(&mut self) {
        let lines = std::mem::take(&mut self.table);
        if lines.is_empty() {
            return;
        }
        self.lead();
        let cells = |line: &String| -> Vec<String> {
            line.trim_matches('|').replace("\\|", "\u{1}").split('|').map(|cell| cell.trim().replace('\u{1}', "|")).collect()
        };
        let rule = |row: &Vec<String>| row.iter().all(|cell| !cell.is_empty() && cell.bytes().all(|byte| matches!(byte, b'-' | b':')));
        let rows: Vec<Vec<String>> = lines.iter().map(cells).filter(|row| !rule(row)).collect();
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        let look = |cell: &str, base: &str| styled(cell, base, false);
        let wide = |cell: &str| look(cell, "").iter().map(|(letter, _)| letter.width().unwrap_or(0)).sum::<usize>();
        let widths: Vec<usize> =
            (0..columns).map(|column| rows.iter().filter_map(|row| row.get(column)).map(|cell| wide(cell)).max().unwrap_or(0)).collect();
        let fits = widths.iter().sum::<usize>() + columns.saturating_sub(1) * 3 <= self.width;
        for (index, row) in rows.iter().enumerate() {
            if fits {
                let base = if index == 0 { "\x1b[1m" } else { "" };
                let mut out = String::new();
                for (column, cell) in row.iter().enumerate() {
                    let cells = look(cell, base);
                    out.push_str(&wrap(&cells, self.width).concat());
                    out.push_str(RESET);
                    out.push_str(&" ".repeat(widths[column] - wide(cell) + 3));
                }
                self.row(out.trim_end());
            } else if index > 0 {
                // Too wide for columns: one row becomes a few lines.
                for (column, cell) in row.iter().enumerate() {
                    let head = rows[0].get(column).map_or("", String::as_str);
                    for line in wrap(&look(&format!("{head}: {cell}"), if column == 0 { "\x1b[1m" } else { "" }), self.width) {
                        self.row(&line);
                    }
                }
                self.space();
            }
        }
    }

    // ---- Steps

    /// Show a step that is still going, with the last lines it printed.
    pub fn going(&mut self, frame: usize, label: &str, tail: &[String]) {
        self.lead_step();
        let mut rows = vec![format!("{DIM}{} {}", FRAMES[frame % FRAMES.len()], cut(label, self.width - 2))];
        rows.extend(tail.iter().map(|line| format!("{DIM}  {}", cut(line, self.width - 2))));
        self.paint(&rows);
    }

    pub fn done(&mut self, ok: bool, label: &str, note: &str, tail: &[String]) {
        self.lead_step();
        let sign = if ok { format!("{GREEN}✓") } else { format!("{RED}✗") };
        let room = self.width.saturating_sub(4 + visible(note));
        let mut rows = vec![format!("{sign}{RESET} {DIM}{}{RESET}  {note}", cut(label, room.max(10)))];
        rows.extend(tail.iter().map(|line| format!("{DIM}  {}", cut(line, self.width - 2))));
        self.paint(&rows);
        self.commit();
        (self.blank, self.step) = (false, true);
    }

    fn lead_step(&mut self) {
        if !self.step && self.open == 0 && !self.blank {
            self.space();
        }
        self.step = true;
    }

    pub fn problem(&mut self, message: &str) {
        self.finish_text();
        self.space();
        for line in message.lines() {
            for row in wrap(&plain(line, RED), self.width) {
                self.row(&row);
            }
        }
    }

    // ---- Decisions

    fn key(&mut self) -> KeyEvent {
        // Whatever was typed before the question was not an answer to it.
        self.keys.try_iter().count();
        ASKING.store(true, Ordering::Release);
        let key = self.keys.recv().unwrap_or(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        ASKING.store(false, Ordering::Release);
        key
    }

    /// Show what is about to happen; ATerm puts the choices into the empty row under it.
    pub fn ask(&mut self, kind: &str, rows: &[String]) -> Decision {
        self.finish_text();
        let after_words = !self.step;
        if self.blank {
            // The question brings its own room.
            self.take_back();
        }
        let height = terminal::size().map_or(24, |(_, rows)| rows as usize);
        let most = height.saturating_sub(8).max(4);
        let width = self.width;
        let mut shown: Vec<String> = Vec::new();
        for row in rows {
            if kind == "run" {
                // A command is shown whole, however long it is.
                shown.extend(wrap_styled(row, width));
            } else {
                shown.push(cut_styled(row, width));
            }
        }
        if shown.len() > most && kind != "run" {
            let hidden = shown.len() - most + 1;
            shown.truncate(most - 1);
            shown.push(format!("{DIM}… {hidden} {}", tr("more lines", "行未显示")));
        }
        shown.push(String::from(" "));
        mark(&self.token, kind);
        for (index, row) in shown.iter().enumerate() {
            put(&format!("{}{row}{RESET}", if index > 0 { "\r\n" } else { "" }));
        }
        let decision = loop {
            match self.key().code {
                KeyCode::Enter | KeyCode::Char('y') => break Decision::Yes,
                KeyCode::Char('a' | 'A') => break Decision::Always,
                KeyCode::Esc | KeyCode::Char('n') => break Decision::No,
                _ => {}
            }
        };
        put(&format!("\x1b[{}A\r\x1b[J", shown.len() - 1));
        mark(&self.token, "answer");
        // The step that follows sits where the question was.
        self.step = !after_words;
        decision
    }

    /// Let the user pick an option or write an answer of their own.
    pub fn choose(&mut self, question: &str, options: &[String]) -> Option<String> {
        self.finish_text();
        self.space();
        let mut picked = 0;
        let mut own = String::new();
        let answer = loop {
            let mut rows = wrap(&styled(question, "\x1b[1m", false), self.width);
            for (index, option) in options.iter().enumerate() {
                let on = index == picked && own.is_empty();
                let sign = if on { "\x1b[36m›" } else { " " };
                rows.push(format!("{sign} {}{} {}", if on { "" } else { DIM }, index + 1, cut(option, self.width - 6)));
            }
            if options.is_empty() || !own.is_empty() {
                rows.push(format!("\x1b[36m›{RESET} {}{DIM}▏", cut(&own, self.width - 4)));
            }
            self.paint(&rows);
            let key = self.key();
            match key.code {
                KeyCode::Esc => break None,
                KeyCode::Enter if !own.trim().is_empty() => break Some(own.trim().to_owned()),
                KeyCode::Enter if !options.is_empty() => break Some(options[picked].clone()),
                KeyCode::Up if !options.is_empty() => picked = (picked + options.len() - 1) % options.len(),
                KeyCode::Down if !options.is_empty() => picked = (picked + 1) % options.len(),
                KeyCode::Backspace => {
                    own.pop();
                }
                KeyCode::Char(digit) if own.is_empty() && digit.to_digit(10).is_some_and(|n| n >= 1 && n as usize <= options.len()) => {
                    break Some(options[digit as usize - '1' as usize].clone());
                }
                KeyCode::Char(letter) => own.push(letter),
                _ => {}
            }
        };
        self.paint(&[]);
        let shown = answer.clone().unwrap_or_else(|| tr("No answer", "没有回答").into());
        self.done(answer.is_some(), question.lines().next().unwrap_or_default(), &cut(&shown, self.width / 2), &[]);
        answer
    }
}

fn listen(token: &str, keys: &mpsc::Sender<KeyEvent>) {
    while let Ok(event) = event::read() {
        let Event::Key(key) = event else { continue };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let interrupt = key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
        if interrupt || (key.code == KeyCode::Esc && !ASKING.load(Ordering::Acquire)) {
            crate::tools::stop(CHILD.load(Ordering::Acquire));
            leave(token);
            std::process::exit(130);
        }
        if keys.send(key).is_err() {
            break;
        }
    }
}

// ---- Styled letters

type Letters = Vec<(char, String)>;

fn plain(text: &str, style: &str) -> Letters {
    text.chars().filter(|letter| !letter.is_control()).map(|letter| (letter, style.to_owned())).collect()
}

/// Read inline Markdown. While a line is still `open`, a sign without its
/// partner already takes effect, so words do not change their look later.
fn styled(text: &str, base: &str, open: bool) -> Letters {
    let mut out = Letters::new();
    let mut rest = text;
    while let Some(letter) = rest.chars().next() {
        let pairs: [(&str, &str); 5] = [("`", "\x1b[36m"), ("**", "\x1b[1m"), ("__", "\x1b[1m"), ("~~", "\x1b[9m"), ("*", "\x1b[3m")];
        let pair = pairs.iter().find(|(sign, _)| rest.starts_with(sign));
        if let Some((sign, style)) = pair {
            let inner = &rest[sign.len()..];
            let close = inner.find(sign).filter(|end| *end > 0);
            let tight = !inner.starts_with(' ');
            if let Some(end) = close.or((open && tight && !inner.is_empty()).then_some(inner.len())).filter(|_| tight || *sign == "`") {
                let style = format!("{base}{style}");
                if *sign == "`" {
                    out.extend(plain(&inner[..end], &style));
                } else {
                    out.extend(styled(&inner[..end], &style, open));
                }
                rest = &inner[(end + sign.len()).min(inner.len())..];
                continue;
            }
        }
        if letter == '['
            && let Some((label, after)) = rest[1..].split_once("](")
            && let Some((address, after)) = after.split_once(')')
            && !label.contains('\n')
        {
            out.extend(styled(label, &format!("{base}\x1b[4m"), open));
            if !label.contains(address) && !address.starts_with('#') {
                out.extend(plain(&format!(" ({address})"), &format!("{base}{DIM}")));
            }
            rest = after;
            continue;
        }
        if letter == '\\' && rest[1..].starts_with(|next: char| next.is_ascii_punctuation()) {
            let next = rest[1..].chars().next().unwrap_or_default();
            out.push((next, base.to_owned()));
            rest = &rest[2..];
            continue;
        }
        if !letter.is_control() {
            out.push((letter, base.to_owned()));
        }
        rest = &rest[letter.len_utf8()..];
    }
    out
}

fn wide(letter: char) -> bool {
    letter.width() == Some(2)
}

/// Break letters into rows, between words where there are any.
fn wrap(letters: &Letters, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let (mut start, mut column, mut space) = (0, 0, None);
    for (index, (letter, _)) in letters.iter().enumerate() {
        let size = letter.width().unwrap_or(0);
        // Closing marks may hang over the edge rather than start a row.
        let hangs = "，。、；：！？）】」』》".contains(*letter);
        if column + size > width && !hangs {
            let end = space.filter(|space| *space > start).unwrap_or(index);
            rows.push(join(&letters[start..end]));
            start = end;
            while start < index && letters[start].0 == ' ' {
                start += 1;
            }
            column = letters[start..index].iter().map(|(letter, _)| letter.width().unwrap_or(0)).sum();
            space = None;
        }
        column += size;
        if *letter == ' ' || wide(*letter) {
            space = Some(index + 1);
        } else if letters.get(index + 1).is_some_and(|(next, _)| wide(*next)) {
            space = Some(index + 1);
        }
    }
    rows.push(join(&letters[start..]));
    rows
}

fn join(letters: &[(char, String)]) -> String {
    let mut out = String::new();
    let mut current = "";
    for (letter, style) in letters {
        if style != current {
            out.push_str(RESET);
            out.push_str(style);
            current = style;
        }
        out.push(*letter);
    }
    if !current.is_empty() {
        out.push_str(RESET);
    }
    out
}

/// Cut plain text to a width, keeping its beginning.
fn cut(text: &str, width: usize) -> String {
    let text: String = text.chars().map(|letter| if letter.is_control() { ' ' } else { letter }).collect();
    let mut used = 0;
    let mut out = String::new();
    for letter in text.chars() {
        used += letter.width().unwrap_or(0);
        if used >= width {
            out.push('…');
            break;
        }
        out.push(letter);
    }
    out
}

/// Break text that already carries colours, after its first two cells.
fn wrap_styled(text: &str, width: usize) -> Vec<String> {
    let mut rows = vec![String::new()];
    let mut used = 0;
    let mut escape = false;
    for letter in text.chars() {
        if letter == '\x1b' || escape {
            escape = letter != 'm';
        } else {
            used += letter.width().unwrap_or(0);
            if used > width {
                rows.push("  ".into());
                used = 2 + letter.width().unwrap_or(0);
            }
        }
        let letter = if letter.is_control() && letter != '\x1b' { ' ' } else { letter };
        rows.last_mut().expect("starts with one row").push(letter);
    }
    rows
}

/// The same as [`cut`] for text that already carries colours.
fn cut_styled(text: &str, width: usize) -> String {
    let mut used = 0;
    let mut out = String::new();
    let mut escape = false;
    for letter in text.chars() {
        if letter == '\x1b' || escape {
            escape = letter != 'm';
            out.push(letter);
            continue;
        }
        used += letter.width().unwrap_or(0);
        if used >= width {
            out.push('…');
            break;
        }
        out.push(if letter.is_control() { ' ' } else { letter });
    }
    out
}

fn visible(text: &str) -> usize {
    let mut escape = false;
    text.chars()
        .filter(|letter| {
            let skip = escape || *letter == '\x1b';
            escape = if *letter == '\x1b' { true } else { escape && *letter != 'm' };
            !skip
        })
        .map(|letter| letter.width().unwrap_or(0))
        .sum()
}
