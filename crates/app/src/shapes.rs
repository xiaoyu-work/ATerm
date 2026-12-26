//! Characters that have to join up from cell to cell. Fonts leave gaps between
//! rows, so lines, blocks and braille are drawn as shapes instead.

use iced::{Border, Color, Point, Rectangle, Size, advanced::Renderer as _, advanced::renderer::Quad};

/// Weights of the left, right, upper and lower arm for U+2500 to U+257F:
/// 0 none, 1 light, 2 heavy, 3 double.
const LINES: &str = "\
1100 2200 0011 0022 1100 2200 0011 0022 1100 2200 0011 0022 0101 0201 0102 0202 \
1001 2001 1002 2002 0110 0210 0120 0220 1010 2010 1020 2020 0111 0211 0121 0112 \
0122 0221 0212 0222 1011 2011 1021 1012 1022 2021 2012 2022 1101 2101 1201 2201 \
1102 2102 1202 2202 1110 2110 1210 2210 1120 2120 1220 2220 1111 2111 1211 2211 \
1121 1112 1122 2121 1221 2112 1212 2221 2212 2122 1222 2222 1100 2200 0011 0022 \
3300 0033 0301 0103 0303 3001 1003 3003 0310 0130 0330 3010 1030 3030 0311 0133 \
0333 3011 1033 3033 3301 1103 3303 3310 1130 3330 3311 1133 3333 0000 0000 0000 \
0000 0000 0000 0000 1000 0010 0100 0001 2000 0020 0200 0002 1200 0012 2100 0021";

fn fill(renderer: &mut iced::Renderer, x: f32, y: f32, width: f32, height: f32, color: Color) {
    let bounds = Rectangle::new(Point::new(x, y), Size::new(width, height));
    renderer.fill_quad(Quad { bounds, snap: true, ..Quad::default() }, color);
}

pub fn handles(letter: char) -> bool {
    matches!(letter, '\u{2500}'..='\u{2570}' | '\u{2574}'..='\u{259f}' | '\u{2800}'..='\u{28ff}')
}

pub fn draw(renderer: &mut iced::Renderer, letter: char, cell: Rectangle, color: Color) {
    match letter {
        '\u{2500}'..='\u{257f}' => lines(renderer, letter, cell, color),
        '\u{2580}'..='\u{259f}' => blocks(renderer, letter, cell, color),
        _ => braille(renderer, letter, cell, color),
    }
}

fn lines(renderer: &mut iced::Renderer, letter: char, cell: Rectangle, color: Color) {
    let thin = (cell.width / 8.0).round().max(1.0);
    let (x, y) = ((cell.x + cell.width / 2.0 - thin / 2.0).round(), (cell.y + cell.height / 2.0 - thin / 2.0).round());
    let (right, bottom) = (cell.x + cell.width, cell.y + cell.height);

    if let '\u{256d}'..='\u{2570}' = letter {
        // Three sides of the box fall outside the cell, leaving one round corner.
        let size = Size::new(cell.width * 2.0, cell.height * 2.0);
        let radius = cell.width * 0.6;
        let at = |left: bool, top: bool| {
            Point::new(if left { x } else { x + thin - size.width }, if top { y } else { y + thin - size.height })
        };
        let (origin, corner) = match letter {
            '\u{256d}' => (at(true, true), iced::border::top_left(radius)),
            '\u{256e}' => (at(false, true), iced::border::top_right(radius)),
            '\u{256f}' => (at(false, false), iced::border::bottom_right(radius)),
            _ => (at(true, false), iced::border::bottom_left(radius)),
        };
        renderer.with_layer(cell, |renderer| {
            let border = Border { color, width: thin, radius: corner };
            renderer.fill_quad(Quad { bounds: Rectangle::new(origin, size), border, ..Quad::default() }, Color::TRANSPARENT);
        });
        return;
    }

    let at = (letter as usize - 0x2500) * 5;
    let arms = &LINES.as_bytes()[at..at + 4];
    let double = (thin * 1.5).round();
    let offsets = |weight: u8| match weight {
        b'3' => [Some(-double), Some(double)],
        _ => [Some(0.0), None],
    };
    let thick = |weight: u8| if weight == b'2' { thin * 2.0 + 1.0 } else { thin };
    for (index, weight) in arms.iter().copied().enumerate().filter(|(_, weight)| *weight != b'0') {
        let thickness = thick(weight);
        let shift = (thickness - thin) / 2.0;
        // Reach across the crossing line, whatever its weight.
        let across = if index < 2 { arms[2].max(arms[3]) } else { arms[0].max(arms[1]) };
        let reach = if across == b'3' { double } else { 0.0 };
        for offset in offsets(weight).into_iter().flatten() {
            match index {
                0 => fill(renderer, cell.x, y - shift + offset, x + thin + reach - cell.x, thickness, color),
                1 => fill(renderer, x - reach, y - shift + offset, right - x + reach, thickness, color),
                2 => fill(renderer, x - shift + offset, cell.y, thickness, y + thin + reach - cell.y, color),
                _ => fill(renderer, x - shift + offset, y - reach, thickness, bottom - y + reach, color),
            }
        }
    }
}

fn blocks(renderer: &mut iced::Renderer, letter: char, cell: Rectangle, color: Color) {
    let Rectangle { x, y, width, height } = cell;
    let index = letter as u32 - 0x2580;
    match index {
        0 => fill(renderer, x, y, width, height / 2.0, color),
        1..=8 => {
            let part = height * index as f32 / 8.0;
            fill(renderer, x, y + height - part, width, part, color);
        }
        9..=15 => fill(renderer, x, y, width * (16 - index) as f32 / 8.0, height, color),
        16 => fill(renderer, x + width / 2.0, y, width / 2.0, height, color),
        17..=19 => fill(renderer, x, y, width, height, color.scale_alpha((index - 16) as f32 / 4.0)),
        20 => fill(renderer, x, y, width, height / 8.0, color),
        21 => fill(renderer, x + width * 7.0 / 8.0, y, width / 8.0, height, color),
        _ => {
            // Quadrants: upper left, upper right, lower left, lower right.
            let parts = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14][index as usize - 22];
            let (w, h) = (width / 2.0, height / 2.0);
            for (bit, dx, dy) in [(1, 0.0, 0.0), (2, w, 0.0), (4, 0.0, h), (8, w, h)] {
                if parts & bit != 0 {
                    fill(renderer, x + dx, y + dy, w, h, color);
                }
            }
        }
    }
}

fn braille(renderer: &mut iced::Renderer, letter: char, cell: Rectangle, color: Color) {
    let dots = letter as u32 - 0x2800;
    let size = (cell.width / 4.5).max(1.0);
    for (bit, column, row) in [(0, 0, 0), (1, 0, 1), (2, 0, 2), (3, 1, 0), (4, 1, 1), (5, 1, 2), (6, 0, 3), (7, 1, 3)] {
        if dots & (1 << bit) != 0 {
            let x = cell.x + cell.width * (0.25 + 0.5 * column as f32) - size / 2.0;
            let y = cell.y + cell.height * (0.125 + 0.25 * row as f32) - size / 2.0;
            let bounds = Rectangle::new(Point::new(x, y), Size::new(size, size));
            let border = Border::default().rounded(size / 2.0);
            renderer.fill_quad(Quad { bounds, border, ..Quad::default() }, color);
        }
    }
}
