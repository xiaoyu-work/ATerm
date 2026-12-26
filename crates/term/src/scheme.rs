pub const DARK: &str = "ATerm Dark";
pub const LIGHT: &str = "ATerm Light";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn hex(text: &str) -> Option<Self> {
        let value = u32::from_str_radix(text, 16).ok().filter(|_| text.len() == 6)?;
        Some(Self((value >> 16) as u8, (value >> 8) as u8, value as u8))
    }

    pub fn is_dark(self) -> bool {
        self.0 as u32 * 299 + self.1 as u32 * 587 + self.2 as u32 * 114 < 128_000
    }

    /// Move `amount` of the way towards `other`.
    pub fn mix(self, other: Self, amount: f32) -> Self {
        let at = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * amount).round() as u8;
        Self(at(self.0, other.0), at(self.1, other.1), at(self.2, other.2))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scheme {
    pub name: String,
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub colors: [Rgb; 16],
}

const OWN: &str = "\
ATerm Dark\tececea\t1a1a1b\tececea\t313134\tff6b74\t4cc38a\tf0c36d\t7aa7ff\tb79cff\t5fd0c5\tcfcecb\t6b6a67\tff8a91\t6fd9a5\tf6d490\t9bbdff\tcbb8ff\t85e0d7\tffffff
ATerm Light\t1b1b1a\tffffff\t1b1b1a\t1b1b1a\td92d3a\t1f9d61\tb7791f\t2563eb\t7c3aed\t0f8f8a\t706f6b\ta5a49f\te5484d\t30a46c\tc98a2b\t3b7bf6\t8e4ec6\t12a594\t1b1b1a
";

impl Scheme {
    /// ATerm's own two first, then the community's.
    pub fn all() -> impl Iterator<Item = Self> {
        OWN.lines().chain(include_str!("../schemes.tsv").lines()).filter_map(Self::parse)
    }

    pub fn named(name: &str, dark: bool) -> Self {
        Self::all()
            .find(|scheme| scheme.name == name)
            .or_else(|| Self::all().nth(usize::from(!dark)))
            .expect("ATerm ships two schemes of its own")
    }

    fn parse(line: &str) -> Option<Self> {
        let mut parts = line.split('\t');
        let name = parts.next()?.to_owned();
        let mut next = || Rgb::hex(parts.next()?);
        let (foreground, background, cursor) = (next()?, next()?, next()?);
        let mut colors = [foreground; 16];
        for color in &mut colors {
            *color = next()?;
        }
        Some(Self { name, foreground, background, cursor, colors })
    }

    /// The xterm palette: sixteen from the scheme, the cube and the greys.
    pub fn indexed(&self, index: u8) -> Rgb {
        match index {
            0..=15 => self.colors[index as usize],
            16..=231 => {
                let index = index - 16;
                let level = |step: u8| if step == 0 { 0 } else { 55 + step * 40 };
                Rgb(level(index / 36), level(index / 6 % 6), level(index % 6))
            }
            _ => {
                let grey = 8 + (index - 232) * 10;
                Rgb(grey, grey, grey)
            }
        }
    }
}
