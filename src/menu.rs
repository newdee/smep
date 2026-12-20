//! smep's own menus: the title bar's File, Edit and View, the right-click
//! menus, the insert menu and the theme picker.
//!
//! A menu is a list of blocks: rows, separators, small labels, captions,
//! segments (a row of options, one of them on) and grids (the theme tiles).
//! Its builder runs every frame, so a switch or an option shows the state it
//! changed at once and the menu can stay open after it.
//!
//! The keyboard moves through the entries as they are laid out: Up and Down
//! go a row of the block (a segment's or a grid's column kept where it can),
//! Left and Right go along a segment or a grid. Right opens a submenu, Left
//! or Escape closes it. At the ends a top-level menu reports a [`Step`], so
//! the menu bar can go on to its neighbour.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::AppContext as _;
use gpui_kit::AssetSource;
use gpui_kit::assets::Assets;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Icon;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::{
    Action, Anchor, Animation, AnimationExt as _, AnyElement, App, Background, Bounds, BoxShadow,
    Context, DismissEvent, Edges, ElementId, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, Keystroke, MouseButton,
    MouseDownEvent, ParentElement as _, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, anchored, deferred, div,
    prelude::FluentBuilder as _, px,
};

/// What a menu shows, built anew every frame.
pub type Build = Rc<dyn Fn(&mut Window, &mut App) -> Vec<Block>>;
/// What an entry does.
pub type Handler = Rc<dyn Fn(&mut Window, &mut App)>;
/// Where actions are sent from and the focus goes back to on closing, asked
/// when needed: an entry that stays open can change it (Write shows the
/// editor, which then takes the actions).
pub type Target = Rc<dyn Fn(&App) -> Option<FocusHandle>>;

/// Row height, the click area of every row.
pub const ROW: Pixels = px(30.);
/// The narrowest a menu is.
pub const MIN_WIDTH: Pixels = px(272.);

/// The theme picker's width: four tiles a row.
pub const GRID_WIDTH: Pixels = px(452.);
const PADDING: Pixels = px(6.);
const RADIUS: Pixels = px(12.);
const TILE_GAP: Pixels = px(8.);
/// The grid's padding either side.
const GRID_INSET: Pixels = px(4.);
/// How long a menu takes to come in.
const OPEN: std::time::Duration = std::time::Duration::from_millis(140);

/// One part of a menu.
pub enum Block {
    Row(Entry),
    Separator,
    /// A small heading over a group.
    Label(SharedString),
    /// A line naming the segment under it, with the key that also does it.
    Caption(SharedString, Option<Box<dyn Action>>),
    /// Options side by side, one of them on.
    Segment(Vec<Entry>),
    /// Tiles, so many a row.
    Grid(usize, Vec<Entry>),
}

impl Block {
    fn entries(&self) -> &[Entry] {
        match self {
            Self::Row(entry) => std::slice::from_ref(entry),
            Self::Segment(entries) | Self::Grid(_, entries) => entries,
            Self::Separator | Self::Label(_) | Self::Caption(..) => &[],
        }
    }

    /// Entries a row.
    fn columns(&self) -> usize {
        match self {
            Self::Segment(entries) => entries.len().max(1),
            Self::Grid(columns, _) => (*columns).max(1),
            _ => 1,
        }
    }
}

/// Something to choose: how it looks and what it does.
pub struct Entry {
    look: Look,
    run: Run,
}

enum Look {
    Row {
        icon: Option<&'static str>,
        label: SharedString,
        trail: Trail,
        danger: bool,
    },
    Option {
        icon: Option<&'static str>,
        label: SharedString,
        on: bool,
    },
    Tile(Tile),
}

/// What a row shows at its end.
enum Trail {
    Nothing,
    /// The key bound to the action, looked up when drawn.
    Keys(Box<dyn Action>),
    Switch(bool),
    /// A submenu, with the value chosen in it.
    Submenu(Option<SharedString>),
}

enum Run {
    /// Close, then send the action from the menu's context.
    Action(Box<dyn Action>),
    /// Close, then run.
    Close(Handler),
    /// Run and stay open.
    Stay(Handler),
    Submenu(Build),
}

/// A theme's tile: a small window, its bar over its paper, "Aa" in its type
/// and a stroke of its accent.
pub struct Tile {
    pub name: SharedString,
    pub on: bool,
    pub bar: Hsla,
    pub paper: Hsla,
    pub ink: Hsla,
    pub accent: Background,
    pub font: Option<SharedString>,
}

impl Entry {
    /// A command sent as `action`, its key shown.
    pub fn action(
        icon: &'static str,
        label: impl Into<SharedString>,
        action: Box<dyn Action>,
    ) -> Self {
        Self {
            look: Look::Row {
                icon: Some(icon),
                label: label.into(),
                trail: Trail::Keys(action.boxed_clone()),
                danger: false,
            },
            run: Run::Action(action),
        }
    }

    /// A command that closes the menu and runs `run`.
    pub fn command(
        icon: Option<&'static str>,
        label: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            look: Look::Row {
                icon,
                label: label.into(),
                trail: Trail::Nothing,
                danger: false,
            },
            run: Run::Close(Rc::new(run)),
        }
    }

    /// A switch: on or off, flipped by `run`; the menu stays open. `keys`
    /// names an action bound to the same, for its key.
    pub fn switch(
        icon: Option<&'static str>,
        label: impl Into<SharedString>,
        on: bool,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            look: Look::Row {
                icon,
                label: label.into(),
                trail: Trail::Switch(on),
                danger: false,
            },
            run: Run::Stay(Rc::new(run)),
        }
    }

    /// A row opening `build` beside it, `value` the choice made there.
    pub fn submenu(
        icon: &'static str,
        label: impl Into<SharedString>,
        value: Option<SharedString>,
        build: Build,
    ) -> Self {
        Self {
            look: Look::Row {
                icon: Some(icon),
                label: label.into(),
                trail: Trail::Submenu(value),
                danger: false,
            },
            run: Run::Submenu(build),
        }
    }

    /// One option of a segment; the menu stays open.
    pub fn option(
        icon: Option<&'static str>,
        label: impl Into<SharedString>,
        on: bool,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            look: Look::Option {
                icon,
                label: label.into(),
                on,
            },
            run: Run::Stay(Rc::new(run)),
        }
    }

    /// A tile of a grid; the menu stays open.
    pub fn tile(tile: Tile, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self {
            look: Look::Tile(tile),
            run: Run::Stay(Rc::new(run)),
        }
    }

    /// Drawn in the theme's danger colour when chosen.
    pub fn danger(mut self) -> Self {
        if let Look::Row { danger, .. } = &mut self.look {
            *danger = true;
        }
        self
    }

    #[cfg(test)]
    pub fn label(&self) -> &SharedString {
        match &self.look {
            Look::Row { label, .. } | Look::Option { label, .. } => label,
            Look::Tile(tile) => &tile.name,
        }
    }
}

/// Where an entry is: its block and its place in the block.
type At = (usize, usize);

/// Sent at a top-level menu's ends: -1 for Left, 1 for Right.
pub struct Step(pub isize);

struct Sub {
    at: At,
    menu: Entity<Menu>,
    _events: [Subscription; 2],
}

pub struct Menu {
    build: Build,
    blocks: Vec<Block>,
    selected: Option<At>,
    /// Select the first entry when next drawn.
    select_first: bool,
    sub: Option<Sub>,
    focus: FocusHandle,
    target: Target,

    nested: bool,
    /// Where the menu was drawn, and the submenu rows.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    sub_rows: Rc<RefCell<HashMap<At, Bounds<Pixels>>>>,
}

impl EventEmitter<DismissEvent> for Menu {}
impl EventEmitter<Step> for Menu {}

impl Focusable for Menu {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Menu {
    pub fn new(build: Build, target: Target, cx: &mut Context<Self>) -> Self {
        // Built when drawn, not here: whatever opens the menu may be in the
        // middle of changing the state the builder reads.
        Self {
            build,
            blocks: Vec::new(),
            selected: None,
            select_first: false,
            sub: None,
            focus: cx.focus_handle(),
            target,
            nested: false,
            bounds: Rc::new(Cell::new(Bounds::default())),
            sub_rows: Rc::new(RefCell::new(HashMap::new())),
        }
    }

    /// Select the first entry once drawn, as a menu opened from the
    /// keyboard does.
    pub fn select_first(&mut self, cx: &mut Context<Self>) {
        self.select_first = true;
        cx.notify();
    }

    /// Whether the focus is in this menu or a submenu of it.
    pub fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
            || self
                .sub
                .as_ref()
                .is_some_and(|sub| sub.menu.read(cx).holds_focus(window, cx))
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.blocks.iter().all(|block| block.entries().is_empty())
    }

    #[cfg(test)]
    pub fn selected_label(&self) -> Option<SharedString> {
        let (block, ix) = self.selected?;
        Some(self.blocks.get(block)?.entries().get(ix)?.label().clone())
    }

    /// Where it was last drawn.
    #[cfg(test)]
    pub fn drawn(&self) -> Bounds<Pixels> {
        self.bounds.get()
    }

    #[cfg(test)]
    pub fn submenu(&self) -> Option<&Entity<Menu>> {
        self.sub.as_ref().map(|sub| &sub.menu)
    }

    /// Where it was last drawn, with any submenu open from it.
    pub fn contains(&self, position: gpui_kit::Point<Pixels>, cx: &App) -> bool {
        self.bounds.get().contains(&position)
            || self
                .sub
                .as_ref()
                .is_some_and(|sub| sub.menu.read(cx).contains(position, cx))
    }

    fn entry(&self, at: At) -> Option<&Entry> {
        self.blocks.get(at.0)?.entries().get(at.1)
    }

    fn first_in(&self, from: usize, forward: bool) -> Option<usize> {
        let mut blocks: Box<dyn Iterator<Item = usize>> = if forward {
            Box::new(from..self.blocks.len())
        } else {
            Box::new((0..=from.min(self.blocks.len().saturating_sub(1))).rev())
        };
        blocks.find(|&ix| !self.blocks[ix].entries().is_empty())
    }

    /// The entry a key moves to from `from` (`None`: nothing selected yet).
    fn moved(&self, from: Option<At>, key: Move) -> Option<At> {
        // Nothing selected yet: Up and Down start at an end; Left and Right
        // have nowhere to go along (a menu bar's menu steps to its
        // neighbour instead).
        let Some((block, ix)) = from else {
            return match key {
                Move::Up => self.last(),
                Move::Down => self.first_in(0, true).map(|block| (block, 0)),
                Move::Left | Move::Right => None,
            };
        };
        let here = &self.blocks[block];
        let (columns, len) = (here.columns(), here.entries().len());
        let column = ix % columns;
        match key {
            Move::Down if ix + columns < len => Some((block, ix + columns)),
            Move::Down => {
                let next = self
                    .first_in(block + 1, true)
                    .or_else(|| self.first_in(0, true))?;
                Some((next, self.column_in(next, column, true)))
            }
            Move::Up if ix >= columns => Some((block, ix - columns)),
            Move::Up => {
                let previous = block
                    .checked_sub(1)
                    .and_then(|before| self.first_in(before, false))
                    .or_else(|| self.last().map(|(block, _)| block))?;
                Some((previous, self.column_in(previous, column, false)))
            }
            Move::Right if columns > 1 && column + 1 < columns && ix + 1 < len => {
                Some((block, ix + 1))
            }
            Move::Left if columns > 1 && column > 0 => Some((block, ix - 1)),
            Move::Left | Move::Right => None,
        }
    }

    /// The entry in `column` of the first (`top`) or last row of `block`.
    fn column_in(&self, block: usize, column: usize, top: bool) -> usize {
        let target = &self.blocks[block];
        let (columns, len) = (target.columns(), target.entries().len());
        if columns == 1 {
            return if top { 0 } else { len - 1 };
        }
        let row_start = if top {
            0
        } else {
            (len - 1) / columns * columns
        };
        (row_start + column.min(columns - 1)).min(len - 1)
    }

    fn last(&self) -> Option<At> {
        let block = self.first_in(self.blocks.len().checked_sub(1)?, false)?;
        Some((block, self.blocks[block].entries().len() - 1))
    }

    fn select(&mut self, at: Option<At>, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = at;
        // Pointing at another row closes the submenu opened from this one.
        if self.sub.as_ref().is_some_and(|sub| Some(sub.at) != at) {
            self.close_sub(window, cx);
        }
        cx.notify();
    }

    fn close_sub(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(sub) = self.sub.take()
            && sub.menu.read(cx).holds_focus(window, cx)
        {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    fn open_sub(&mut self, at: At, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.sub.as_ref().is_some_and(|sub| sub.at == at) {
            if focus {
                self.focus_sub(window, cx);
            }
            return;
        }
        let Some(Entry {
            run: Run::Submenu(build),
            ..
        }) = self.entry(at)
        else {
            return;
        };
        let build = build.clone();
        let target = self.target.clone();
        let menu = cx.new(|cx| {
            let mut menu = Menu::new(build, target, cx);
            menu.nested = true;
            menu
        });
        let dismissed = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, window, cx| {
            this.dismiss(window, cx);
        });
        let stepped = cx.subscribe_in(&menu, window, |this, _, step: &Step, window, cx| {
            if step.0 < 0 {
                this.close_sub(window, cx);
                this.focus.focus(window, cx);
            }
        });
        self.sub = Some(Sub {
            at,
            menu,
            _events: [dismissed, stepped],
        });
        if focus {
            self.focus_sub(window, cx);
        }
        cx.notify();
    }

    fn focus_sub(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(sub) = &self.sub {
            sub.menu.update(cx, |menu, cx| {
                if menu.selected.is_none() {
                    menu.select_first = true;
                }
                menu.focus.focus(window, cx);
                cx.notify();
            });
        }
    }

    /// Choose the entry at `at`.
    pub fn activate(&mut self, at: At, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(at) else {
            return;
        };
        match &entry.run {
            Run::Action(action) => {
                let action = action.boxed_clone();
                self.dismiss(window, cx);
                window.dispatch_action(action, cx);
            }
            Run::Close(run) => {
                let run = run.clone();
                self.dismiss(window, cx);
                run(window, cx);
            }
            Run::Stay(run) => {
                let run = run.clone();
                self.selected = Some(at);
                run(window, cx);
                cx.notify();
            }
            Run::Submenu(_) => self.open_sub(at, true, window, cx),
        }
    }

    /// Close, the focus back where it came from.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sub = None;
        if let Some(target) = (self.target)(cx) {
            target.focus(window, cx);
        }
        cx.emit(DismissEvent);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.modified() {
            return;
        }
        let key = match keystroke.key.as_str() {
            "up" => Move::Up,
            "down" => Move::Down,
            "left" => Move::Left,
            "right" => Move::Right,
            "enter" | "space" => {
                if let Some(at) = self.selected {
                    self.activate(at, window, cx);
                }
                cx.stop_propagation();
                return;
            }
            "escape" => {
                if self.nested {
                    cx.emit(Step(-1));
                } else {
                    self.dismiss(window, cx);
                }
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        cx.stop_propagation();
        match self.moved(self.selected, key) {
            Some(at) => self.select(Some(at), window, cx),
            None => match key {
                Move::Right
                    if self
                        .selected
                        .and_then(|at| self.entry(at))
                        .is_some_and(|entry| matches!(entry.run, Run::Submenu(_))) =>
                {
                    let at = self.selected.expect("an entry is selected");
                    self.open_sub(at, true, window, cx);
                }
                Move::Left => cx.emit(Step(-1)),
                Move::Right if !self.nested => cx.emit(Step(1)),
                _ => {}
            },
        }
    }

    fn on_mouse_down_out(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A submenu is drawn outside this menu: a press there is not out.
        if self.nested || self.contains(event.position, cx) {
            return;
        }
        self.dismiss(window, cx);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Move {
    Up,
    Down,
    Left,
    Right,
}

/// The colours a menu is drawn in, from the window's theme.
#[derive(Clone)]
struct Ink {
    paper: Hsla,
    text: Hsla,
    muted: Hsla,
    faint: Hsla,
    border: Hsla,
    hover: Hsla,
    accent: Hsla,
    fill: Background,
    danger: Hsla,
    dark: bool,
}

impl Ink {
    fn of(cx: &App) -> Self {
        let theme = cx.theme();
        Self {
            paper: theme.popover,
            text: theme.popover_foreground,
            muted: theme.muted_foreground,
            faint: theme.muted_foreground.opacity(0.72),
            border: theme.border,
            hover: theme.foreground.opacity(0.07),
            accent: theme.link,
            fill: theme.tokens.primary.background,
            danger: theme.danger,
            dark: theme.mode.is_dark(),
        }
    }
}

// The kit's `Assets` carry only the icons its components use; these are
// the rest the window draws.
gpui_kit::assets::icon_assets!(
    OwnIcons,
    [
        ClipboardPaste,
        Code,
        Columns2,
        FilePlus,
        Fullscreen,
        Heading1,
        Heading2,
        Heading3,
        Image,
        Import,
        Keyboard,
        Link,
        List,
        ListOrdered,
        ListTodo,
        PanelTop,
        PenLine,
        Power,
        Quote,
        Save,
        SaveAll,
        Scissors,
        Sparkles,
        SquareCode,
        SquareDashed,
        Table,
        X,
    ]
);

/// Every icon the window draws, by name: [`icon`] takes no other.
pub const ICONS: &[&str] = &[
    "arrow-left",
    "arrow-right",
    "book-open",
    "check",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "clipboard-paste",
    "code",
    "columns-2",
    "copy",
    "eye",
    "file-plus",
    "file-text",
    "folder-open",
    "fullscreen",
    "heading-1",
    "heading-2",
    "heading-3",
    "image",
    "import",
    "keyboard",
    "link",
    "list",
    "list-ordered",
    "list-todo",
    "minus",
    "palette",
    "panel-left",
    "panel-top",
    "pen-line",
    "plus",
    "power",
    "quote",
    "redo",
    "replace",
    "save",
    "save-all",
    "scissors",
    "search",
    "sparkles",
    "square-code",
    "square-dashed",
    "star",
    "table",
    "undo",
    "window-close",
    "window-maximize",
    "window-minimize",
    "window-restore",
    "x",
];

/// The application's assets: the kit's, and the icons it leaves out.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match OwnIcons.load(path)? {
            Some(bytes) => Ok(Some(bytes)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut all = Assets.list(path)?;
        all.extend(OwnIcons.list(path)?);
        Ok(all)
    }
}

/// A bundled (Lucide) icon by name, in the text's colour unless given one.
pub fn icon(name: &'static str) -> Icon {
    debug_assert!(ICONS.contains(&name), "icon {name} is not in ICONS");
    Icon::empty().path(SharedString::from(format!("icons/{name}.svg")))
}

/// The key bound to `action`, as the platform writes it.
fn binding(
    action: &dyn Action,
    focus: &[Option<&FocusHandle>],
    window: &Window,
) -> Option<SharedString> {
    let binding = focus
        .iter()
        .flatten()
        .find_map(|focus| window.highest_precedence_binding_for_action_in(action, focus))
        .or_else(|| window.highest_precedence_binding_for_action(action))?;
    let key = binding.keystrokes().first()?;
    Some(
        Kbd::format(&Keystroke {
            modifiers: *key.modifiers(),
            key: key.key().into(),
            key_char: None,
        })
        .into(),
    )
}

/// A switch, `on` or off.
pub fn switch(on: bool, fill: Background, off: Hsla) -> AnyElement {
    let track = div()
        .w(px(30.))
        .h(px(18.))
        .flex_shrink_0()
        .rounded(px(9.))
        .relative();
    let track = if on { track.bg(fill) } else { track.bg(off) };
    track
        .child(
            div()
                .absolute()
                .top(px(2.))
                .left(if on { px(14.) } else { px(2.) })
                .size(px(14.))
                .rounded_full()
                .bg(gpui_kit::white())
                .shadow(vec![
                    BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(0.25))
                        .blur_radius(px(2.)),
                ]),
        )
        .into_any_element()
}

impl Menu {
    fn render_entry(
        &self,
        at: At,
        entry: &Entry,
        ink: &Ink,
        tile_width: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected == Some(at);
        let id = ElementId::NamedInteger("menu-entry".into(), (at.0 * 1000 + at.1) as u64);
        let base = div()
            .id(id)
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                if !*hovered {
                    return;
                }
                if this.selected != Some(at) {
                    this.select(Some(at), window, cx);
                }
                if this
                    .entry(at)
                    .is_some_and(|entry| matches!(entry.run, Run::Submenu(_)))
                {
                    this.open_sub(at, false, window, cx);
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| this.activate(at, window, cx)));
        match &entry.look {
            Look::Row {
                icon: name,
                label,
                trail,
                danger,
            } => {
                let tint = if selected && *danger {
                    ink.danger
                } else {
                    ink.text
                };
                let trail =
                    match trail {
                        Trail::Nothing => None,
                        Trail::Keys(action) => binding(
                            action.as_ref(),
                            &[(self.target)(cx).as_ref(), Some(&self.focus)],
                            window,
                        )
                        .map(|keys| {
                            div()
                                .ml(px(24.))
                                .text_xs()
                                .text_color(ink.faint)
                                .child(keys)
                                .into_any_element()
                        }),
                        Trail::Switch(on) => Some(switch(*on, ink.fill, ink.text.opacity(0.14))),
                        Trail::Submenu(value) => Some(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .ml(px(18.))
                                .children(value.clone().map(|value| {
                                    div().text_xs().text_color(ink.faint).child(value)
                                }))
                                .child(icon("chevron-right").size(px(14.)).text_color(ink.faint))
                                .into_any_element(),
                        ),
                    };
                let is_sub = matches!(trail_kind(&entry.look), Some(true));
                let sub_rows = self.sub_rows.clone();
                base.h(ROW)
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(7.))
                    .text_color(tint)
                    .when(selected, |this| {
                        this.bg(if *danger {
                            ink.danger.opacity(0.12)
                        } else {
                            ink.hover
                        })
                    })
                    .when_some(*name, |this, name| {
                        this.child(icon(name).size(px(16.)).flex_shrink_0().text_color(
                            if selected {
                                if *danger { ink.danger } else { ink.accent }
                            } else {
                                ink.muted
                            },
                        ))
                    })
                    .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                    .children(trail)
                    .when(is_sub, |this| {
                        this.on_prepaint(move |bounds, _, _| {
                            sub_rows.borrow_mut().insert(at, bounds);
                        })
                    })
                    .into_any_element()
            }
            Look::Option {
                icon: name,
                label,
                on,
            } => base
                .flex_1()
                .h(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(5.))
                .rounded(px(6.))
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if *on { ink.text } else { ink.muted })
                .when(*on, |this| {
                    this.bg(ink.paper).shadow(vec![
                        BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(0.14))
                            .blur_radius(px(2.)),
                    ])
                })
                .when(selected && !*on, |this| this.bg(ink.hover))
                .when(selected, |this| {
                    this.border_1().border_color(ink.accent.opacity(0.45))
                })
                .when_some(*name, |this, name| {
                    this.child(icon(name).size(px(14.)).text_color(if *on {
                        ink.text
                    } else {
                        ink.muted
                    }))
                })
                .child(label.clone())
                .into_any_element(),
            Look::Tile(tile) => {
                let check = tile.on.then(|| {
                    div()
                        .absolute()
                        .top(px(4.))
                        .right(px(4.))
                        .size(px(16.))
                        .rounded_full()
                        .bg(ink.accent)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("check").size(px(11.)).text_color(ink.paper))
                });
                base.w(tile_width)
                    .p(px(5.))
                    .rounded(px(9.))
                    .when(selected, |this| this.bg(ink.hover))
                    .child(
                        div()
                            .relative()
                            .h(px(54.))
                            .rounded(px(6.))
                            .overflow_hidden()
                            .border(if tile.on { px(2.) } else { px(1.) })
                            .border_color(if tile.on {
                                ink.accent
                            } else {
                                ink.text.opacity(0.14)
                            })
                            .flex()
                            .flex_col()
                            .child(div().h(px(10.)).flex_shrink_0().bg(tile.bar))
                            .child(
                                div()
                                    .flex_1()
                                    .bg(tile.paper)
                                    .px(px(7.))
                                    .pb(px(5.))
                                    .flex()
                                    .items_end()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .line_height(px(15.))
                                            .text_color(tile.ink)
                                            .when_some(tile.font.clone(), |this, font| {
                                                this.font_family(font)
                                            })
                                            .child("Aa"),
                                    )
                                    .child(
                                        div()
                                            .w(px(28.))
                                            .h(px(3.))
                                            .mb(px(3.))
                                            .rounded(px(2.))
                                            .bg(tile.accent),
                                    ),
                            )
                            .children(check),
                    )
                    .child(
                        div()
                            .mt(px(5.))
                            .text_size(px(11.5))
                            .text_center()
                            .truncate()
                            .text_color(if tile.on { ink.text } else { ink.muted })
                            .when(tile.on, |this| this.font_weight(FontWeight::SEMIBOLD))
                            .child(tile.name.clone()),
                    )
                    .into_any_element()
            }
        }
    }
}

/// A tile's width in a menu `width` wide with `columns` a row: inside the
/// border (1 a side), the padding and the grid's own; rounded down so that
/// a row's tiles always fit.
fn tile_width(width: Pixels, columns: usize) -> Pixels {
    let inner = width - px(2.) - PADDING * 2. - GRID_INSET * 2.;
    ((inner - TILE_GAP * (columns as f32 - 1.)) / columns as f32).floor()
}

/// `Some(true)` for a row that opens a submenu.
fn trail_kind(look: &Look) -> Option<bool> {
    match look {
        Look::Row { trail, .. } => Some(matches!(trail, Trail::Submenu(_))),
        _ => None,
    }
}

impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.blocks = (self.build)(window, cx);
        if std::mem::take(&mut self.select_first) {
            self.selected = self.first_in(0, true).map(|block| (block, 0));
        }
        if self.selected.is_some_and(|at| self.entry(at).is_none()) {
            self.selected = None;
        }
        let ink = Ink::of(cx);
        // Tiles take the picker's width; anything else, the content's.
        let width = self
            .blocks
            .iter()
            .any(|block| matches!(block, Block::Grid(..)))
            .then_some(GRID_WIDTH);
        let tile_width = width.map_or(px(100.), |width| {
            let columns = self
                .blocks
                .iter()
                .find_map(|block| matches!(block, Block::Grid(..)).then(|| block.columns()))
                .unwrap_or(4);
            tile_width(width, columns)
        });
        let mut children: Vec<AnyElement> = Vec::new();
        for (block_ix, block) in self.blocks.iter().enumerate() {
            let element = match block {
                Block::Separator => div()
                    .h(px(1.))
                    .mx(px(8.))
                    .my(px(6.))
                    .bg(ink.border)
                    .into_any_element(),
                Block::Label(text) => div()
                    .px(px(10.))
                    .pt(px(8.))
                    .pb(px(4.))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ink.faint)
                    .child(text.clone())
                    .into_any_element(),
                Block::Caption(text, action) => {
                    let target = (self.target)(cx);
                    let keys = action.as_ref().and_then(|action| {
                        binding(
                            action.as_ref(),
                            &[target.as_ref(), Some(&self.focus)],
                            window,
                        )
                    });
                    div()
                        .flex()
                        .justify_between()
                        .items_end()
                        .px(px(10.))
                        .pt(px(6.))
                        .pb(px(2.))
                        .text_xs()
                        .text_color(ink.muted)
                        .child(text.clone())
                        .children(keys.map(|keys| div().text_color(ink.faint).child(keys)))
                        .into_any_element()
                }
                Block::Row(entry) => {
                    self.render_entry((block_ix, 0), entry, &ink, tile_width, window, cx)
                }
                Block::Segment(entries) => div()
                    .flex()
                    .gap(px(2.))
                    .p(px(3.))
                    .mx(px(4.))
                    .mt(px(2.))
                    .mb(px(4.))
                    .rounded(px(8.))
                    .bg(ink.hover)
                    .children(
                        entries
                            .iter()
                            .enumerate()
                            .map(|(ix, entry)| {
                                self.render_entry(
                                    (block_ix, ix),
                                    entry,
                                    &ink,
                                    tile_width,
                                    window,
                                    cx,
                                )
                            })
                            .collect::<Vec<_>>(),
                    )
                    .into_any_element(),
                Block::Grid(_, entries) => div()
                    .flex()
                    .flex_wrap()
                    .gap(TILE_GAP)
                    .px(GRID_INSET)
                    .pt(px(4.))
                    .pb(px(6.))
                    .children(
                        entries
                            .iter()
                            .enumerate()
                            .map(|(ix, entry)| {
                                self.render_entry(
                                    (block_ix, ix),
                                    entry,
                                    &ink,
                                    tile_width,
                                    window,
                                    cx,
                                )
                            })
                            .collect::<Vec<_>>(),
                    )
                    .into_any_element(),
            };
            children.push(element);
        }

        let submenu = self.sub.as_ref().and_then(|sub| {
            let row = self.sub_rows.borrow().get(&sub.at).copied()?;
            Some({
                deferred(
                    anchored()
                        .attach(
                            row.extend(Edges {
                                top: PADDING,
                                right: PADDING + px(4.),
                                bottom: PADDING,
                                left: PADDING + px(4.),
                            }),
                            Anchor::TopRight,
                        )
                        .anchor(Anchor::TopLeft)
                        .snap_to_window_with_margin(px(8.))
                        .child(sub.menu.clone()),
                )
                .with_priority(2)
            })
        });

        let bounds = self.bounds.clone();
        let shadow = vec![
            BoxShadow::new(
                px(0.),
                px(18.),
                gpui_kit::black().opacity(if ink.dark { 0.5 } else { 0.22 }),
            )
            .blur_radius(px(40.))
            .spread_radius(px(-12.)),
            BoxShadow::new(px(0.), px(4.), gpui_kit::black().opacity(0.1))
                .blur_radius(px(10.))
                .spread_radius(px(-4.)),
        ];
        let panel = div()
            .id("smep-menu")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .when(!self.nested, |this| {
                this.on_mouse_down_out(cx.listener(Self::on_mouse_down_out))
            })
            .occlude()
            .on_prepaint(move |b, _, _| bounds.set(b))
            .flex()
            .flex_col()
            .p(PADDING)
            .when_some(width, |this, width| this.w(width))
            .when(width.is_none(), |this| this.min_w(MIN_WIDTH))
            .bg(ink.paper)
            .text_color(ink.text)
            .text_size(px(13.5))
            .rounded(RADIUS)
            .border_1()
            .border_color(ink.border)
            .shadow(shadow)
            .children(children)
            .children(submenu);
        if cx.reduce_motion() {
            return panel.into_any_element();
        }
        panel
            .with_animation(
                ElementId::NamedInteger("menu-in".into(), cx.entity_id().as_u64()),
                Animation::new(OPEN).with_easing(crate::motion::ease_out),
                |this, t| this.opacity(t).mt(px(-4.) * (1. - t)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, black, white};

    use super::*;

    fn nothing() -> impl Fn(&mut Window, &mut App) + 'static {
        |_, _| {}
    }

    fn row(label: &'static str) -> Entry {
        Entry::command(None, label, nothing())
    }

    fn option(label: &'static str) -> Entry {
        Entry::option(None, label, false, nothing())
    }

    fn tile(name: &'static str) -> Entry {
        Entry::tile(
            Tile {
                name: name.into(),
                on: false,
                bar: black(),
                paper: white(),
                ink: black(),
                accent: black().into(),
                font: None,
            },
            nothing(),
        )
    }

    /// A row, a separator, a segment of three, a grid of five two a row,
    /// a row.
    fn blocks() -> Vec<Block> {
        vec![
            Block::Row(row("a")),
            Block::Separator,
            Block::Segment(vec![option("x"), option("y"), option("z")]),
            Block::Grid(2, ["t1", "t2", "t3", "t4", "t5"].map(tile).into()),
            Block::Row(row("b")),
        ]
    }

    fn moves(cx: &mut TestAppContext, check: impl FnOnce(&Menu)) {
        cx.update(|cx| {
            let menu = cx.new(|cx| {
                let mut menu = Menu::new(Rc::new(|_, _| Vec::new()), Rc::new(|_| None), cx);
                menu.blocks = blocks();
                menu
            });
            check(menu.read(cx));
        });
    }

    #[gpui_kit::test]
    fn the_keys_move_through_the_entries_as_laid_out(cx: &mut TestAppContext) {
        moves(cx, |menu| {
            let go = |from, key| menu.moved(from, key);
            // From nothing: Down the first, Up the last, Left and Right none.
            assert_eq!(go(None, Move::Down), Some((0, 0)));
            assert_eq!(go(None, Move::Up), Some((4, 0)));
            assert_eq!(go(None, Move::Right), None);
            assert_eq!(go(None, Move::Left), None);
            // Past the separator; along the segment, stopping at its ends.
            assert_eq!(go(Some((0, 0)), Move::Down), Some((2, 0)));
            assert_eq!(go(Some((2, 0)), Move::Right), Some((2, 1)));
            assert_eq!(go(Some((2, 2)), Move::Right), None);
            assert_eq!(go(Some((2, 0)), Move::Left), None);
            assert_eq!(go(Some((0, 0)), Move::Right), None);
            // Down keeps the column where the grid has one.
            assert_eq!(go(Some((2, 2)), Move::Down), Some((3, 1)));
            assert_eq!(go(Some((3, 1)), Move::Down), Some((3, 3)));
            assert_eq!(go(Some((3, 3)), Move::Down), Some((4, 0)));
            assert_eq!(go(Some((3, 4)), Move::Up), Some((3, 2)));
            assert_eq!(go(Some((3, 0)), Move::Up), Some((2, 0)));
            assert_eq!(
                go(Some((3, 1)), Move::Right),
                None,
                "a row of the grid ends"
            );
            assert_eq!(go(Some((3, 4)), Move::Right), None, "the last row is short");
            // Up from below lands on the grid's last row.
            assert_eq!(go(Some((4, 0)), Move::Up), Some((3, 4)));
            // Round at the ends.
            assert_eq!(go(Some((4, 0)), Move::Down), Some((0, 0)));
            assert_eq!(go(Some((0, 0)), Move::Up), Some((4, 0)));
        });
    }

    #[gpui_kit::test]
    fn a_menu_without_entries_moves_nowhere(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let menu = cx.new(|cx| {
                let mut menu = Menu::new(Rc::new(|_, _| Vec::new()), Rc::new(|_| None), cx);
                menu.blocks = vec![Block::Separator, Block::Label("only".into())];
                menu
            });
            let menu = menu.read(cx);
            assert!(menu.is_empty());
            for key in [Move::Up, Move::Down, Move::Left, Move::Right] {
                assert_eq!(menu.moved(None, key), None, "{key:?}");
            }
        });
    }

    #[test]
    fn four_tiles_fit_a_row_of_the_picker() {
        let width = tile_width(GRID_WIDTH, 4);
        let inner = GRID_WIDTH - px(2.) - PADDING * 2. - GRID_INSET * 2.;
        assert!(
            width * 4. + TILE_GAP * 3. <= inner,
            "{width:?} in {inner:?}"
        );
        assert!(width > px(90.), "{width:?}");
    }

    #[test]
    fn every_icon_drawn_is_bundled() {
        for name in ICONS {
            let path = format!("icons/{name}.svg");
            assert!(AppAssets.load(&path).unwrap().is_some(), "{path}");
        }
    }
}
