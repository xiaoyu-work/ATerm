//! How ATerm looks: colours, type and icons.

use aterm_term::{Rgb, Scheme};
use iced::{
    Background, Border, Color, Element, Font, Length, Shadow, Theme, Vector,
    font::Weight,
    widget::{button, container, scrollable, svg, text, text_editor, text_input},
};

pub const FONTS: [&[u8]; 7] = [
    include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../../../assets/fonts/JetBrainsMono-Bold.ttf"),
    include_bytes!("../../../assets/fonts/JetBrainsMono-Italic.ttf"),
    include_bytes!("../../../assets/fonts/JetBrainsMono-BoldItalic.ttf"),
    include_bytes!("../../../assets/fonts/Geist-Regular.ttf"),
    include_bytes!("../../../assets/fonts/Geist-Medium.ttf"),
    include_bytes!("../../../assets/fonts/Geist-SemiBold.ttf"),
];

pub const UI: Font = Font::with_name("Geist");
pub const MEDIUM: Font = Font { weight: Weight::Medium, ..UI };

pub fn color(rgb: Rgb) -> Color {
    Color::from_rgb8(rgb.0, rgb.1, rgb.2)
}

const fn hex(value: u32) -> Color {
    Color::from_rgb8((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

fn ink(alpha: f32, dark: bool) -> Color {
    if dark { Color::from_rgba8(0, 0, 0, alpha) } else { Color::from_rgba8(20, 20, 18, alpha) }
}

pub const NOW: Color = hex(0xff5a3c);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub dark: bool,
    pub stage: Color,
    pub card: Color,
    pub float: Color,
    pub ink: Color,
    pub ink2: Color,
    pub ink3: Color,
    pub line: Color,
    pub fill: Color,
    pub fill2: Color,
    pub edge: Color,
    pub ok: Color,
    pub bad: Color,
    pub answer: Color,
    pub answer_edge: Color,
}

impl Look {
    /// The frame follows the terminal's own colours, so any scheme fits.
    pub fn of(scheme: &Scheme) -> Self {
        let (paper, text) = (scheme.background, scheme.foreground);
        let dark = paper.is_dark();
        let mix = |amount: f32| color(paper.mix(text, amount));
        let stage = if dark { paper.mix(Rgb(0, 0, 0), 0.36) } else { paper.mix(Rgb(20, 20, 16), 0.05) };
        let now = Rgb(0xff, 0x5a, 0x3c);
        Self {
            dark,
            stage: color(stage),
            card: color(paper),
            float: if dark { mix(0.045) } else { color(paper) },
            ink: color(text),
            ink2: mix(if dark { 0.62 } else { 0.64 }),
            ink3: mix(if dark { 0.38 } else { 0.4 }),
            line: mix(if dark { 0.07 } else { 0.08 }),
            fill: mix(0.05),
            fill2: mix(0.11),
            edge: if dark { Color::from_rgba8(255, 255, 255, 0.06) } else { ink(0.06, false) },
            ok: color(scheme.colors[2]),
            bad: color(scheme.colors[1]),
            answer: color(paper.mix(now, if dark { 0.035 } else { 0.05 })),
            answer_edge: color(paper.mix(now, if dark { 0.15 } else { 0.18 })),
        }
    }

    pub fn theme(&self) -> Theme {
        Theme::custom("ATerm", iced::theme::Palette {
            background: self.stage,
            text: self.ink,
            primary: self.ink,
            success: self.ok,
            warning: NOW,
            danger: self.bad,
        })
    }

    pub fn lift(&self) -> Shadow {
        Shadow { color: ink(if self.dark { 0.3 } else { 0.07 }, self.dark), offset: Vector::new(0.0, 1.0), blur_radius: 3.0 }
    }

    pub fn drop(&self) -> Shadow {
        Shadow { color: ink(if self.dark { 0.55 } else { 0.18 }, self.dark), offset: Vector::new(0.0, 12.0), blur_radius: 34.0 }
    }

    pub fn card(self) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style {
            background: Some(self.card.into()),
            text_color: Some(self.ink),
            border: border(14.0, self.edge),
            shadow: self.lift(),
            ..container::Style::default()
        }
    }

    pub fn floating(self) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style {
            background: Some(self.float.into()),
            text_color: Some(self.ink),
            border: border(14.0, self.edge),
            shadow: self.drop(),
            ..container::Style::default()
        }
    }

    /// A button that is only a shape while something points at it.
    pub fn quiet(self, radius: f32, on: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
        move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: match (on, hovered) {
                    (true, _) => Some(self.fill2.into()),
                    (_, true) => Some(self.fill.into()),
                    _ => None,
                },
                text_color: if on || hovered { self.ink } else { self.ink2 },
                border: Border::default().rounded(radius),
                ..button::Style::default()
            }
        }
    }

    pub fn chip(self, on: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
        move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let (fill, ink) = match (on, hovered) {
                (true, true) => (self.ink.scale_alpha(0.88), self.card),
                (true, false) => (self.ink, self.card),
                (false, true) => (self.fill2, self.ink),
                (false, false) => (self.fill, self.ink2),
            };
            button::Style {
                background: Some(fill.into()),
                text_color: ink,
                border: Border::default().rounded(99.0),
                ..button::Style::default()
            }
        }
    }

    pub fn field(self) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
        move |_, _| text_input::Style {
            background: self.fill.into(),
            border: Border::default().rounded(9.0),
            icon: self.ink3,
            placeholder: self.ink3,
            value: self.ink,
            selection: self.ink.scale_alpha(0.16),
        }
    }

    pub fn bare_field(self) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
        move |_, _| text_input::Style {
            background: Color::TRANSPARENT.into(),
            border: Border::default(),
            icon: self.ink3,
            placeholder: self.ink3,
            value: self.ink,
            selection: self.ink.scale_alpha(0.16),
        }
    }

    pub fn editor(self) -> impl Fn(&Theme, text_editor::Status) -> text_editor::Style {
        move |_, _| text_editor::Style {
            background: Color::TRANSPARENT.into(),
            border: Border::default(),
            placeholder: self.ink3,
            value: self.ink,
            selection: self.ink.scale_alpha(0.16),
        }
    }

    pub fn scroll(self) -> impl Fn(&Theme, scrollable::Status) -> scrollable::Style {
        move |theme, status| {
            let mut style = scrollable::default(theme, status);
            let active = !matches!(status, scrollable::Status::Active { .. });
            for rail in [&mut style.vertical_rail, &mut style.horizontal_rail] {
                rail.background = None;
                rail.scroller.background = Background::Color(self.ink.scale_alpha(if active { 0.22 } else { 0.1 }));
                rail.scroller.border = Border::default().rounded(9.0);
            }
            style
        }
    }

    pub fn ink2(self) -> impl Fn(&Theme) -> text::Style {
        move |_| text::Style { color: Some(self.ink2) }
    }

    pub fn ink3(self) -> impl Fn(&Theme) -> text::Style {
        move |_| text::Style { color: Some(self.ink3) }
    }
}

pub fn border(radius: f32, color: Color) -> Border {
    Border { color, width: 1.0, radius: radius.into() }
}

/// Lucide outlines (ISC), drawn at one weight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Plus,
    Close,
    Split,
    Search,
    More,
    Minimize,
    Maximize,
    Up,
    Down,
    Back,
}

impl Icon {
    fn body(self) -> &'static str {
        match self {
            Self::Plus => r#"<path d="M5 12h14M12 5v14"/>"#,
            Self::Close => r#"<path d="M18 6 6 18M6 6l12 12"/>"#,
            Self::Split => r#"<rect x="3" y="3" width="18" height="18" rx="3"/><path d="M12 3v18"/>"#,
            Self::Search => r#"<circle cx="11" cy="11" r="7"/><path d="m21 21-4.3-4.3"/>"#,
            Self::More => r#"<circle cx="5" cy="12" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/>"#,
            Self::Minimize => r#"<path d="M5 12h14"/>"#,
            Self::Maximize => r#"<rect x="5" y="5" width="14" height="14" rx="3"/>"#,
            Self::Up => r#"<path d="m18 15-6-6-6 6"/>"#,
            Self::Down => r#"<path d="m6 9 6 6 6-6"/>"#,
            Self::Back => r#"<path d="m15 18-6-6 6-6"/>"#,
        }
    }

    pub fn view<'a, Message: 'a>(self, size: f32, color: Color) -> Element<'a, Message> {
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">{}</svg>"#,
            self.body()
        );
        svg(svg::Handle::from_memory(source.into_bytes()))
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .style(move |_, _| svg::Style { color: Some(color) })
            .into()
    }
}
