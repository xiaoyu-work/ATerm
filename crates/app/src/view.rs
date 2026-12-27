//! How a window is put together.

use iced::{
    Center, Element, Fill, Length, Padding, Shrink, border,
    widget::{
        Id, button, column, container, mouse_area, opaque, pane_grid, pin, row, scrollable, space, stack, text, text_editor,
        text_input,
    },
    window,
};

use crate::{
    app::{App, Content, Item, Menu, Message, Pane, PaneId, Tab, Window},
    grid::{Grid, Style},
    keys::Action,
    look::{self, Icon, MEDIUM, NOW},
    settings, tr,
};

pub const RENAME: &str = "rename";
pub const SEARCH: &str = "search";
pub const FIND: &str = "find";
pub const PALETTE: &str = "palette";

type View<'a> = Element<'a, Message>;

pub fn composer_id(pane: PaneId) -> Id {
    Id::from(format!("composer-{pane}"))
}

pub fn window(app: &App, id: window::Id) -> View<'_> {
    let Some(window) = app.windows.get(&id) else {
        return space().into();
    };
    let look = app.look;
    let body: View = match window.tabs.get(window.active) {
        Some(Tab { content: Content::Panes { panes, focus }, .. }) => self::panes(app, id, window, panes, *focus),
        Some(_) => settings::view(app, id, &window.settings),
        None => space().into(),
    };
    let body = container(body).width(Fill).height(Fill);
    let mut page = column![bar(app, id, window)];
    if let Some(problem) = &app.problem {
        let line = text(problem).size(12).style(move |_| text::Style { color: Some(look.bad) });
        page = page.push(container(line).padding(Padding { top: 0.0, right: 18.0, bottom: 8.0, left: 18.0 }));
    }
    let square = window.maximized || window.fullscreen || cfg!(not(target_os = "linux"));
    let page = container(page.push(body)).width(Fill).height(Fill).style(move |_| container::Style {
        background: Some(look.card.into()),
        border: border::rounded(if square { 0.0 } else { 14.0 }),
        ..container::Style::default()
    });

    let mut layers = stack![page].width(Fill).height(Fill);
    if !square {
        layers = layers.push(edges(id));
    }
    if let Some(palette) = &window.palette {
        let items = app.choices(id, palette);
        layers = layers.push(shade(id, self::palette(app, id, &palette.query, palette.connect, palette.picked, items)));
    }
    if let Some(menu) = &window.menu {
        layers = layers.push(self::menu(app, id, window, menu));
    }
    if let Some(question) = &window.question {
        let buttons = row![
            pill(app, tr("Cancel", "取消"), false, Message::Answer(id, false)),
            pill(app, question.accept, true, Message::Answer(id, true)),
        ]
        .spacing(8);
        let mut card = column![text(&question.title).font(MEDIUM).size(14)].spacing(10);
        if !question.detail.is_empty() {
            let detail = text(&question.detail).font(app.font).size(12).style(look.ink2());
            card = card.push(container(detail).max_height(150.0).clip(true));
        }
        let card = card.push(container(buttons).align_right(Fill).padding(Padding::ZERO.top(6.0)));
        let card = container(card).padding(18).width(400).style(look.floating());
        layers = layers.push(shade_with(Message::Answer(id, false), container(opaque(card)).center(Fill)));
    }
    layers.into()
}

fn icon_button<'a>(app: &App, icon: Icon, message: Message) -> View<'a> {
    let look = app.look;
    button(container(icon.view(16.0, look.ink2)).center(Fill))
        .width(28)
        .height(28)
        .padding(0)
        .style(look.quiet(9.0, false))
        .on_press(message)
        .into()
}

pub fn pill<'a>(app: &App, label: &'a str, on: bool, message: Message) -> View<'a> {
    let face = text(label).font(MEDIUM).size(12.5).line_height(1.0);
    button(container(face).center_y(Fill)).height(30).padding([0, 14]).style(app.look.chip(on)).on_press(message).into()
}

fn short(title: &str, most: usize) -> String {
    let mut width = 0;
    let mut out = String::new();
    for letter in title.chars() {
        width += if letter as u32 >= 0x1100 { 2 } else { 1 };
        if width > most {
            out.push('…');
            break;
        }
        out.push(letter);
    }
    out
}

/// Tabs share the bar equally: wide while there is room, narrower as more
/// open, and past that they scroll.
const WIDEST: f32 = 220.0;
const NARROWEST: f32 = 76.0;
const APART: f32 = 3.0;

pub fn tabs_id(id: window::Id) -> Id {
    Id::from(format!("tabs-{id:?}"))
}

fn finding(window: &Window) -> Option<(&Pane, &crate::app::Find)> {
    match &window.tabs.get(window.active)?.content {
        Content::Panes { panes, focus } => panes.get(*focus).and_then(|pane| Some((pane, pane.find.as_ref()?))),
        Content::Settings => None,
    }
}

/// How wide each tab is, and how much room they have together.
pub fn tab_width(window: &Window) -> (f32, f32) {
    // The buttons on both sides, and a place to grab the window by.
    let tools = if finding(window).is_some() { 365.0 } else { 93.0 };
    let controls = if cfg!(target_os = "macos") { 69.0 } else { 106.0 };
    let free = (window.size.width - 18.0 - 31.0 - 40.0 - tools - controls).max(NARROWEST);
    let count = window.tabs.len().max(1) as f32;
    let width = ((free + APART) / count - APART).clamp(NARROWEST, WIDEST);
    (width, free.min((width + APART) * count - APART))
}

/// How far to scroll for the active tab to sit in the middle.
pub fn tab_offset(window: &Window) -> f32 {
    let (width, room) = tab_width(window);
    ((width + APART) * window.active as f32 - (room - width) / 2.0).max(0.0)
}

fn bar<'a>(app: &'a App, id: window::Id, window: &'a Window) -> View<'a> {
    let (width, room) = tab_width(window);
    let mut tabs = row![].spacing(APART);
    for (index, tab) in window.tabs.iter().enumerate() {
        tabs = tabs.push(self::tab(app, id, window, tab, index == window.active, width));
    }
    let tabs = scrollable(tabs)
        .id(tabs_id(id))
        .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden()))
        .width(room);
    let tabs = mouse_area(tabs).on_scroll(move |delta| Message::TabScroll(id, delta));
    let empty = mouse_area(container(space()).width(Fill).height(Fill))
        .on_press(Message::Move(id))
        .on_double_click(Message::Maximize(id))
        .on_release(Message::DragEnd(id));
    let mut line = row![].spacing(3).align_y(Center).height(44).padding([0, 9]);
    if cfg!(target_os = "macos") && !window.fullscreen {
        line = line.push(space().width(66));
    }
    line = line
        .push(tabs)
        .push(icon_button(app, Icon::Plus, Message::Do(id, Action::NewTab)))
        .push(empty);
    line = match finding(window) {
        Some((pane, find)) => line.push(self::find(app, pane, find)),
        None => line
            .push(icon_button(app, Icon::Split, Message::Do(id, Action::SplitRight)))
            .push(icon_button(app, Icon::Search, Message::Do(id, Action::Find)))
            .push(icon_button(app, Icon::More, Message::More(id))),
    };
    if cfg!(not(target_os = "macos")) {
        line = line
            .push(space().width(10))
            .push(icon_button(app, Icon::Minimize, Message::Minimize(id)))
            .push(icon_button(app, Icon::Maximize, Message::Maximize(id)))
            .push(icon_button(app, Icon::Close, Message::Window(id, window::Event::CloseRequested)));
    }
    line.into()
}

fn tab<'a>(app: &'a App, id: window::Id, window: &'a Window, tab: &'a Tab, on: bool, width: f32) -> View<'a> {
    let look = app.look;
    let ink = if on { look.ink } else { look.ink3 };
    if let Some((_, name)) = window.renaming.as_ref().filter(|(renamed, _)| *renamed == tab.id) {
        let field = text_input("", name)
            .id(RENAME)
            .size(12.5)
            .width(width)
            .padding([5, 10])
            .style(look.field())
            .on_input(move |text| Message::Rename(id, text))
            .on_submit(Message::RenameDone(id));
        return field.into();
    }
    // Pointing at a tab turns its dot into the way to close it.
    let mark: View = if window.over == Some(tab.id) {
        let cross = container(Icon::Close.view(11.0, look.ink2)).center(Fill);
        button(cross).width(14).height(14).padding(0).style(look.quiet(7.0, false)).on_press(Message::Close(id, tab.id)).into()
    } else {
        container(if matches!(tab.content, Content::Settings) { space().into() } else { dot(app, tab) }).center(14).into()
    };
    let title = short(&tab.title(), ((width - 40.0) / 6.6) as usize);
    let title = text(title).font(if on { MEDIUM } else { look::UI }).size(12.5).wrapping(text::Wrapping::None);
    let face = row![mark, title.style(move |_| text::Style { color: Some(ink) })].spacing(6).align_y(Center);
    let face = container(face).width(width).height(30).padding([0, 10]).align_y(Center).clip(true);
    let face = face.style(move |_| container::Style {
        background: on.then_some(look.fill.into()),
        border: border::rounded(9),
        ..container::Style::default()
    });
    mouse_area(face)
        .on_press(Message::Drag(id, tab.id))
        .on_release(Message::DragEnd(id))
        .on_double_click(Message::Do(id, Action::RenameTab))
        .on_middle_press(Message::Close(id, tab.id))
        .on_enter(Message::Over(id, Some(tab.id)))
        .on_exit(Message::Over(id, None))
        .into()
}

/// Green after success, red after failure, a ring while something runs.
fn dot<'a>(app: &App, tab: &Tab) -> View<'a> {
    let look = app.look;
    let mut fill = look.ink3;
    let mut ring = false;
    if let Content::Panes { panes, focus } = &tab.content
        && let Some(pane) = panes.get(*focus)
    {
        ring = panes.iter().any(|(_, pane)| {
            pane.terminal.as_ref().is_some_and(|terminal| terminal.with(|screen| screen.is_running()))
        });
        let last = pane.terminal.as_ref().and_then(|terminal| terminal.with(|screen| screen.last_code()));
        fill = match last {
            _ if pane.ended || pane.problem.is_some() => look.bad,
            Some(0) => look.ok,
            Some(_) => look.bad,
            None => look.ink3,
        };
    }
    container(space())
        .width(7)
        .height(7)
        .style(move |_| container::Style {
            background: (!ring).then_some(fill.into()),
            border: iced::Border { color: NOW, width: if ring { 1.6 } else { 0.0 }, radius: 3.5.into() },
            ..container::Style::default()
        })
        .into()
}

fn panes<'a>(
    app: &'a App,
    id: window::Id,
    window: &'a Window,
    panes: &'a pane_grid::State<Pane>,
    focus: pane_grid::Pane,
) -> View<'a> {
    let look = app.look;
    let lined = panes.len() > 1 && panes.maximized().is_none();
    let quiet = window.menu.is_none() && window.palette.is_none() && window.question.is_none() && window.renaming.is_none();
    let grid = pane_grid(panes, |place, pane, _| {
        let on = place == focus;
        let paper = container(self::pane(app, pane, on && quiet && pane.find.is_none()));
        pane_grid::Content::new(paper.style(move |_| if lined { look.card.into() } else { container::Style::default() }))
    })
    .spacing(1)
    .min_size(120)
    .on_click(move |place| Message::PaneClick(id, place))
    .on_resize(8, move |event| Message::PaneResize(id, event))
    .style(move |_| pane_grid::Style {
        hovered_region: pane_grid::Highlight { background: look.fill2.into(), border: border::rounded(0) },
        picked_split: pane_grid::Line { color: look.ink3, width: 1.0 },
        hovered_split: pane_grid::Line { color: look.ink3, width: 1.0 },
    });
    // The gap between panes shows what is behind them: one thin line.
    container(grid).style(move |_| if lined { look.line.into() } else { container::Style::default() }).into()
}

fn pane<'a>(app: &'a App, pane: &'a Pane, focused: bool) -> View<'a> {
    let look = app.look;
    let id = pane.id;
    let Some(terminal) = &pane.terminal else {
        let detail = text(pane.problem.as_deref().unwrap_or_default()).size(12.5).style(look.ink2());
        let again = pill(app, tr("Try again", "重试"), true, Message::Restart(id));
        let page = column![text(pane.target.title()).font(MEDIUM).size(15), detail, again].spacing(12).align_x(Center);
        return container(page).center(Fill).into();
    };
    let style = Style {
        look,
        scheme: &app.scheme,
        font: app.font,
        size: app.config.font_size,
        line: app.line(),
        ligatures: app.config.ligatures,
        bold_is_bright: app.config.bold_is_bright,
        alt_is_meta: app.config.alt_is_meta,
        copy_on_select: app.config.copy_on_select,
        paste_on_middle_click: app.config.paste_on_middle_click,
        right_click: app.config.right_click,
    };
    let composer = pane.composer.as_ref().map(|composer| self::composer(app, id, &composer.content));
    let grid = Grid::new(terminal, style, &app.shortcuts, focused && !pane.ended, composer, move |act| Message::Act(id, act));
    let mut layers = stack![grid].width(Fill).height(Fill);
    if pane.ended {
        let local = matches!(pane.target, aterm_term::Target::Local { .. });
        let (ended, again) = if local {
            (tr("It ended", "已退出"), tr("Open again ↵", "重新打开 ↵"))
        } else {
            (tr("Disconnected", "已断开"), tr("Reconnect ↵", "重新连接 ↵"))
        };
        let again = button(text(again).font(MEDIUM).size(13))
            .padding(0)
            .style(|_, _| button::Style { text_color: NOW, ..button::Style::default() })
            .on_press(Message::Restart(id));
        let line = row![text(ended).size(13).style(look.ink2()), again].spacing(16);
        layers = layers.push(container(line).center_x(Fill).align_bottom(Fill).padding(18));
    }
    layers.into()
}

/// Finding text takes the place of the bar's own buttons.
fn find<'a>(app: &'a App, pane: &'a Pane, find: &'a crate::app::Find) -> View<'a> {
    let look = app.look;
    let id = pane.id;
    let found = pane.terminal.as_ref().and_then(|terminal| {
        terminal.with(|screen| {
            screen.search.as_ref().map(|search| (search.current + usize::from(!search.matches.is_empty()), search.matches.len()))
        })
    });
    let count = found.map(|(at, all)| format!("{at}/{all}")).unwrap_or_default();
    let field = text_input(tr("Find", "查找"), &find.query)
        .id(FIND)
        .size(13)
        .width(180)
        .padding(4)
        .style(look.bare_field())
        .on_input(move |query| Message::Find(id, query))
        .on_submit(Message::FindStep(id, true));
    let toggle = |label: &'a str, on: bool, message: Message| {
        let face = container(text(label).font(MEDIUM).size(12).line_height(1.0)).center(Fill);
        button(face)
            .width(28)
            .height(28)
            .padding(0)
            .style(move |_, _| button::Style { text_color: if on { look.ink } else { look.ink3 }, ..button::Style::default() })
            .on_press(message)
    };
    row![
        field,
        text(count).size(12).style(look.ink3()),
        toggle("Aa", find.case, Message::FindCase(id)),
        toggle(".*", find.regex, Message::FindRegex(id)),
        icon_button(app, Icon::Up, Message::FindStep(id, true)),
        icon_button(app, Icon::Down, Message::FindStep(id, false)),
        icon_button(app, Icon::Close, Message::FindClose(id)),
    ]
    .spacing(2)
    .align_y(Center)
    .into()
}

/// Where a question is written, right at the prompt.
fn composer<'a>(app: &'a App, id: PaneId, content: &'a text_editor::Content) -> View<'a> {
    let look = app.look;
    let line = app.line();
    let sign = text("@").font(iced::Font { weight: iced::font::Weight::Bold, ..app.font }).size(app.config.font_size);
    let sign = container(sign.line_height(text::LineHeight::Absolute(line.into())).color(NOW)).width(26).padding(Padding::ZERO.left(7.0));
    let empty = content.is_empty();
    let first = content.cursor().position.line == 0;
    let last = content.cursor().position.line + 1 >= content.line_count();
    let editor = text_editor(content)
        .id(composer_id(id))
        .font(app.font)
        .size(app.config.font_size)
        .line_height(text::LineHeight::Absolute(line.into()))
        .height(Shrink)
        .max_height(200.0)
        .padding(0)
        .style(look.editor())
        .on_action(move |action| Message::Compose(id, action))
        .key_binding(move |press| {
            use iced::keyboard::{Key, key::Named};
            use text_editor::Binding;
            let custom = |message| Some(Binding::Custom(message));
            match press.key.as_ref() {
                Key::Named(Named::Enter) if !press.modifiers.shift() => custom(Message::Send(id)),
                Key::Named(Named::Escape) => custom(Message::Dismiss(id)),
                Key::Named(Named::Backspace) if empty => custom(Message::Dismiss(id)),
                Key::Character("c") if press.modifiers.control() && !cfg!(target_os = "macos") && empty => custom(Message::Dismiss(id)),
                Key::Named(Named::ArrowUp) if first => custom(Message::Recall(id, true)),
                Key::Named(Named::ArrowDown) if last => custom(Message::Recall(id, false)),
                _ => Binding::from_key_press(press),
            }
        });
    // Paper underneath hides the prompt this takes the place of.
    let page = container(row![sign, editor]).padding(Padding::ZERO.right(18.0)).width(Fill);
    page.style(move |_| look.card.into()).into()
}

fn palette<'a>(app: &'a App, id: window::Id, query: &str, connect: bool, picked: usize, items: Vec<Item>) -> View<'a> {
    let look = app.look;
    let hint = if connect { "user@host" } else { tr("Commands", "命令") };
    let field = text_input(hint, query)
        .id(SEARCH)
        .size(14)
        .padding([13, 16])
        .style(look.bare_field())
        .on_input(move |query| Message::PaletteInput(id, query))
        .on_submit(Message::PaletteDone(id));
    let rows = items.into_iter().enumerate().map(|(index, item)| {
        let face = row![text(item.label).size(13), space().width(Fill), text(item.hint).size(12).style(look.ink3())].align_y(Center);
        button(container(face).center_y(Fill))
            .width(Fill)
            .height(34)
            .padding([0, 12])
            .style(look.quiet(9.0, index == picked))
            .on_press(Message::PalettePick(id, index))
            .into()
    });
    let list = scrollable(column(rows).padding(6)).id(PALETTE).style(look.scroll()).height(Shrink);
    let card = column![field, container(list).max_height(350.0)];
    let card = container(opaque(container(card).width(500).style(look.floating())));
    card.center_x(Fill).padding(Padding::ZERO.top(66.0)).into()
}

fn menu<'a>(app: &'a App, id: window::Id, window: &Window, menu: &'a Menu) -> View<'a> {
    let look = app.look;
    let mut height = 12.0;
    let rows = menu.items.iter().map(|item| match item {
        None => {
            height += 9.0;
            let rule = container(space()).width(Fill).height(1).style(move |_| look.line.into());
            container(rule).padding([4, 8]).into()
        }
        Some(item) => {
            height += 28.0;
            let hint = text(&item.hint).size(12).style(look.ink3());
            let face = row![text(&item.label).size(12.5), space().width(Fill), hint].align_y(Center);
            button(container(face).center_y(Fill))
                .width(Fill)
                .height(28)
                .padding([0, 10])
                .style(move |theme, status| button::Style { text_color: look.ink, ..look.quiet(8.0, false)(theme, status) })
                .on_press(Message::Menu(id, Box::new(item.message.clone())))
                .into()
        }
    });
    let rows: Vec<View> = rows.collect();
    let x = menu.at.x.min(window.size.width - 238.0).max(6.0);
    let y = menu.at.y.min(window.size.height - height - 8.0).max(6.0);
    let card = container(column(rows)).padding(6).width(230).style(look.floating());
    shade(id, pin(opaque(card)).x(x).y(y))
}

fn shade<'a>(id: window::Id, content: impl Into<View<'a>>) -> View<'a> {
    shade_with(Message::Hide(id), content)
}

/// Whatever is outside the card puts it away.
fn shade_with<'a>(message: Message, content: impl Into<View<'a>>) -> View<'a> {
    let outside = mouse_area(container(space()).width(Fill).height(Fill)).on_press(message.clone()).on_right_press(message);
    stack![opaque(outside), content.into()].width(Fill).height(Fill).into()
}

/// The window's own edges, for systems that leave resizing to it.
fn edges<'a>(id: window::Id) -> View<'a> {
    use iced::{mouse::Interaction, window::Direction};
    const THIN: f32 = 5.0;
    let edge = |width: Length, height: Length, direction: Direction, interaction: Interaction| -> View<'a> {
        mouse_area(container(space()).width(width).height(height))
            .on_press(Message::Resize(id, direction))
            .interaction(interaction)
            .into()
    };
    let (thin, corner): (Length, Length) = (THIN.into(), (THIN * 2.0).into());
    let up = Interaction::ResizingDiagonallyUp;
    let down = Interaction::ResizingDiagonallyDown;
    column![
        row![
            edge(corner, thin, Direction::NorthWest, down),
            edge(Fill, thin, Direction::North, Interaction::ResizingVertically),
            edge(corner, thin, Direction::NorthEast, up),
        ],
        row![
            edge(thin, Fill, Direction::West, Interaction::ResizingHorizontally),
            space().width(Fill),
            edge(thin, Fill, Direction::East, Interaction::ResizingHorizontally),
        ]
        .height(Fill),
        row![
            edge(corner, thin, Direction::SouthWest, up),
            edge(Fill, thin, Direction::South, Interaction::ResizingVertically),
            edge(corner, thin, Direction::SouthEast, down),
        ],
    ]
    .into()
}
