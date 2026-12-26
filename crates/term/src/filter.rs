//! Picks out the escape sequences ATerm answers itself before the rest reaches
//! the grid. A sequence may arrive split across reads.

pub enum Piece<'a> {
    Bytes(&'a [u8]),
    /// The body of an OSC sequence, without its introducer and terminator.
    Osc(&'a [u8]),
}

const OURS: [&[u8]; 7] = [b"133", b"7", b"8", b"9", b"777", b"1337", b"7700"];
const LONGEST: usize = 64 * 1024;

#[derive(Default)]
pub struct Filter {
    held: Vec<u8>,
}

impl Filter {
    pub fn feed(&mut self, mut data: &[u8], mut out: impl FnMut(Piece)) {
        while !data.is_empty() {
            if self.held.is_empty() {
                let Some(start) = find_osc(data) else {
                    return out(Piece::Bytes(data));
                };
                if start > 0 {
                    out(Piece::Bytes(&data[..start]));
                }
                self.held.push(data[start]);
                data = &data[start + 1..];
                continue;
            }
            self.held.push(data[0]);
            data = &data[1..];
            match self.state() {
                State::More => continue,
                State::Done(end) => out(Piece::Osc(&self.held[2..end])),
                State::NotOurs => out(Piece::Bytes(&self.held)),
            }
            self.held.clear();
        }
    }

    fn state(&self) -> State {
        let held = &self.held;
        if held[1] != b']' || held.len() > LONGEST {
            return State::NotOurs;
        }
        let end = match held[held.len() - 1] {
            0x07 => Some(held.len() - 1),
            b'\\' if held[held.len() - 2] == 0x1b => Some(held.len() - 2),
            _ => None,
        };
        // Once the number is known to be ours, only the terminator matters.
        if end.is_none() && held.len() > 7 {
            return State::More;
        }
        let body = &held[2..end.unwrap_or(held.len())];
        let number = body.split(|byte| *byte == b';').next().unwrap_or_default();
        let whole = number.len() < body.len() || end.is_some();
        let ours = if whole { OURS.contains(&number) } else { OURS.iter().any(|known| known.starts_with(number)) };
        match (ours, end) {
            (false, _) => State::NotOurs,
            (true, Some(end)) => State::Done(end),
            (true, None) => State::More,
        }
    }
}

enum State {
    More,
    Done(usize),
    NotOurs,
}

fn find_osc(data: &[u8]) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = data[from..].iter().position(|byte| *byte == 0x1b).map(|at| at + from) {
        match data.get(at + 1) {
            Some(b']') | None => return Some(at),
            _ => from = at + 1,
        }
    }
    None
}
