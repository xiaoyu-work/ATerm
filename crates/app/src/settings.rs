//! The settings page. Every change takes effect and is saved right away.

use aterm_term::{
    Config, Profile, Scheme, Target,
    config::{CursorShape, RightClick, Theme},
};
use iced::{
    Center, Element, Fill, Padding, Task, border,
    keyboard::{Key, Modifiers, key::Named},
    widget::{button, column, container, row, scrollable, space, text, text_input},
    window,
};

use crate::{
    app::{App, Message as Main},
    keys::{Action, Chord},
    look::{self, Icon, MEDIUM},
    tr,
    view::pill,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Look,
    Terminal,
    Connections,
    Ai,
    Keys,
}

#[derive(Default)]
pub struct State {
    pub page: Page,
    pub recording: Option<Action>,
    schemes: String,
    models: Vec<String>,
    editing: Option<(Option<usize>, Draft)>,
}

/// A connection as it is typed, before it is one.
#[derive(Clone, Debug, Default)]
pub struct Draft {
    kind: usize,
    name: String,
    host: String,
    user: String,
    port: String,
    key: String,
    jump: String,
    forwards: String,
}

#[derive(Clone, Copy, Debug)]
pub enum Field {
    Name,
    Host,
    User,
    Port,
    Key,
    Jump,
    Forwards,
}

#[derive(Clone, Debug)]
pub enum Message {
    Page(Page),
    Change(fn(&mut Config)),
    Scheme(String),
    Schemes(String),
    Font(String),
    Shell(String),
    Provider(&'static str),
    ApiKey(String),
    BaseUrl(String),
    Model(String),
    Models(Vec<String>),
    Edit(Option<usize>),
    Kind(usize),
    Draft(Field, String),
    Keep,
    Forget,
    Remove(usize),
    Record(Action),
    ResetKey(Action),
}

const KINDS: [&str; 3] = ["SSH", "Telnet", "Serial"];

pub fn update(app: &mut App, id: window::Id, message: Message) -> Task<Main> {
    let Some(state) = app.windows.get_mut(&id).map(|window| &mut window.settings) else {
        return Task::none();
    };
    match message {
        Message::Page(page) => {
            (state.page, state.recording) = (page, None);
            return if page == Page::Ai { models(app, id) } else { Task::none() };
        }
        Message::Models(models) => {
            state.models = models;
            return Task::none();
        }
        Message::Schemes(query) => {
            state.schemes = query;
            return Task::none();
        }
        Message::Edit(index) => {
            let draft = index.and_then(|index| app.config.profiles.get(index)).map(draft).unwrap_or_default();
            state.editing = Some((index, draft));
            return Task::none();
        }
        Message::Kind(kind) => {
            if let Some((_, draft)) = &mut state.editing {
                draft.kind = kind;
            }
            return Task::none();
        }
        Message::Draft(field, text) => {
            if let Some((_, draft)) = &mut state.editing {
                *match field {
                    Field::Name => &mut draft.name,
                    Field::Host => &mut draft.host,
                    Field::User => &mut draft.user,
                    Field::Port => &mut draft.port,
                    Field::Key => &mut draft.key,
                    Field::Jump => &mut draft.jump,
                    Field::Forwards => &mut draft.forwards,
                } = text;
            }
            return Task::none();
        }
        Message::Forget => {
            state.editing = None;
            return Task::none();
        }
        Message::Record(action) => {
            state.recording = Some(action);
            return Task::none();
        }
        Message::Keep => {
            let Some((index, profile)) = state.editing.as_ref().and_then(|(index, draft)| Some((*index, finish(draft)?))) else {
                return Task::none();
            };
            state.editing = None;
            match index.and_then(|index| app.config.profiles.get_mut(index)) {
                Some(place) => *place = profile,
                None => app.config.profiles.push(profile),
            }
        }
        Message::Remove(index) => {
            state.editing = None;
            app.config.profiles.remove(index);
        }
        Message::ResetKey(action) => {
            app.config.keys.remove(action.name());
        }
        Message::Change(change) => change(&mut app.config),
        Message::Scheme(name) => {
            if app.look.dark { app.config.dark_scheme = name } else { app.config.light_scheme = name }
        }
        Message::Font(name) => app.config.font = name,
        Message::Shell(program) => app.config.shell = program,
        Message::Provider(name) => {
            app.config.ai.provider = name.into();
            (app.config.ai.base_url, app.config.ai.model) = Default::default();
            state.models.clear();
            app.save();
            return models(app, id);
        }
        Message::ApiKey(key) => {
            let provider = app.config.ai.provider.clone();
            app.config.ai.keys.insert(provider, key.trim().into());
            app.save();
            return models(app, id);
        }
        Message::BaseUrl(url) => {
            app.config.ai.base_url = url.trim().into();
            app.save();
            return models(app, id);
        }
        Message::Model(model) => app.config.ai.model = model.trim().into(),
    }
    app.save();
    Task::none()
}

/// Ask the provider what it offers, as far as it can be asked yet.
fn models(app: &App, id: window::Id) -> Task<Main> {
    let ai = app.config.ai.clone();
    if !aterm_agent::ready(&ai) {
        return Task::none();
    }
    let (send, list) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || send.send(aterm_agent::models(&ai).unwrap_or_default()));
    Task::perform(list, move |list| Main::Settings(id, Message::Models(list.unwrap_or_default())))
}

/// The next key pressed becomes the shortcut.
pub fn record(app: &mut App, id: window::Id, key: &Key, modifiers: Modifiers) -> Task<Main> {
    let only = matches!(key, Key::Named(Named::Control | Named::Shift | Named::Alt | Named::Super | Named::Meta | Named::AltGraph));
    let Some(state) = app.windows.get_mut(&id).map(|window| &mut window.settings).filter(|_| !only) else {
        return Task::none();
    };
    let Some(action) = state.recording.take() else { return Task::none() };
    if *key == Key::Named(Named::Escape) {
        return Task::none();
    }
    let chords = match key {
        Key::Named(Named::Backspace) if modifiers.is_empty() => Vec::new(),
        _ => Chord::of(key, modifiers).map(|chord| chord.written()).into_iter().collect(),
    };
    app.config.keys.insert(action.name().into(), chords);
    app.save();
    Task::none()
}

fn draft(profile: &Profile) -> Draft {
    let mut draft = Draft { name: profile.name.clone(), ..Draft::default() };
    match &profile.target {
        Target::Ssh { host, user, port, key, jump, forwards } => {
            (draft.host, draft.user, draft.port) = (host.clone(), user.clone(), port.to_string());
            (draft.key, draft.jump, draft.forwards) = (key.clone(), jump.clone(), forwards.join(", "));
        }
        Target::Telnet { host, port, .. } => (draft.kind, draft.host, draft.port) = (1, host.clone(), port.to_string()),
        Target::Serial { port, baud } => (draft.kind, draft.host, draft.port) = (2, port.clone(), baud.to_string()),
        Target::Local { command, .. } => draft.host = command.clone(),
    }
    draft
}

fn finish(draft: &Draft) -> Option<Profile> {
    let own = |text: &str| text.trim().to_owned();
    let host = own(&draft.host);
    if host.is_empty() {
        return None;
    }
    let port = |usual: u32| own(&draft.port).parse().unwrap_or(usual);
    let target = match draft.kind {
        0 => Target::Ssh {
            host,
            user: own(&draft.user),
            port: port(22) as u16,
            key: own(&draft.key),
            jump: own(&draft.jump),
            forwards: draft.forwards.split(',').map(own).filter(|forward| !forward.is_empty()).collect(),
        },
        1 => Target::Telnet { host, port: port(23) as u16, raw: false },
        _ => Target::Serial { port: host, baud: port(115_200) },
    };
    let name = own(&draft.name);
    Some(Profile { name: if name.is_empty() { target.title() } else { name }, target })
}

// ---- What it looks like

type View<'a> = Element<'a, Main>;

pub fn view<'a>(app: &'a App, id: window::Id, state: &'a State) -> View<'a> {
    let look = app.look;
    let send = move |message| Main::Settings(id, message);
    let mut pages = vec![
        (Page::Look, tr("Appearance", "外观")),
        (Page::Terminal, tr("Terminal", "终端")),
        (Page::Connections, tr("Connections", "连接")),
        (Page::Ai, "AI"),
        (Page::Keys, tr("Shortcuts", "快捷键")),
    ];
    if app.on_yuos {
        pages.retain(|(page, _)| *page != Page::Ai);
    }
    let tabs = pages.into_iter().map(|(page, label)| word(app, label, page == state.page, send(Message::Page(page))));
    let body = match state.page {
        Page::Look => appearance(app, state, send),
        Page::Terminal => terminal(app, send),
        Page::Connections => connections(app, state, send),
        Page::Ai if !app.on_yuos => ai(app, state, send),
        Page::Ai => space().into(),
        Page::Keys => shortcuts(app, state, send),
    };
    let page = column![row(tabs).spacing(20), body].spacing(20).max_width(640);
    let page = container(page).center_x(Fill).padding(Padding { top: 24.0, right: 28.0, bottom: 40.0, left: 28.0 });
    scrollable(page).style(look.scroll()).width(Fill).height(Fill).into()
}

fn line<'a>(label: &'a str, control: impl Into<View<'a>>) -> View<'a> {
    row![text(label).size(13), space().width(Fill), control.into()].spacing(16).align_y(Center).height(44).into()
}

/// Every option as a word; the chosen one is dark.
fn choice<'a>(app: &App, options: Vec<(&'a str, bool, Main)>) -> View<'a> {
    let words = options.into_iter().map(|(label, on, message)| word(app, label, on, message));
    row(words).spacing(18).into()
}

fn word<'a>(app: &App, label: &'a str, on: bool, message: Main) -> View<'a> {
    let look = app.look;
    button(text(label).font(if on { MEDIUM } else { look::UI }).size(13))
        .padding(0)
        .style(move |_, status| button::Style {
            text_color: if on || status == button::Status::Hovered { look.ink } else { look.ink3 },
            ..button::Style::default()
        })
        .on_press(message)
        .into()
}

fn switch<'a>(app: &App, on: bool, message: Main) -> View<'a> {
    let look = app.look;
    let knob = container(space()).width(15).height(15).style(move |_| container::Style {
        background: Some(if on && look.dark { look.card } else { iced::Color::WHITE }.into()),
        border: border::rounded(8),
        shadow: look.lift(),
        ..container::Style::default()
    });
    let track = container(knob).width(32).height(19).padding(2);
    let track = if on { track.align_right(32) } else { track.align_left(32) };
    button(track)
        .padding(0)
        .style(move |_, _| button::Style {
            background: Some(if on { look.ink } else { look.fill2 }.into()),
            border: border::rounded(10),
            ..button::Style::default()
        })
        .on_press(message)
        .into()
}

fn stepper<'a>(app: &App, value: String, less: Main, more: Main) -> View<'a> {
    let look = app.look;
    let step = |label: &'a str, message: Main| {
        button(container(text(label).size(15).line_height(1.0)).center(Fill)).width(28).height(26).padding(0).style(look.quiet(8.0, false)).on_press(message)
    };
    let face = row![step("−", less), container(text(value).size(12.5)).center_x(40), step("+", more)].align_y(Center);
    face.into()
}

fn field<'a>(app: &App, hint: &str, value: &str, width: f32, change: impl Fn(String) -> Main + 'a) -> text_input::TextInput<'a, Main> {
    text_input(hint, value).size(13).padding([7, 11]).width(width).style(app.look.field()).on_input(change)
}

fn appearance<'a>(app: &'a App, state: &'a State, send: impl Fn(Message) -> Main + Copy + 'a) -> View<'a> {
    let look = app.look;
    let config = &app.config;
    let change = move |change: fn(&mut Config)| send(Message::Change(change));
    let theme = choice(app, vec![
        (tr("System", "跟随系统"), config.theme == Theme::System, change(|config| config.theme = Theme::System)),
        (tr("Light", "浅色"), config.theme == Theme::Light, change(|config| config.theme = Theme::Light)),
        (tr("Dark", "深色"), config.theme == Theme::Dark, change(|config| config.theme = Theme::Dark)),
    ]);
    let cursor = choice(app, vec![
        (tr("Block", "方块"), config.cursor == CursorShape::Block, change(|config| config.cursor = CursorShape::Block)),
        (tr("Bar", "竖线"), config.cursor == CursorShape::Bar, change(|config| config.cursor = CursorShape::Bar)),
        (tr("Underline", "下划线"), config.cursor == CursorShape::Underline, change(|config| config.cursor = CursorShape::Underline)),
    ]);
    let size = stepper(
        app,
        format!("{:.0}", config.font_size),
        change(|config| config.font_size = (config.font_size - 1.0).max(8.0)),
        change(|config| config.font_size = (config.font_size + 1.0).min(40.0)),
    );
    let height = stepper(
        app,
        format!("{:.1}", config.line_height),
        change(|config| config.line_height = (config.line_height - 0.1).max(1.0)),
        change(|config| config.line_height = (config.line_height + 0.1).min(2.4)),
    );
    let query = state.schemes.to_lowercase();
    let current = if look.dark { &config.dark_scheme } else { &config.light_scheme };
    let schemes: Vec<Scheme> = Scheme::all()
        .filter(|scheme| scheme.background.is_dark() == look.dark && scheme.name.to_lowercase().contains(&query))
        .collect();
    let cards = schemes.into_iter().map(|scheme| {
        let on = scheme.name == *current;
        let name = scheme.name.clone();
        let dots = [1, 3, 2, 6, 4, 5].map(|index| {
            let color = look::color(scheme.colors[index]);
            container(space())
                .width(8)
                .height(8)
                .style(move |_| container::Style { background: Some(color.into()), border: border::rounded(4), ..container::Style::default() })
                .into()
        });
        let label = text(scheme.name).font(if on { MEDIUM } else { look::UI }).size(13).wrapping(text::Wrapping::None);
        let face = row![container(label).clip(true).width(Fill), row(dots).spacing(4)].spacing(10).align_y(Center);
        button(face)
            .width(Fill)
            .padding([7, 0])
            .style(move |_, status| button::Style {
                text_color: if on || status == button::Status::Hovered { look.ink } else { look.ink3 },
                ..button::Style::default()
            })
            .on_press(send(Message::Scheme(name)))
            .into()
    });
    let cards: Vec<View> = cards.collect();
    let mut rows = column![];
    let mut cards = cards.into_iter().peekable();
    while cards.peek().is_some() {
        let mut pair = row![].spacing(44);
        for _ in 0..2 {
            pair = pair.push(cards.next().unwrap_or_else(|| space().width(Fill).into()));
        }
        rows = rows.push(pair);
    }
    column![
        line(tr("Theme", "主题"), theme),
        line(tr("Font", "字体"), field(app, "JetBrains Mono", &config.font, 200.0, move |name| send(Message::Font(name)))),
        line(tr("Size", "字号"), size),
        line(tr("Line height", "行高"), height),
        line(tr("Ligatures", "连字"), switch(app, config.ligatures, change(|config| config.ligatures ^= true))),
        line(tr("Cursor", "光标"), cursor),
        line(tr("Blink", "光标闪烁"), switch(app, config.cursor_blink, change(|config| config.cursor_blink ^= true))),
        line(tr("Colors", "配色"), field(app, tr("Find", "查找"), &state.schemes, 200.0, move |query| send(Message::Schemes(query)))),
        rows,
    ]
    .into()
}

fn terminal<'a>(app: &'a App, send: impl Fn(Message) -> Main + Copy + 'a) -> View<'a> {
    let config = &app.config;
    let change = move |change: fn(&mut Config)| send(Message::Change(change));
    let right = choice(app, vec![
        (tr("Menu", "菜单"), config.right_click == RightClick::Menu, change(|config| config.right_click = RightClick::Menu)),
        (tr("Paste", "粘贴"), config.right_click == RightClick::Paste, change(|config| config.right_click = RightClick::Paste)),
    ]);
    let (usual, _) = aterm_term::shell::default();
    let mut list = column![
        line("Shell", field(app, &usual, &config.shell, 220.0, move |program| send(Message::Shell(program)))),
        line(tr("Right click", "右键"), right),
        line(tr("Copy when selecting", "选中即复制"), switch(app, config.copy_on_select, change(|config| config.copy_on_select ^= true))),
        line(tr("Paste with middle click", "中键粘贴"), switch(app, config.paste_on_middle_click, change(|config| config.paste_on_middle_click ^= true))),
        line(tr("Ask before pasting several lines", "粘贴多行前先问"), switch(app, config.warn_on_multiline_paste, change(|config| config.warn_on_multiline_paste ^= true))),
        line(tr("Bright bold text", "粗体用亮色"), switch(app, config.bold_is_bright, change(|config| config.bold_is_bright ^= true))),
        line(tr("Notify when long commands finish", "长命令结束时通知"), switch(app, config.notify, change(|config| config.notify ^= true))),
        line(tr("Reopen tabs on launch", "启动时恢复标签"), switch(app, config.restore_tabs, change(|config| config.restore_tabs ^= true))),
    ];
    if cfg!(target_os = "macos") {
        let meta = switch(app, config.alt_is_meta, change(|config| config.alt_is_meta ^= true));
        list = list.push(line(tr("Option acts as Meta", "Option 当 Meta 键"), meta));
    }
    list.into()
}

fn connections<'a>(app: &'a App, state: &'a State, send: impl Fn(Message) -> Main + Copy + 'a) -> View<'a> {
    let look = app.look;
    let mut list = column![].spacing(2);
    for (index, profile) in app.config.profiles.iter().enumerate() {
        let detail = text(profile.target.title()).size(12).style(look.ink3());
        let face = row![text(&profile.name).size(13), space().width(Fill), detail].align_y(Center);
        let face = button(container(face).center_y(Fill)).width(Fill).height(38).padding([0, 12]).style(look.quiet(10.0, false));
        list = list.push(face.on_press(send(Message::Edit(Some(index)))));
        if state.editing.as_ref().is_some_and(|(editing, _)| *editing == Some(index)) {
            list = list.extend(state.editing.as_ref().map(|(_, draft)| editor(app, Some(index), draft, send)));
        }
    }
    match &state.editing {
        Some((None, draft)) => list = list.push(editor(app, None, draft, send)),
        _ => {
            let add = container(pill(app, tr("Add connection", "添加连接"), false, send(Message::Edit(None))));
            list = list.push(add.padding(Padding::ZERO.top(8.0)));
        }
    }
    list.into()
}

fn editor<'a>(app: &'a App, index: Option<usize>, draft: &'a Draft, send: impl Fn(Message) -> Main + Copy + 'a) -> View<'a> {
    let kinds = KINDS.iter().enumerate().map(|(kind, label)| {
        let label = if kind == 2 { tr("Serial", "串口") } else { label };
        (label, kind == draft.kind, send(Message::Kind(kind)))
    });
    let entry = |label: &'a str, hint: &str, value: &str, which: Field| {
        line(label, field(app, hint, value, 280.0, move |text| send(Message::Draft(which, text))))
    };
    let mut form = column![choice(app, kinds.collect()), entry(tr("Name", "名称"), "", &draft.name, Field::Name)];
    match draft.kind {
        0 => {
            form = form
                .push(entry(tr("Host", "主机"), "example.com", &draft.host, Field::Host))
                .push(entry(tr("User", "用户"), "", &draft.user, Field::User))
                .push(entry(tr("Port", "端口"), "22", &draft.port, Field::Port))
                .push(entry(tr("Key", "密钥"), "~/.ssh/id_ed25519", &draft.key, Field::Key))
                .push(entry(tr("Jump host", "跳板机"), "user@host", &draft.jump, Field::Jump))
                .push(entry(tr("Forwards", "端口转发"), "L8080:localhost:80, D1080", &draft.forwards, Field::Forwards));
        }
        1 => {
            form = form
                .push(entry(tr("Host", "主机"), "example.com", &draft.host, Field::Host))
                .push(entry(tr("Port", "端口"), "23", &draft.port, Field::Port));
        }
        _ => {
            form = form
                .push(entry(tr("Device", "设备"), if cfg!(windows) { "COM3" } else { "/dev/ttyUSB0" }, &draft.host, Field::Host))
                .push(entry(tr("Speed", "波特率"), "115200", &draft.port, Field::Port));
        }
    }
    let mut buttons = row![].spacing(8);
    if let Some(index) = index {
        buttons = buttons.push(pill(app, tr("Delete", "删除"), false, send(Message::Remove(index)))).push(space().width(Fill));
    } else {
        buttons = buttons.push(space().width(Fill));
    }
    buttons = buttons
        .push(pill(app, tr("Cancel", "取消"), false, send(Message::Forget)))
        .push(pill(app, tr("Save", "保存"), true, send(Message::Keep)));
    let form = form.push(container(buttons).padding(Padding::ZERO.top(8.0)));
    container(form).padding(Padding::ZERO.top(6.0).bottom(16.0)).into()
}

fn ai<'a>(app: &'a App, state: &'a State, send: impl Fn(Message) -> Main + Copy + 'a) -> View<'a> {
    let ai = &app.config.ai;
    let preset = aterm_agent::provider(&ai.provider);
    let options = aterm_agent::PROVIDERS.iter().map(|known| {
        word(app, known.label(), known.name == ai.provider, send(Message::Provider(known.name)))
    });
    let mut list = column![row(options).spacing(18).wrap().vertical_spacing(10), space().height(12)];
    if preset.needs_key {
        let key = ai.keys.get(&ai.provider).map_or("", String::as_str);
        let entry = field(app, "", key, 340.0, move |key| send(Message::ApiKey(key))).secure(true);
        list = list.push(line(tr("API key", "API 密钥"), entry));
    }
    list = list
        .push(line(tr("Address", "地址"), field(app, preset.url, &ai.base_url, 340.0, move |url| send(Message::BaseUrl(url)))))
        .push(line(tr("Model", "模型"), field(app, preset.model, &ai.model, 340.0, move |model| send(Message::Model(model)))));
    let known = state.models.contains(&ai.model);
    let offered = state.models.iter().filter(|name| known || name.contains(ai.model.as_str())).take(60);
    let names = offered.map(|name| word(app, name, *name == ai.model, send(Message::Model(name.clone()))));
    list.push(row(names).spacing(18).wrap().vertical_spacing(8)).into()
}

fn shortcuts<'a>(app: &'a App, state: &'a State, send: impl Fn(Message) -> Main + Copy + 'a) -> View<'a> {
    let look = app.look;
    let rows = Action::ALL.iter().copied().map(|action| {
        let recording = state.recording == Some(action);
        let face = if recording { tr("Press keys", "按下快捷键").into() } else { app.shortcuts.of(action).unwrap_or_else(|| "—".into()) };
        let face = text(face).font(MEDIUM).size(12.5).line_height(1.0);
        let ink = if recording { look::NOW } else { look.ink2 };
        let key = button(face).padding(0).style(move |_, status| button::Style {
            text_color: if status == button::Status::Hovered && !recording { look.ink } else { ink },
            ..button::Style::default()
        });
        let key = key.on_press(send(Message::Record(action)));
        let mut control = row![].spacing(6).align_y(Center);
        if app.config.keys.contains_key(action.name()) {
            let back = container(Icon::Back.view(14.0, look.ink2)).center(Fill);
            control = control.push(button(back).width(28).height(28).padding(0).style(look.quiet(9.0, false)).on_press(send(Message::ResetKey(action))));
        }
        line(action.label(), control.push(key))
    });
    column(rows).into()
}
