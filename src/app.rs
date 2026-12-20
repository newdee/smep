//! The root view: the open documents in tabs, each a Markdown editor and
//! its live preview, with the outline of the one on screen beside it.

use std::cell::Cell;
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

// The preview uses gpui-base's `TextView` directly: the component wrapper
// folds its own style onto the app theme and offers no colour overrides,
// while the base one takes a full `TextViewStyle`, which the preview themes
// need. Without a style it renders with the defaults the component theme
// installs, so the "System" theme looks exactly as before.
use gpui_kit::base::input::{
    InputBaseState, MultiLineMode, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle, TabSize,
};
use gpui_kit::base::text::TextView;
use gpui_kit::base::{ElementExt as _, POPUP_PRIORITY};
use gpui_kit::component::input::{
    Copy, Cut, Editor, EditorState, Input, InputEvent, InputState, MovePageDown, MovePageUp, Paste,
    Position, Redo, Replace, RopeExt as _, Search, SelectAll, TextareaState, Undo,
};
use gpui_kit::component::text::TextViewState;
use gpui_kit::component::{
    ActiveTheme as _, Theme, ThemeColor, TitleBar, h_flex, h_resizable, resizable_panel, v_flex,
    window_border,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::convert;
use crate::defaults;
use crate::export;
use crate::highlight::{self, Heading};
use crate::insert;
use crate::io::{self, Document};
use crate::keymap::{
    self, CloseTab, ExportHtml, ExportPdf, Import, MakeDefault, NewTab, NextTab, Open, PreviousTab,
    Quit, Save, SaveAs, TextFull, TextMedium, TextNarrow, TextWide, ToggleEditing,
    ToggleFullscreen, ToggleMenuBar, ToggleOutline, ToggleVim, ViewRendered, ViewSource, ViewSplit,
};
use crate::menu::{self, Block, Entry, Menu, Step};
use crate::motion::{self, Effect, Glide, InkDrop, ThemeFade};
use crate::outline::{self, SectionKey};
use crate::rendered::{self, RenderedEvent, RenderedView};
use crate::settings::{Settings, TextWidth, ViewMode};
use crate::theme::{self, PreviewTheme};
use crate::vim::{self, Vim};

/// How long typing has to pause before the preview re-parses.
pub const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(80);

/// How the preview interprets the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewFormat {
    Markdown,
    Html,
}

impl PreviewFormat {
    pub fn for_path(path: &Path) -> Self {
        match path.extension().and_then(|ext| ext.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm") => {
                Self::Html
            }
            _ => Self::Markdown,
        }
    }
}

/// Which menu is open: one of the title bar's, the theme picker under its
/// swatch, or one opened where the pointer or the cursor is (insert,
/// the editor's right-click menu, the page's).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuKind {
    File,
    Edit,
    View,
    Themes,
    Popup,
}

impl MenuKind {
    /// The title bar's menus, left to right.
    const BAR: [Self; 3] = [Self::File, Self::Edit, Self::View];

    fn label(self) -> &'static str {
        match self {
            Self::File => "File",
            Self::Edit => "Edit",
            Self::View => "View",
            Self::Themes => "Themes",
            Self::Popup => "Menu",
        }
    }
}

/// The menu open, and where: its corner `corner` at `position`.
struct OpenMenu {
    kind: MenuKind,
    menu: Entity<Menu>,
    position: Point<Pixels>,
    corner: Anchor,
    _events: [Subscription; 2],
}

/// Where the title bar's buttons were laid out, for the menus they open.
#[derive(Default)]
struct BarLayout {
    /// The File, Edit and View buttons.
    buttons: Cell<[Bounds<Pixels>; 3]>,
    /// The theme swatch.
    swatch: Cell<Bounds<Pixels>>,
}

/// The title bar's height.
const TITLE_BAR: Pixels = px(46.);
/// A window control's width (Windows draws its own the same).
const WINDOW_CONTROL: Pixels = px(46.);
/// The narrowest a tab gets before the tabs scroll.
const TAB_MIN: Pixels = px(96.);
/// How much faster than the name the folder in the title bar shortens.
const FOLDER_SHRINK: f32 = 20.;
/// The smallest the window gets: the title bar's buttons (634 px of them
/// with Windows' controls) and some of the document's name still fit.
pub const MIN_WINDOW: Size<Pixels> = Size {
    width: px(680.),
    height: px(420.),
};

/// Vim's command line while it is open: what it is for, the text typed,
/// and the editor the command goes back to.
struct VimPrompt {
    prompt: vim::Prompt,
    input: Entity<InputState>,
    editor: ActiveEditor,
    _blur: Subscription,
}

/// The input the user is typing in: the source editor, or the block being
/// edited in the rendered view. Menus and the "+" work on whichever it is.
#[derive(Clone)]
enum ActiveEditor {
    Source(Entity<EditorState>),
    Block(Entity<TextareaState>),
}

impl ActiveEditor {
    /// Run `f` on the state, whichever kind it is.
    fn read<R>(&self, cx: &App, f: impl FnOnce(&dyn LineInput) -> R) -> R {
        match self {
            Self::Source(editor) => f(editor.read(cx)),
            Self::Block(editor) => f(editor.read(cx)),
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Self::Source(editor) => editor.focus_handle(cx),
            Self::Block(editor) => editor.focus_handle(cx),
        }
    }

    fn entity_id(&self) -> EntityId {
        match self {
            Self::Source(editor) => editor.entity_id(),
            Self::Block(editor) => editor.entity_id(),
        }
    }

    /// Do what Vim mode asked for, in order.
    fn apply_vim(&self, ops: &[vim::Op], window: &mut Window, cx: &mut App) {
        let focus = self.focus_handle(cx);
        for op in ops {
            match op {
                vim::Op::Undo | vim::Op::Redo => {
                    if *op == vim::Op::Undo {
                        focus.dispatch_action(&Undo, window, cx);
                    } else {
                        focus.dispatch_action(&Redo, window, cx);
                    }
                    // Undo may leave the restored text selected; Normal mode
                    // wants a cursor, at its start.
                    self.collapse_selection(cx);
                }
                vim::Op::PageDown => focus.dispatch_action(&MovePageDown, window, cx),
                vim::Op::PageUp => focus.dispatch_action(&MovePageUp, window, cx),
                vim::Op::Edit { .. } | vim::Op::Cursor(_) | vim::Op::Select(_) => {
                    self.edit_vim(op, window, cx);
                }
                // The window's: `Smep::run_vim_commands`.
                vim::Op::Prompt(_)
                | vim::Op::Write
                | vim::Op::Quit { .. }
                | vim::Op::WriteQuit { .. }
                | vim::Op::Options => {}
            }
        }
    }

    fn edit_vim(&self, op: &vim::Op, window: &mut Window, cx: &mut App) {
        match self {
            Self::Source(editor) => {
                editor.update(cx, |state, cx| apply_vim_op(state, op, window, cx));
            }
            Self::Block(editor) => {
                editor.update(cx, |state, cx| apply_vim_op(state, op, window, cx));
            }
        }
    }

    fn collapse_selection(&self, cx: &mut App) {
        match self {
            Self::Source(editor) => editor.update(cx, collapse_selection),
            Self::Block(editor) => editor.update(cx, collapse_selection),
        }
    }

    /// Window-space bounds of the cursor's line, once the input has laid out.
    fn cursor_line_bounds(&self, cx: &App) -> Option<Bounds<Pixels>> {
        self.read(cx, |state| state.cursor_line_bounds())
    }

    fn cursor_line_is_blank(&self, cx: &App) -> bool {
        self.read(cx, |state| state.cursor_line_trimmed().is_empty())
    }

    /// Put a block's skeleton at the cursor.
    fn insert(&self, kind: insert::BlockKind, window: &mut Window, cx: &mut App) {
        match self {
            Self::Source(editor) => editor.update(cx, |state, cx| {
                insert::insert_block(state, kind, window, cx);
            }),
            Self::Block(editor) => editor.update(cx, |state, cx| {
                insert::insert_block(state, kind, window, cx);
            }),
        }
    }
}

/// Show a source editor with Vim's options: line numbers, wrapping, and the
/// Tab indent ('shiftwidth').
fn show_options(
    editor: &Entity<EditorState>,
    options: &vim::Options,
    window: &mut Window,
    cx: &mut App,
) {
    editor.update(cx, |state, cx| {
        state.set_line_number(options.number, window, cx);
        state.set_soft_wrap(options.wrap, window, cx);
        state.set_tab_size(
            TabSize {
                tab_size: options.shiftwidth,
                hard_tabs: false,
            },
            cx,
        );
    });
}

/// Make one of Vim mode's edits or moves.
fn apply_vim_op<M: MultiLineMode>(
    state: &mut InputBaseState<M>,
    op: &vim::Op,
    window: &mut Window,
    cx: &mut Context<InputBaseState<M>>,
) {
    match op {
        vim::Op::Edit { range, text } => {
            if range.is_empty() && text.is_empty() {
                return;
            }
            state.set_selected_range(range.clone(), cx);
            state.replace(text.clone(), window, cx);
        }
        vim::Op::Cursor(at) => state.set_selected_range(*at..*at, cx),
        vim::Op::Select(range) => state.set_selected_range(range.clone(), cx),
        _ => {}
    }
}

fn collapse_selection<M: MultiLineMode>(
    state: &mut InputBaseState<M>,
    cx: &mut Context<InputBaseState<M>>,
) {
    let start = state.selected_range().start;
    state.set_selected_range(start..start, cx);
}

/// What [`ActiveEditor`] needs from either kind of input state.
trait LineInput {
    fn cursor_line_bounds(&self) -> Option<Bounds<Pixels>>;
    fn cursor_line_trimmed(&self) -> String;
    /// The text, the cursor and the selection, as Vim mode reads them.
    fn vim_snapshot(&self) -> (String, usize, Range<usize>);
    /// Window-space bounds of the character at the cursor, for Vim's block
    /// cursor: a half-square at the end of a line.
    fn cursor_char_bounds(&self) -> Option<Bounds<Pixels>>;
    /// The cursor, while it is on screen.
    fn caret(&self) -> Option<Caret>;
}

/// Where the cursor is: its offset in the text, its bounds in the window
/// (a caret's width, a row's height) and the bounds of the input it is in.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Caret {
    offset: usize,
    bounds: Bounds<Pixels>,
    field: Bounds<Pixels>,
}

impl<M: MultiLineMode> LineInput for InputBaseState<M> {
    fn cursor_line_bounds(&self) -> Option<Bounds<Pixels>> {
        let line = insert::cursor_line_range(self);
        self.range_to_bounds(&(line.start..line.start))
    }

    fn cursor_line_trimmed(&self) -> String {
        insert::cursor_line_trimmed(self)
    }

    fn vim_snapshot(&self) -> (String, usize, Range<usize>) {
        (
            self.text().to_string(),
            self.cursor(),
            self.selected_range(),
        )
    }

    fn cursor_char_bounds(&self) -> Option<Bounds<Pixels>> {
        let at = self.cursor();
        let caret = self.range_to_bounds(&(at..at))?;
        // The character's right edge, when it is on the same row: a wrapped
        // row ends with no edge of its own.
        let width = self
            .text()
            .char_at(at)
            .filter(|&c| c != '\n')
            .and_then(|c| self.range_to_bounds(&(at + c.len_utf8()..at + c.len_utf8())))
            .filter(|end| end.top() == caret.top() && end.left() > caret.left())
            .map_or(caret.size.height / 2., |end| end.left() - caret.left());
        Some(Bounds::new(caret.origin, size(width, caret.size.height)))
    }

    fn caret(&self) -> Option<Caret> {
        let offset = self.cursor();
        let bounds = self.range_to_bounds(&(offset..offset))?;
        let field = self.input_bounds();
        // A row half scrolled out of the input is off screen too.
        let shown =
            bounds.top() >= field.top() - px(1.) && bounds.bottom() <= field.bottom() + px(1.);
        shown.then_some(Caret {
            offset,
            bounds,
            field,
        })
    }
}

/// One open document: its editor and preview, kept in sync, and what is
/// known about it on disk.
///
/// The editor state owns the text. Every change it emits is copied into
/// `source` at once (that drives the dirty marker) and handed to the preview
/// after a short pause in typing (`previewed` is what the preview has).
/// `saved` is the text as it last was on disk; the document is dirty while
/// `source` differs from it.
struct DocumentTab {
    /// Names the tab across awaits, where its index may have changed.
    id: TabId,
    editor: Entity<EditorState>,
    preview: Entity<TextViewState>,
    /// The rendered view, editable block by block; shares `editor`'s text.
    rendered: Entity<RenderedView>,
    path: Option<PathBuf>,
    /// The file a converted document came from; names it and places its
    /// first save while it has no path of its own.
    origin: Option<PathBuf>,
    format: PreviewFormat,
    source: SharedString,
    previewed: SharedString,
    saved: SharedString,
    preview_refresh: Option<Task<()>>,
    /// Start line of each top-level block in `previewed`; one preview item each.
    blocks: Vec<usize>,
    /// The headings of `previewed`, for the outline.
    headings: Vec<Heading>,
    /// The sections folded away in the outline (not in the document).
    folded: HashSet<SectionKey>,
    /// The editor's top line last pushed to the preview.
    scroll_sync: Option<usize>,
    /// Vim's search highlight in the editor, made when first needed.
    search_marks: Option<RangeDecorationCollection>,
    /// The search whose matches `search_marks` shows; `None`: no matches shown.
    marked: Option<vim::Highlight>,
    _subscriptions: Vec<Subscription>,
}

type TabId = u64;

/// Vim's search highlight: amber and see-through, as Vim's yellow `Search`,
/// on light and dark themes alike.
fn search_mark_color() -> Hsla {
    hsla(0.13, 0.95, 0.55, 0.35)
}

impl DocumentTab {
    fn is_dirty(&self) -> bool {
        self.source != self.saved
    }

    /// The document's path, or the one it would suggest: the original's
    /// with `.md` for a converted document. `None` for a blank one.
    fn named_path(&self) -> Option<PathBuf> {
        self.path
            .clone()
            .or_else(|| self.origin.as_deref().map(convert::markdown_path_for))
    }

    /// The document's directory, where its relative images are looked up;
    /// `None` for a document that has no place yet.
    fn document_dir(&self) -> Option<PathBuf> {
        self.named_path()
            .as_deref()
            .and_then(Path::parent)
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(Path::to_path_buf)
    }

    /// A blank document nobody has typed in: opening a file replaces it
    /// rather than opening a tab beside it.
    fn is_pristine(&self) -> bool {
        self.path.is_none()
            && self.origin.is_none()
            && self.source.is_empty()
            && self.saved.is_empty()
    }

    /// The tab's label: the name, after a dot while unsaved.
    fn label(&self) -> String {
        format!(
            "{}{}",
            if self.is_dirty() { "● " } else { "" },
            Document::display_name(self.named_path().as_deref())
        )
    }

    /// Whether this tab holds the file at `path`.
    fn holds(&self, path: &Path) -> bool {
        self.path
            .as_deref()
            .is_some_and(|own| io::same_file(own, path))
    }
}

/// The window: a tab per open document (the bar shows once there are two),
/// the outline of the one on screen beside it when asked for, and the
/// title bar with the menus.
pub struct Smep {
    tabs: Vec<DocumentTab>,
    /// Index of the tab on screen.
    active: usize,
    next_tab: TabId,
    menu: Option<OpenMenu>,
    bar: Rc<BarLayout>,
    /// The tabs' row, scrolled to the tab shown.
    tab_scroll: ScrollHandle,
    settings: Settings,
    /// Editing, or reading: the document rendered and untouchable. Every
    /// launch starts reading; this is not remembered.
    editing: bool,
    /// Focus for the window when no editor is shown (rendered mode), so the
    /// shortcuts bound on the root keep working.
    focus_handle: FocusHandle,
    /// Focus of the reading pane: the keys scroll the document from here.
    reading_focus: FocusHandle,
    /// Vim mode's state, used while `settings.vim_mode` is on.
    vim: Vim,
    /// The editor Vim's keys last went to.
    vim_editor: Option<EntityId>,
    vim_prompt: Option<VimPrompt>,
    /// Whether the system's appearance is dark, for the themes that follow it.
    system_dark: bool,
    /// The colours on their way from the last theme to this one.
    fade: Option<ThemeFade>,
    fade_task: Option<Task<()>>,
    /// The window's background as last set: opaque, or the system's blur.
    backdrop: WindowBackgroundAppearance,
    /// The cursor's glow and its line's light, gliding after it.
    caret_glide: Option<Glide>,
    line_glide: Option<Glide>,
    /// The outline's marker, gliding from section to section.
    marker_glide: Option<Glide>,
    /// Where the outline's marked row (with its index) was laid out last,
    /// and the window's body under its bars (the outline's height): the
    /// marker is drawn over the row, inside the body.
    marked_row: Rc<Cell<Option<LaidOutRow>>>,
    body_view: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The drops of ink spreading from the cursor.
    ink: Vec<InkDrop>,
    /// The heading lit after a jump to it.
    flash: Option<Flash>,
    /// Counts the pages shown, so that each rises into place anew.
    pages_shown: u64,
    /// The heading under the pointer in the page, which shows its §.
    anchor: Option<usize>,
    /// Names each drop of ink and each flash, so each animates anew.
    next_mark: u64,
    _subscriptions: Vec<Subscription>,
}

/// A heading of tab `tab` lit after a jump to it.
#[derive(Clone, Copy, Debug)]
struct Flash {
    id: u64,
    tab: TabId,
    heading: usize,
    started: Instant,
}

/// How often a theme fade redraws: a frame at 60 Hz.
const FADE_FRAME: Duration = Duration::from_millis(16);

/// The system's blur behind a translucent window: Mica on Windows 11, the
/// window's own blur elsewhere (vibrancy on macOS, the compositor's on
/// Linux, where it has one).
const BLUR: WindowBackgroundAppearance = if cfg!(target_os = "windows") {
    WindowBackgroundAppearance::MicaBackdrop
} else {
    WindowBackgroundAppearance::Blurred
};

/// How far left of the page's text the pointer still counts as over a
/// heading, so it can reach the § there.
const ANCHOR_REACH: Pixels = px(44.);

/// How far an arrow key scrolls the document being read; a page is the
/// viewport less this.
const LINE_STEP: Pixels = px(40.);

/// The outline's width.
const OUTLINE_WIDTH: Pixels = px(240.);

/// What is left of the outline when it is folded away: a strip to unfold it.
const OUTLINE_STRIP: Pixels = px(18.);

fn preview_state(
    format: PreviewFormat,
    text: &str,
    cx: &mut Context<TextViewState>,
) -> TextViewState {
    match format {
        PreviewFormat::Markdown => TextViewState::markdown(text, cx),
        PreviewFormat::Html => TextViewState::html(text, cx),
    }
}

/// The first buffer line the editor currently renders, once it has laid
/// out. `None` before the first layout.
///
/// The editor reports its first visible display row; the display map turns
/// it into a buffer line, which differs from it under soft wrap and folds.
/// An outline row's index and where it was laid out.
type LaidOutRow = (usize, Bounds<Pixels>);

/// Run `f` on the window's view, from a menu entry.
fn on_smep(
    this: &WeakEntity<Smep>,
    f: impl Fn(&mut Smep, &mut Window, &mut Context<Smep>) + 'static,
) -> impl Fn(&mut Window, &mut App) + 'static {
    let this = this.clone();
    move |window, cx| {
        let _ = this.update(cx, |smep, cx| f(smep, window, cx));
    }
}

/// A menu that `blocks` makes from the window's state, anew every frame.
fn smep_menu(
    this: WeakEntity<Smep>,
    blocks: impl Fn(&Smep, &WeakEntity<Smep>) -> Vec<Block> + 'static,
) -> menu::Build {
    Rc::new(move |_, cx| {
        this.upgrade()
            .map(|smep| blocks(smep.read(cx), &this))
            .unwrap_or_default()
    })
}

/// The File menu.
fn file_blocks() -> Vec<Block> {
    let row = |icon, label, action: Box<dyn Action>| Block::Row(Entry::action(icon, label, action));
    vec![
        row("file-plus", "New Tab", Box::new(NewTab)),
        row("folder-open", "Open…", Box::new(Open)),
        row("import", "Import as Markdown…", Box::new(Import)),
        Block::Separator,
        row("save", "Save", Box::new(Save)),
        row("save-all", "Save As…", Box::new(SaveAs)),
        Block::Separator,
        Block::Label("Export".into()),
        row("file-text", "PDF…", Box::new(ExportPdf)),
        row("code", "HTML…", Box::new(ExportHtml)),
        Block::Separator,
        row(
            "star",
            "Open Markdown Files with smep",
            Box::new(MakeDefault),
        ),
        Block::Separator,
        row("x", "Close Tab", Box::new(CloseTab)),
        Block::Row(Entry::action("power", "Quit", Box::new(Quit)).danger()),
    ]
}

/// The Edit menu.
fn edit_blocks(smep: &Smep, this: &WeakEntity<Smep>) -> Vec<Block> {
    let row = |icon, label, action: Box<dyn Action>| Block::Row(Entry::action(icon, label, action));
    vec![
        row("undo", "Undo", Box::new(Undo)),
        row("redo", "Redo", Box::new(Redo)),
        Block::Separator,
        row("scissors", "Cut", Box::new(Cut)),
        row("copy", "Copy", Box::new(Copy)),
        row("clipboard-paste", "Paste", Box::new(Paste)),
        row("square-dashed", "Select All", Box::new(SelectAll)),
        Block::Separator,
        row("search", "Find", Box::new(Search)),
        row("replace", "Replace", Box::new(Replace)),
        Block::Separator,
        Block::Row(Entry::switch(
            Some("keyboard"),
            "Vim Mode",
            smep.vim_enabled(),
            on_smep(this, |smep, window, cx| {
                smep.toggle_vim(&ToggleVim, window, cx)
            }),
        )),
    ]
}

/// The View menu: the mode, the layout and the text's width as segments,
/// the switches, the theme and the effects beside it.
fn view_blocks(smep: &Smep, this: &WeakEntity<Smep>) -> Vec<Block> {
    let editing = smep.editing;
    let mode = smep.view_mode();
    let width = smep.text_width();
    let writing = |write: bool, icon, label| {
        Entry::option(
            Some(icon),
            label,
            editing == write,
            on_smep(this, move |smep, window, cx| {
                smep.set_editing(write, window, cx)
            }),
        )
    };
    let layout = |candidate: ViewMode, icon| {
        Entry::option(
            Some(icon),
            candidate.label(),
            candidate == mode,
            on_smep(this, move |smep, window, cx| {
                smep.set_view_mode(candidate, window, cx)
            }),
        )
    };
    let text_width = |candidate: TextWidth| {
        Entry::option(
            None,
            candidate.label(),
            candidate == width,
            on_smep(this, move |smep, _, cx| smep.set_text_width(candidate, cx)),
        )
    };
    vec![
        Block::Caption("Mode".into(), Some(Box::new(ToggleEditing))),
        Block::Segment(vec![
            writing(false, "book-open", "Read"),
            writing(true, "pen-line", "Write"),
        ]),
        Block::Caption("Layout while writing".into(), None),
        Block::Segment(vec![
            layout(ViewMode::Source, "code"),
            layout(ViewMode::Split, "columns-2"),
            layout(ViewMode::Rendered, "eye"),
        ]),
        Block::Caption("Text width".into(), None),
        Block::Segment(TextWidth::ALL.into_iter().map(text_width).collect()),
        Block::Separator,
        Block::Row(Entry::switch(
            Some("panel-left"),
            "Outline",
            smep.outline_shown(),
            on_smep(this, |smep, window, cx| {
                smep.toggle_outline(&ToggleOutline, window, cx)
            }),
        )),
        Block::Row(Entry::submenu(
            "palette",
            "Theme",
            Some(smep.preview_theme().label().into()),
            smep_menu(this.clone(), theme_blocks),
        )),
        Block::Row(effects_row(smep, this)),
        Block::Separator,
        Block::Row(Entry::action("arrow-right", "Next Tab", Box::new(NextTab))),
        Block::Row(Entry::action(
            "arrow-left",
            "Previous Tab",
            Box::new(PreviousTab),
        )),
        Block::Separator,
        Block::Row(Entry::switch(
            Some("panel-top"),
            "Menu Bar",
            smep.menu_bar_shown(),
            on_smep(this, |smep, window, cx| {
                smep.toggle_menu_bar(&ToggleMenuBar, window, cx)
            }),
        )),
        Block::Row(Entry::action(
            "fullscreen",
            "Full Screen",
            Box::new(ToggleFullscreen),
        )),
    ]
}

/// The themes as tiles, the current one marked: those that dress only the
/// page, then those that dress the whole window.
fn theme_blocks(smep: &Smep, this: &WeakEntity<Smep>) -> Vec<Block> {
    let current = smep.preview_theme();
    let tile = |theme: PreviewTheme| {
        let swatch = theme.swatch(smep.system_dark);
        let accent = match swatch.accent2 {
            Some(end) => linear_gradient(
                90.,
                linear_color_stop(swatch.accent, 0.),
                linear_color_stop(end, 1.),
            ),
            None => swatch.accent.into(),
        };
        Entry::tile(
            menu::Tile {
                name: theme.label().into(),
                on: theme == current,
                bar: swatch.bar,
                paper: swatch.paper,
                ink: swatch.ink,
                accent,
                font: swatch.font.map(SharedString::from),
            },
            on_smep(this, move |smep, _, cx| smep.set_preview_theme(theme, cx)),
        )
    };
    let (page, whole): (Vec<_>, Vec<_>) = theme::ALL
        .into_iter()
        .partition(|theme| theme.chrome().is_none());
    vec![
        Block::Label("Page themes · the window follows the system".into()),
        Block::Grid(4, page.into_iter().map(tile).collect()),
        Block::Label("Whole-window themes".into()),
        Block::Grid(4, whole.into_iter().map(tile).collect()),
    ]
}

/// The Effects row, with how many are on, opening the switches.
fn effects_row(smep: &Smep, this: &WeakEntity<Smep>) -> Entry {
    let on = smep.effects();
    let count = Effect::ALL
        .into_iter()
        .filter(|effect| on.get(*effect))
        .count();
    Entry::submenu(
        "sparkles",
        "Effects",
        Some(format!("{count} on").into()),
        smep_menu(this.clone(), effect_blocks),
    )
}

/// The effects, each a switch.
fn effect_blocks(smep: &Smep, this: &WeakEntity<Smep>) -> Vec<Block> {
    let on = smep.effects();
    let mut blocks: Vec<Block> = Effect::ALL
        .into_iter()
        .map(|effect| {
            Block::Row(Entry::switch(
                None,
                effect.label(),
                on.get(effect),
                on_smep(this, move |smep, _, cx| {
                    let was = smep.effects().get(effect);
                    smep.set_effect(effect, !was, cx);
                }),
            ))
        })
        .collect();
    blocks.push(Block::Separator);
    blocks.push(Block::Label(
        "With \u{201c}reduce motion\u{201d} on in the system, nothing moves.".into(),
    ));
    blocks
}

/// The theme picker: the tiles, then the effects.
fn picker_blocks(smep: &Smep, this: &WeakEntity<Smep>) -> Vec<Block> {
    let mut blocks = theme_blocks(smep, this);
    blocks.push(Block::Separator);
    blocks.push(Block::Row(effects_row(smep, this)));
    blocks
}

/// The block entries, one per snippet, inserting at `editor`'s cursor.
fn insert_blocks(editor: &ActiveEditor) -> Vec<Block> {
    insert::MENU
        .iter()
        .map(|entry| match entry {
            Some(kind) => {
                let (kind, editor) = (*kind, editor.clone());
                Block::Row(Entry::command(
                    Some(kind.icon()),
                    kind.label(),
                    move |window, cx| editor.insert(kind, window, cx),
                ))
            }
            None => Block::Separator,
        })
        .collect()
}
fn is_dark(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

fn top_visible_line(state: &EditorState) -> Option<usize> {
    let top_row = state.visible_row_range()?.start;
    Some(state.display_map().display_row_to_buffer_line(top_row))
}

impl Smep {
    pub fn new(
        document: Document,
        settings: Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = cx.weak_entity();
        let subscriptions = vec![
            window.observe_window_appearance({
                let this = this.clone();
                move |window, cx| {
                    let dark = is_dark(window.appearance());
                    let _ = this.update(cx, |this, cx| {
                        if this.system_dark != dark {
                            this.system_dark = dark;
                            this.redress(cx);
                        }
                    });
                }
            }),
            // Vim mode sees every keystroke before the key bindings and the
            // editor do, and keeps the ones it uses from them.
            cx.intercept_keystrokes({
                move |event, window, cx| {
                    let taken = this
                        .update(cx, |this, cx| this.on_vim_key(&event.keystroke, window, cx))
                        .unwrap_or(false);
                    if taken {
                        cx.stop_propagation();
                    }
                }
            }),
        ];

        // Closing with unsaved changes asks first, tab by tab. The platform
        // close is vetoed here and redone once the prompts resolve.
        window.on_window_should_close(cx, {
            let this = cx.weak_entity();
            move |window, cx| {
                let Some(smep) = this.upgrade() else {
                    return true;
                };
                if !smep.read(cx).is_dirty() {
                    return true;
                }
                let proceed = smep.update(cx, |this, cx| this.confirm_discard_all(window, cx));
                let handle = window.window_handle();
                cx.spawn(async move |cx| {
                    if proceed.await {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                })
                .detach();
                false
            }
        });

        let mut this = Self {
            tabs: Vec::new(),
            active: 0,
            next_tab: 0,
            menu: None,
            bar: Rc::default(),
            tab_scroll: ScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            reading_focus: cx.focus_handle(),
            settings,
            editing: false,
            vim: Vim::default(),
            vim_editor: None,
            vim_prompt: None,
            system_dark: is_dark(window.appearance()),
            fade: None,
            fade_task: None,
            backdrop: WindowBackgroundAppearance::Opaque,
            caret_glide: None,
            line_glide: None,
            marker_glide: None,
            marked_row: Rc::default(),
            body_view: Rc::default(),
            ink: Vec::new(),
            flash: None,
            pages_shown: 0,
            anchor: None,
            next_mark: 0,
            _subscriptions: subscriptions,
        };
        this.dress(cx);
        this.push_tab(document, window, cx);
        this.refresh_title(window);
        // Reading mode: the reading pane holds the focus so the root's
        // shortcuts and the scrolling keys work.
        this.reading_focus.focus(window, cx);
        this
    }

    /// Add a tab for `document` after the others, without showing it.
    /// Returns its index.
    fn push_tab(
        &mut self,
        document: Document,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let id = self.next_tab;
        self.next_tab += 1;
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .default_value(document.text.clone())
                .language(highlight::LANGUAGE)
                .soft_wrap(true)
                .line_number(false)
                .searchable(true)
                .placeholder("Write here. Type / on an empty line to insert a block.")
        });
        editor.update(cx, |state, cx| {
            state.set_highlighter_factory(highlight::factory(), cx);
        });
        // A tab opened after `:set nu` shows the numbers too.
        let options = self.editor_options();
        if options != vim::Options::default() {
            show_options(&editor, &options, window, cx);
        }
        let preview = cx.new(|cx| preview_state(document.format, &document.text, cx));
        let rendered = cx.new(|cx| RenderedView::new(editor.clone(), document.format, window, cx));
        // Only the tab on screen while editing has a writable rendered view
        // (see `show_active`).
        rendered.update(cx, |rendered, cx| rendered.set_read_only(true, window, cx));

        let subscriptions = vec![
            cx.subscribe_in(
                &rendered,
                window,
                move |this, _, event: &RenderedEvent, window, cx| match event {
                    RenderedEvent::SlashTyped => {
                        if this.tab().id == id {
                            this.open_insert_menu(window, cx);
                        }
                    }
                },
            ),
            cx.subscribe_in(
                &editor,
                window,
                move |this, editor, event: &InputEvent, window, cx| {
                    if let InputEvent::Change = event {
                        this.on_change(id, editor, window, cx);
                    }
                },
            ),
            // Cursor moves do not emit events; observe so the "+" follows the cursor.
            cx.observe(&editor, |_, _, cx| cx.notify()),
            // A block starting or ending its edit changes where menus send
            // their actions; the menus are rebuilt on render.
            cx.observe(&rendered, |_, _, cx| cx.notify()),
        ];

        let source: SharedString = document.text.into();
        // A converted document is new and unsaved; a read one is as on disk.
        let saved = if document.origin.is_some() {
            SharedString::default()
        } else {
            source.clone()
        };
        self.tabs.push(DocumentTab {
            id,
            editor,
            preview,
            rendered,
            path: document.path,
            origin: document.origin,
            format: document.format,
            source: source.clone(),
            previewed: source,
            saved,
            preview_refresh: None,
            blocks: Vec::new(),
            headings: Vec::new(),
            folded: HashSet::new(),
            scroll_sync: None,
            search_marks: None,
            marked: None,
            _subscriptions: subscriptions,
        });
        self.schedule_outline(id, window, cx);
        self.tabs.len() - 1
    }

    /// Open `documents` in tabs after the others, leaving the one on screen
    /// there (the rest of `smep a.md b.md`). A file already open is not
    /// opened twice.
    pub fn add_documents(
        &mut self,
        documents: Vec<Document>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for document in documents {
            let open = document
                .path
                .as_deref()
                .is_some_and(|path| self.tabs.iter().any(|tab| tab.holds(path)));
            if !open {
                self.push_tab(document, window, cx);
            }
        }
        cx.notify();
    }

    /// The tab on screen.
    fn tab(&self) -> &DocumentTab {
        &self.tabs[self.active]
    }

    fn tab_index(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    fn tab_by_id(&self, id: TabId) -> Option<&DocumentTab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    fn tab_by_id_mut(&mut self, id: TabId) -> Option<&mut DocumentTab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    #[cfg(test)]
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    #[cfg(test)]
    pub fn active_tab(&self) -> usize {
        self.active
    }

    /// A change in the editor of tab `id`.
    fn on_change(
        &mut self,
        id: TabId,
        editor: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.tab_index(id) else {
            return;
        };
        let tab = &mut self.tabs[ix];
        let was_dirty = tab.is_dirty();
        tab.source = editor.read(cx).value();
        let shown = ix == self.active;
        if shown && tab.is_dirty() != was_dirty {
            self.refresh_title(window);
        }
        self.schedule_preview_refresh(id, window, cx);
        self.sync_search_marks(Some(id), cx);
        if shown && Self::slash_typed(editor.read(cx)) {
            self.open_insert_menu(window, cx);
        }
        // A drop of ink where the edit left the cursor, once the frame with
        // the new text has laid it out.
        if shown && self.inking(cx) {
            let this = cx.weak_entity();
            window.on_next_frame(move |window, cx| {
                let _ = this.update(cx, |this, cx| this.drop_ink(window, cx));
            });
        }
        cx.notify();
    }

    /// Whether typing drops ink now.
    fn inking(&self, cx: &App) -> bool {
        self.editing && self.settings.effects.ink && !cx.reduce_motion()
    }

    /// Let a drop of ink spread from the cursor of the input being typed in.
    fn drop_ink(&mut self, window: &Window, cx: &mut Context<Self>) {
        let editor = self.active_editor(cx);
        // Asked again: the effect (or the system's motion) may have changed
        // since the edit asked for the drop.
        if !self.inking(cx) || !editor.focus_handle(cx).is_focused(window) {
            return;
        }
        let Some(caret) = editor.read(cx, |state| state.caret()) else {
            return;
        };
        let id = self.next_mark();
        self.ink.push(InkDrop {
            id,
            at: point(caret.bounds.left(), caret.bounds.center().y),
            started: cx.background_executor().now(),
        });
        if self.ink.len() > motion::INK_DROPS {
            self.ink.remove(0);
        }
        cx.notify();
    }

    /// A new name for a drop of ink or a flash.
    fn next_mark(&mut self) -> u64 {
        self.next_mark += 1;
        self.next_mark
    }

    /// Keep the editors' search highlight in step with Vim's: the tab on
    /// screen shows the last search's matches until `:noh`, and no tab shows
    /// any with Vim mode off. `changed`: the tab whose text changed, so its
    /// matches are found again. Only the tab on screen looks for matches;
    /// the others drop theirs, and look when shown.
    fn sync_search_marks(&mut self, changed: Option<TabId>, cx: &mut Context<Self>) {
        let want = self.vim.highlight().filter(|_| self.settings.vim_mode);
        let active = self.active;
        for (ix, tab) in self.tabs.iter_mut().enumerate() {
            let shown = want.clone().filter(|_| ix == active);
            let stale = changed == Some(tab.id) && tab.marked.is_some();
            if tab.marked == shown && !stale {
                continue;
            }
            let marks: Vec<RangeDecoration> = match &shown {
                Some(lit) => lit
                    .matches(&tab.editor.read(cx).text().to_string())
                    .into_iter()
                    .map(|range| {
                        RangeDecoration::new(range)
                            .with_style(RangeDecorationStyle::Fill)
                            .with_color(search_mark_color())
                    })
                    .collect(),
                None => Vec::new(),
            };
            match &tab.search_marks {
                Some(collection) => collection.set(marks, cx),
                None if !marks.is_empty() => {
                    tab.search_marks = Some(tab.editor.update(cx, |state, cx| {
                        state.create_range_decorations_collection(marks, cx)
                    }));
                }
                None => {}
            }
            tab.marked = shown;
        }
    }

    #[cfg(test)]
    pub fn reading_focus(&self) -> &FocusHandle {
        &self.reading_focus
    }

    /// The preview's list, which the keys scroll while reading.
    #[cfg(test)]
    pub fn reading_list(&self, cx: &App) -> ListState {
        self.tab().preview.read(cx).list_state().clone()
    }

    #[cfg(test)]
    pub fn is_editing(&self) -> bool {
        self.editing
    }

    /// What the window shows: the chosen view mode while editing, the
    /// rendered document while reading (as one page, the split view's
    /// preview; the block view is for editing).
    pub fn layout(&self) -> ViewMode {
        if self.editing {
            self.settings.view_mode
        } else {
            ViewMode::Rendered
        }
    }

    /// Switch between editing (the remembered view mode) and reading.
    pub fn set_editing(&mut self, editing: bool, window: &mut Window, cx: &mut Context<Self>) {
        if editing {
            // Writing starts in Vim's Normal mode, as Vim itself does.
            if !self.editing {
                self.vim.reset();
            }
            self.set_view_mode(self.settings.view_mode, window, cx);
            return;
        }
        if !self.editing {
            return;
        }
        self.editing = false;
        self.show_active(window, cx);
    }

    /// Put the active tab on screen as the mode wants it: while reading its
    /// rendered view is read-only (an edit in progress in a block ends) and
    /// the reading pane has the focus; while editing the view mode takes
    /// over (`set_view_mode`).
    fn show_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A menu opened over the page or the editor goes with them; the
        // title bar's stay (View's Read keeps View open, as Write does).
        if self.open_kind() == Some(MenuKind::Popup) {
            self.menu = None;
        }
        self.tab_scroll.scroll_to_item(self.active);
        // The page shown rises into place; the marks on the last one (its
        // §, its ink) go with it.
        self.pages_shown += 1;
        self.anchor = None;
        self.ink.clear();
        // A command line belongs to the editor it was opened from.
        self.close_vim_prompt(false, window, cx);
        if self.editing {
            self.set_view_mode(self.settings.view_mode, window, cx);
        } else {
            self.tab()
                .rendered
                .clone()
                .update(cx, |rendered, cx| rendered.set_read_only(true, window, cx));
            self.reading_focus.focus(window, cx);
        }
        self.sync_search_marks(None, cx);
        self.refresh_title(window);
        cx.notify();
    }

    /// Show tab `ix`. The tab left keeps its text, scroll and undo; its
    /// block edit, if any, ends.
    pub fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        if ix != self.active {
            let left = self.tab().rendered.clone();
            left.update(cx, |rendered, cx| rendered.set_read_only(true, window, cx));
            self.active = ix;
        }
        self.show_active(window, cx);
    }

    /// A new, empty document in a tab of its own.
    pub fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.push_tab(Document::empty(), window, cx);
        self.activate(ix, window, cx);
    }

    /// Close tab `ix`, after the unsaved-changes prompt. The last tab
    /// closed leaves an empty one: the window stays until it is closed.
    pub fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        self.activate(ix, window, cx);
        let id = self.tab().id;
        let proceed = self.confirm_discard(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if proceed.await {
                let _ = this.update_in(cx, |this, window, cx| this.remove_tab(id, window, cx));
            }
        })
        .detach();
    }

    fn remove_tab(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.tab_index(id) else {
            return;
        };
        self.tabs.remove(ix);
        if self.tabs.is_empty() {
            self.push_tab(Document::empty(), window, cx);
        }
        if ix < self.active {
            self.active -= 1;
        }
        self.active = self.active.min(self.tabs.len() - 1);
        self.show_active(window, cx);
    }

    fn new_tab_action(&mut self, _: &NewTab, window: &mut Window, cx: &mut Context<Self>) {
        self.new_tab(window, cx);
    }

    fn close_tab_action(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tab(self.active, window, cx);
    }

    fn next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        self.activate((self.active + 1) % self.tabs.len(), window, cx);
    }

    fn previous_tab(&mut self, _: &PreviousTab, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.tabs.len();
        self.activate((self.active + count - 1) % count, window, cx);
    }

    /// Keys scroll the document being read: a line, a page, the ends.
    /// Modified keys are shortcuts and pass.
    fn on_reading_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let list = self.tab().preview.read(cx).list_state().clone();
        let page = (list.viewport_bounds().size.height - LINE_STEP).max(LINE_STEP);
        match (keystroke.key.as_str(), modifiers.shift) {
            ("down", false) => list.scroll_by(LINE_STEP),
            ("up", false) => list.scroll_by(-LINE_STEP),
            ("pagedown", false) | ("space", false) => list.scroll_by(page),
            ("pageup", false) | ("space", true) => list.scroll_by(-page),
            ("home", false) => list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            }),
            ("end", false) => list.scroll_to_end(),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub fn preview_theme(&self) -> PreviewTheme {
        self.settings.preview_theme
    }

    /// Switch the theme and remember it; the window fades into it when
    /// that effect is on. A failed write only warns: the theme still
    /// applies for this session.
    pub fn set_preview_theme(&mut self, theme: PreviewTheme, cx: &mut Context<Self>) {
        if self.settings.preview_theme == theme {
            return;
        }
        let from = (self.settings.effects.crossfade && !cx.reduce_motion())
            .then(|| (cx.theme().colors, self.palette(cx)));
        self.settings.preview_theme = theme;
        self.save_settings();
        self.dress(cx);
        if let Some((colors, palette)) = from {
            self.start_fade(colors, palette, cx);
        }
        cx.notify();
    }

    /// Dress the application for the theme and the effects: the theme's own
    /// window, or Paper as the system's appearance says; then the accents'
    /// gradient and the glass.
    fn dress(&self, cx: &mut App) {
        let theme = self.preview_theme();
        theme::apply_chrome(theme, self.system_dark, cx);
        let palette = self.effects_palette(theme.resolve(cx.theme()));
        motion::dress(&palette, &self.settings.effects, cx);
    }

    /// The theme's palette under the effects, over the system's backdrop.
    fn effects_palette(&self, palette: theme::Palette) -> theme::Palette {
        motion::on_backdrop(self.settings.effects.palette(palette), self.system_dark)
    }

    /// Dress again for something other than a new theme (the system's
    /// appearance, an effect): at once, ending a fade, which would paint
    /// its colours, mixed toward the old dress, back over the new one.
    fn redress(&mut self, cx: &mut Context<Self>) {
        self.fade = None;
        self.fade_task = None;
        self.dress(cx);
        cx.notify();
    }

    /// The page's palette as the window draws it now: the theme's under the
    /// effects, part of the way from the last theme's while they fade.
    fn palette(&self, cx: &App) -> theme::Palette {
        let palette = self.effects_palette(self.preview_theme().resolve(cx.theme()));
        let fading = self
            .fade
            .as_ref()
            .and_then(|fade| Some((fade, fade.amount(cx.background_executor().now())?)));
        match fading {
            Some((fade, amount)) => fade.palette(&palette, amount),
            None => palette,
        }
    }

    /// The page's palette as it is painted: [`Self::palette`], on the
    /// window's glass when that is on.
    fn page_palette(&self, cx: &App) -> theme::Palette {
        let palette = self.palette(cx);
        if self.settings.effects.translucent {
            motion::page_on_glass(palette, cx.theme().background)
        } else {
            palette
        }
    }

    /// Fade the application's colours from `from` (and the page's from
    /// `from_palette`) into the theme just dressed, a frame at a time.
    fn start_fade(
        &mut self,
        from: ThemeColor,
        from_palette: theme::Palette,
        cx: &mut Context<Self>,
    ) {
        let fade = ThemeFade::new(
            &from,
            &cx.theme().colors,
            from_palette,
            cx.background_executor().now(),
        );
        let start = fade.colors(0.);
        Theme::update(cx, |theme| theme.colors = start);
        self.fade = Some(fade);
        // Replacing the task cancels the fade it was running.
        self.fade_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FADE_FRAME).await;
                match this.update(cx, |this, cx| this.step_fade(cx)) {
                    Ok(true) => {}
                    _ => return,
                }
            }
        }));
    }

    /// One frame of the fade. False once it is over, the new theme then in
    /// place to the last token.
    fn step_fade(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(fade) = &self.fade else {
            return false;
        };
        match fade.amount(cx.background_executor().now()) {
            Some(amount) => {
                let colors = fade.colors(amount);
                Theme::update(cx, |theme| theme.colors = colors);
                cx.notify();
                true
            }
            None => {
                self.fade = None;
                self.dress(cx);
                cx.notify();
                false
            }
        }
    }

    pub fn effects(&self) -> motion::Effects {
        self.settings.effects
    }

    /// Turn an effect on or off; remembered.
    pub fn set_effect(&mut self, effect: Effect, on: bool, cx: &mut Context<Self>) {
        if self.settings.effects.get(effect) == on {
            return;
        }
        self.settings.effects.set(effect, on);
        self.save_settings();
        match effect {
            Effect::Translucent | Effect::Accents => self.redress(cx),
            Effect::CaretGlow => self.caret_glide = None,
            Effect::LineGlide => self.line_glide = None,
            Effect::Ink => self.ink.clear(),
            Effect::OutlineFollow => self.marker_glide = None,
            Effect::JumpFlash => self.flash = None,
            Effect::HeadingAnchors => self.anchor = None,
            Effect::Crossfade | Effect::PageEntrance => {}
        }
        cx.notify();
    }

    pub fn view_mode(&self) -> ViewMode {
        self.settings.view_mode
    }

    /// Show source, split, or rendered; remembered across runs. Choosing a
    /// view mode means editing, so reading mode ends.
    pub fn set_view_mode(&mut self, mode: ViewMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.view_mode != mode {
            self.settings.view_mode = mode;
            self.save_settings();
        }
        self.editing = true;
        let rendered = self.tab().rendered.clone();
        rendered.update(cx, |rendered, cx| rendered.set_read_only(false, window, cx));
        if mode == ViewMode::Rendered {
            // The rendered view takes focus (its active block, if any, takes
            // it from there), so the root's shortcuts keep working.
            match rendered.read(cx).active_editor() {
                Some(block) => block.update(cx, |state, cx| state.focus(window, cx)),
                None => rendered.read(cx).focus_handle().clone().focus(window, cx),
            }
        } else {
            self.tab()
                .editor
                .clone()
                .update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    pub fn menu_bar_shown(&self) -> bool {
        self.settings.menu_bar
    }

    pub fn outline_shown(&self) -> bool {
        !self.settings.outline_folded
    }

    fn save_settings(&self) {
        if let Err(err) = self.settings.save() {
            eprintln!("smep: could not save settings: {err}");
        }
    }

    fn view_source(&mut self, _: &ViewSource, window: &mut Window, cx: &mut Context<Self>) {
        self.set_view_mode(ViewMode::Source, window, cx);
    }

    fn view_split(&mut self, _: &ViewSplit, window: &mut Window, cx: &mut Context<Self>) {
        self.set_view_mode(ViewMode::Split, window, cx);
    }

    fn view_rendered(&mut self, _: &ViewRendered, window: &mut Window, cx: &mut Context<Self>) {
        self.set_view_mode(ViewMode::Rendered, window, cx);
    }

    fn toggle_editing(&mut self, _: &ToggleEditing, window: &mut Window, cx: &mut Context<Self>) {
        self.set_editing(!self.editing, window, cx);
    }

    fn toggle_menu_bar(&mut self, _: &ToggleMenuBar, _: &mut Window, cx: &mut Context<Self>) {
        self.settings.menu_bar = !self.settings.menu_bar;
        self.save_settings();
        cx.notify();
    }

    fn toggle_outline(&mut self, _: &ToggleOutline, _: &mut Window, cx: &mut Context<Self>) {
        self.settings.outline_folded = !self.settings.outline_folded;
        self.save_settings();
        cx.notify();
    }

    pub fn vim_enabled(&self) -> bool {
        self.settings.vim_mode
    }

    /// Turn Vim mode on (in Normal mode) or off, and remember it.
    fn toggle_vim(&mut self, _: &ToggleVim, window: &mut Window, cx: &mut Context<Self>) {
        self.close_vim_prompt(false, window, cx);
        self.settings.vim_mode = !self.settings.vim_mode;
        self.vim.reset();
        self.vim_editor = None;
        self.save_settings();
        self.sync_search_marks(None, cx);
        // `:set` options show while Vim mode is on, and come back with it.
        if *self.vim.options() != vim::Options::default() {
            self.apply_editor_options(window, cx);
        }
        cx.notify();
    }

    /// Vim mode applies: it is on, and the document is being edited.
    fn vim_active(&self) -> bool {
        self.settings.vim_mode && self.editing
    }

    /// A keystroke on its way to the window, seen first for Vim mode.
    /// Returns whether Vim took it; then nothing else sees it.
    fn on_vim_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // The command line: it takes the typing (an input method included);
        // Vim takes Enter, Escape, and Backspace on an empty line.
        if let Some(open) = &self.vim_prompt
            && open.input.focus_handle(cx).is_focused(window)
        {
            let empty = open.input.read(cx).value().is_empty();
            return match vim::Key::from_keystroke(keystroke) {
                Some(vim::Key::Enter) => {
                    self.close_vim_prompt(true, window, cx);
                    true
                }
                Some(vim::Key::Escape | vim::Key::Ctrl('[')) => {
                    self.close_vim_prompt(false, window, cx);
                    true
                }
                Some(vim::Key::Backspace) if empty => {
                    self.close_vim_prompt(false, window, cx);
                    true
                }
                _ => false,
            };
        }
        if !self.vim_active() || self.menu.is_some() {
            return false;
        }
        // A message stays on screen until the next key, whoever takes it.
        if self.vim.clear_message() {
            cx.notify();
        }
        let Some(key) = vim::Key::from_keystroke(keystroke) else {
            return false;
        };
        // Typing in Insert mode: straight to the editor, the text unread.
        if self.vim.passes(&key) {
            return false;
        }
        let editor = self.active_editor(cx);
        if !editor.focus_handle(cx).is_focused(window) {
            return false;
        }
        let id = editor.entity_id();
        if self.vim_editor != Some(id) {
            self.vim.retarget();
            self.vim_editor = Some(id);
        }
        let (text, cursor, selection) = editor.read(cx, |state| state.vim_snapshot());
        match self.vim.key(key, &text, cursor, selection) {
            vim::Outcome::Pass => false,
            vim::Outcome::Handled(ops) => {
                editor.apply_vim(&ops, window, cx);
                self.run_vim_commands(&editor, &ops, window, cx);
                self.sync_search_marks(None, cx);
                cx.notify();
                true
            }
        }
    }

    /// Vim's ops that are the window's, not the editor's: the command line,
    /// `:w`, `:q`.
    fn run_vim_commands(
        &mut self,
        editor: &ActiveEditor,
        ops: &[vim::Op],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for op in ops {
            match *op {
                vim::Op::Prompt(prompt) => self.open_vim_prompt(prompt, editor.clone(), window, cx),
                vim::Op::Write => self.vim_write(false, window, cx),
                vim::Op::Quit { force } => self.vim_quit(self.tab().id, force, window, cx),
                vim::Op::WriteQuit { if_modified } => {
                    if if_modified && !self.tab().is_dirty() {
                        self.vim_quit(self.tab().id, false, window, cx);
                    } else {
                        self.vim_write(true, window, cx);
                    }
                }
                vim::Op::Options => self.apply_editor_options(window, cx),
                _ => {}
            }
        }
    }

    /// The options the editors show: Vim's (`:set number`, `wrap`,
    /// `shiftwidth`) while Vim mode is on, smep's own look otherwise.
    fn editor_options(&self) -> vim::Options {
        if self.settings.vim_mode {
            self.vim.options().clone()
        } else {
            vim::Options::default()
        }
    }

    /// Show every tab's editor with [`Self::editor_options`].
    fn apply_editor_options(&self, window: &mut Window, cx: &mut Context<Self>) {
        let options = self.editor_options();
        for tab in &self.tabs {
            show_options(&tab.editor, &options, window, cx);
        }
    }

    /// `:w` (and `:wq`, `then_quit`): save the tab on screen, asking for a
    /// path if it has none, and say so on the status line.
    fn vim_write(&mut self, then_quit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.tab().id;
        let saving = self.save_task(id, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let saved = saving.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !saved {
                    this.vim.set_message("E: not written");
                } else if then_quit {
                    this.vim_quit(id, false, window, cx);
                } else if let Some(tab) = this.tab_by_id(id) {
                    let name = Document::display_name(tab.named_path().as_deref());
                    this.vim.set_message(format!("\"{name}\" written"));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `:q`: close tab `id`, refusing while it has unsaved changes unless
    /// `force` (`:q!`). The last tab closes the window, and smep with it.
    fn vim_quit(&mut self, id: TabId, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_by_id(id) else {
            return;
        };
        if !force && tab.is_dirty() {
            self.vim
                .set_message("E37: No write since last change (add ! to override)");
            cx.notify();
            return;
        }
        if self.tabs.len() == 1 {
            window.remove_window();
            return;
        }
        self.remove_tab(id, window, cx);
    }

    /// Open Vim's command line for `prompt`, focused, at the foot of the pane.
    fn open_vim_prompt(
        &mut self,
        prompt: vim::Prompt,
        editor: ActiveEditor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| InputState::new(window, cx));
        // A click elsewhere closes it, as Escape does.
        let blur = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                let current = this
                    .vim_prompt
                    .as_ref()
                    .is_some_and(|open| open.input == *input);
                // Another application coming to the front blurs it too; that
                // leaves it open, as the focus comes back to it.
                if matches!(event, InputEvent::Blur) && current && window.is_window_active() {
                    this.close_vim_prompt(false, window, cx);
                }
            },
        );
        // From Visual mode: `'<,'>`, the caret after it.
        let start = self.vim.prompt_text();
        input.update(cx, |state, cx| {
            if !start.is_empty() {
                state.set_value(start, window, cx);
            }
            state.focus(window, cx);
        });
        self.vim_prompt = Some(VimPrompt {
            prompt,
            input,
            editor,
            _blur: blur,
        });
        cx.notify();
    }

    /// Close Vim's command line: run what was typed (`submit`), or drop it.
    /// The focus goes back to the editor either way.
    fn close_vim_prompt(&mut self, submit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.vim_prompt.take() else {
            return;
        };
        let line = open.input.read(cx).value().to_string();
        open.editor.focus_handle(cx).focus(window, cx);
        if submit {
            let (text, cursor, _) = open.editor.read(cx, |state| state.vim_snapshot());
            if let vim::Outcome::Handled(ops) = self.vim.submit(&line, &text, cursor) {
                open.editor.apply_vim(&ops, window, cx);
                self.run_vim_commands(&open.editor, &ops, window, cx);
            }
        } else {
            self.vim.cancel();
        }
        self.sync_search_marks(None, cx);
        cx.notify();
    }

    fn toggle_fullscreen(
        &mut self,
        _: &ToggleFullscreen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.toggle_fullscreen();
        cx.notify();
    }

    /// Quit after the unsaved-changes prompts, if any.
    fn quit(&mut self, _: &Quit, window: &mut Window, cx: &mut Context<Self>) {
        let proceed = self.confirm_discard_all(window, cx);
        cx.spawn(async move |_, cx| {
            if proceed.await {
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    }

    /// The title bar: the seal and the File, Edit and View buttons (when
    /// the menu bar is shown) on the left, the document in the middle, the
    /// outline, Read / Write and the theme swatch on the right, then the
    /// window controls (drawn here on Windows, by `TitleBar` on Linux, by
    /// the system on macOS).
    fn render_title_bar(
        &self,
        palette: &theme::Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        let (fg, muted, accent) = (colors.foreground, colors.muted_foreground, colors.link);
        let fill = cx.theme().tokens.primary.background;
        let (hover, pressed) = (fg.opacity(0.07), fg.opacity(0.11));
        let open = self.open_kind();
        let bar = self.bar.clone();
        let tab = self.tab();

        let seal = div()
            .size(px(22.))
            .flex_shrink_0()
            .rounded(px(6.))
            .bg(fill)
            .flex()
            .items_center()
            .justify_center()
            .text_color(gpui_kit::white())
            .font_family(theme::BOOK_FONT)
            .text_size(px(14.))
            .font_weight(FontWeight::BOLD)
            .child("M");

        let menus = self.menu_bar_shown().then(|| {
            let buttons: Vec<_> = MenuKind::BAR
                .into_iter()
                .enumerate()
                .map(|(ix, kind)| {
                    let bar = bar.clone();
                    div()
                        .id(kind.label())
                        .debug_selector(move || format!("menu-{}", kind.label().to_lowercase()))
                        .h(px(30.))
                        .px(px(11.))
                        .flex()
                        .items_center()
                        .rounded(px(7.))
                        .text_size(px(13.5))
                        .hover(move |style| style.bg(hover))
                        .when(open == Some(kind), |this| this.bg(pressed))
                        .on_prepaint(move |bounds, _, _| {
                            let mut buttons = bar.buttons.get();
                            buttons[ix] = bounds;
                            bar.buttons.set(buttons);
                        })
                        // A press opens the menu (the title bar would start
                        // a window move with it otherwise).
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.toggle_bar_menu(kind, window, cx);
                            }),
                        )
                        .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                            if *hovered {
                                this.hover_bar_menu(kind, window, cx);
                            }
                        }))
                        .child(kind.label())
                })
                .collect();
            h_flex().gap(px(2.)).children(buttons)
        });

        let folder = tab.document_dir().and_then(|dir| {
            dir.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        });
        let title = h_flex()
            .id("title")
            .debug_selector(|| "title".into())
            .min_w_0()
            .gap(px(6.))
            .text_size(px(13.))
            .children(folder.map(|folder| {
                div()
                    .debug_selector(|| "title-folder".into())
                    .min_w_0()
                    // Short of room, the folder gives way well before the
                    // name (flex shrinking is weighted by this).
                    .flex_shrink(FOLDER_SHRINK)
                    .truncate()
                    .text_color(muted.opacity(0.75))
                    .child(format!("{folder} /"))
            }))
            .child(
                div()
                    .debug_selector(|| "title-name".into())
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(Document::display_name(tab.named_path().as_deref())),
            )
            .when(tab.is_dirty(), |this| {
                this.child(
                    div()
                        .debug_selector(|| "dirty-dot".into())
                        .size(px(7.))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(accent),
                )
            });

        let outline_on = self.outline_shown();
        let outline_button = div()
            .id("outline-toggle")
            .debug_selector(|| "outline-toggle".into())
            .w(px(32.))
            .h(px(30.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .when(outline_on, |this| this.bg(accent.opacity(0.12)))
            .when(!outline_on, |this| this.hover(move |style| style.bg(hover)))
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_outline(&ToggleOutline, window, cx);
            }))
            .child(
                menu::icon("panel-left")
                    .size(px(16.))
                    .text_color(if outline_on { accent } else { muted }),
            );

        // Read / Write: the one switch between them that needs no key.
        let mode = h_flex()
            .p(px(3.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(hover)
            .children(
                [(false, "book-open", "Read"), (true, "pen-line", "Write")].map(
                    |(write, icon, label)| {
                        let on = self.editing == write;
                        div()
                            .id(if write { "mode-write" } else { "mode-read" })
                            .debug_selector(move || {
                                if write { "mode-write" } else { "mode-read" }.into()
                            })
                            .h(px(24.))
                            .px(px(9.))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .rounded(px(6.))
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if on { fg } else { muted })
                            .when(on, |this| {
                                this.bg(colors.background).shadow(vec![
                                    BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(0.14))
                                        .blur_radius(px(2.)),
                                ])
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_editing(write, window, cx);
                            }))
                            .child(menu::icon(icon).size(px(14.)).text_color(if on {
                                fg
                            } else {
                                muted
                            }))
                            .child(label)
                    },
                ),
            );

        let swatch_area = bar.clone();
        let swatch = div()
            .id("theme-swatch")
            .debug_selector(|| "theme-swatch".into())
            .size(px(30.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .hover(move |style| style.bg(hover))
            .when(open == Some(MenuKind::Themes), |this| this.bg(pressed))
            .on_prepaint(move |bounds, _, _| swatch_area.swatch.set(bounds))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_theme_picker(window, cx);
                }),
            )
            .child(
                h_flex()
                    .size(px(18.))
                    .rounded_full()
                    .overflow_hidden()
                    .border_1()
                    .border_color(fg.opacity(0.28))
                    .child(div().w_1_2().h_full().bg(fill))
                    .child(div().w_1_2().h_full().bg(palette.background)),
            );

        let right = h_flex()
            .h_full()
            .gap(px(6.))
            // The title bar starts a window move on mouse down plus any
            // movement, and the move swallows the mouse up a click needs;
            // the press stays here.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(outline_button)
            .child(mode)
            .child(swatch)
            .when(!cfg!(target_os = "windows"), |this| this.pr(px(12.)));
        // Not inside `right`: Windows takes a press on a control as the
        // system's only if no element stops it.
        let controls = cfg!(target_os = "windows").then(|| {
            h_flex()
                .h_full()
                .child(div().w(px(1.)).h(px(20.)).mx(px(10.)).bg(colors.border))
                .child(self.render_window_controls(window, cx))
        });

        TitleBar::new()
            .h(TITLE_BAR)
            .bg(colors.title_bar)
            .when(self.tabs.len() >= 2, |this| this.border_b_0())
            // Windows' controls are drawn below at their full height;
            // Linux keeps the kit's, which follow the desktop's layout.
            .window_controls(!cfg!(target_os = "windows"))
            .child(
                h_flex()
                    .id("chrome")
                    .debug_selector(|| "title-bar".into())
                    // Laid over the kit's bar, which never shrinks below its
                    // content (`flex_shrink_0` in gpui-component's
                    // `title_bar.rs`): so wide it would push the buttons out
                    // of the window. Out of the flow, it adds no width, and
                    // the title gives way instead.
                    .absolute()
                    .inset_0()
                    .items_center()
                    .gap(px(8.))
                    .child(seal)
                    .children(menus)
                    .child(div().flex_1())
                    .child(title)
                    .child(div().flex_1())
                    .child(right)
                    .children(controls),
            )
            .into_any_element()
    }

    /// Minimise, maximise (restore) and close, the title bar's full height.
    /// Windows handles the presses through the areas they are marked as.
    fn render_window_controls(&self, window: &Window, cx: &App) -> AnyElement {
        let hover = cx.theme().foreground.opacity(0.07);
        let maximise = if window.is_maximized() {
            "window-restore"
        } else {
            "window-maximize"
        };
        h_flex()
            .h_full()
            .children(
                [
                    ("window-minimize", "window-minimize", WindowControlArea::Min),
                    ("window-maximize", maximise, WindowControlArea::Max),
                    ("window-close", "window-close", WindowControlArea::Close),
                ]
                .map(|(id, icon, area)| {
                    let close = id == "window-close";
                    div()
                        .id(id)
                        .debug_selector(move || id.to_string())
                        .w(WINDOW_CONTROL)
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        // The bar under it is a drag area, and the first
                        // area under the pointer wins: this one hides it.
                        .occlude()
                        .window_control_area(area)
                        .map(|this| {
                            if close {
                                this.hover(|style| {
                                    style.bg(rgb(0xc42b1c)).text_color(gpui_kit::white())
                                })
                            } else {
                                this.hover(move |style| style.bg(hover))
                            }
                        })
                        .child(menu::icon(icon).size(px(16.)))
                }),
            )
            .into_any_element()
    }

    /// The tabs, once there is more than one: cards on the title bar's
    /// colour, the one on screen in the window's with its accent along the
    /// top; a click shows one, its × closes it, + adds one.
    fn render_tab_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.tabs.len() < 2 {
            return None;
        }
        let colors = cx.theme().colors;
        let (fg, muted, border) = (colors.foreground, colors.muted_foreground, colors.border);
        let fill = cx.theme().tokens.primary.background;
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(ix, tab)| {
                let active = ix == self.active;
                let group = SharedString::from(format!("tab-{}", tab.id));
                let close = div()
                    .id(("close-tab", tab.id as usize))
                    .debug_selector(move || format!("close-tab-{ix}"))
                    .size(px(18.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .when(!active, |this| {
                        this.opacity(0.)
                            .group_hover(group.clone(), |style| style.opacity(1.))
                    })
                    .hover(move |style| style.bg(fg.opacity(0.08)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_tab(ix, window, cx);
                    }))
                    .child(menu::icon("x").size(px(13.)).text_color(muted));
                div()
                    .id(("tab", tab.id as usize))
                    .debug_selector(move || format!("tab-{ix}"))
                    .group(group)
                    .relative()
                    .h(px(33.))
                    .min_w(TAB_MIN)
                    .max_w(px(220.))
                    .pl(px(12.))
                    .pr(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded_t(px(8.))
                    .text_size(px(12.5))
                    .text_color(if active { fg } else { muted })
                    .map(|this| {
                        if active {
                            this.bg(colors.background)
                                .border_1()
                                .border_b_0()
                                .border_color(border)
                                .font_weight(FontWeight::MEDIUM)
                        } else {
                            this.hover(move |style| style.bg(fg.opacity(0.05)))
                        }
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.activate(ix, window, cx)))
                    .child(div().flex_1().min_w_0().truncate().child(tab.label()))
                    .child(close)
                    .when(active, |this| {
                        this.child(
                            div()
                                .debug_selector(|| "active-tab-edge".into())
                                .absolute()
                                .top_0()
                                .left(px(8.))
                                .right(px(8.))
                                .h(px(2.))
                                .bg(fill),
                        )
                    })
            })
            .collect();
        let plus = div()
            .id("new-tab")
            .debug_selector(|| "new-tab".into())
            .size(px(28.))
            .mb(px(2.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .hover(move |style| style.bg(fg.opacity(0.07)))
            .on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx)))
            .child(menu::icon("plus").size(px(15.)).text_color(muted));
        // The tabs shrink to `TAB_MIN`, then scroll sideways (the one shown
        // kept in view, see `show_active`); + stays at their end, outside.
        // The hairline under the row is drawn first, so the tab shown, in
        // the window's colour, covers it and opens onto the page.
        Some(
            h_flex()
                .relative()
                .h(px(38.))
                .flex_shrink_0()
                .px(px(8.))
                .items_end()
                .gap(px(2.))
                .bg(colors.title_bar)
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(1.))
                        .bg(border),
                )
                .child(
                    h_flex()
                        .id("tabs")
                        .debug_selector(|| "tab-strip".into())
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .items_end()
                        .gap(px(2.))
                        .overflow_x_scroll()
                        .track_scroll(&self.tab_scroll)
                        .children(tabs),
                )
                .child(plus)
                .into_any_element(),
        )
    }
    /// Re-parse tab `id`'s preview once typing pauses. Each call restarts
    /// the wait.
    fn schedule_preview_refresh(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(PREVIEW_DEBOUNCE).await;
            let Ok(Some(text)) = this.update(cx, |this, _| {
                let tab = this.tab_by_id(id)?;
                (tab.previewed != tab.source).then(|| tab.source.clone())
            }) else {
                return;
            };
            // The block table is a whole-document parse, as costly as the
            // preview's own (which the preview runs off the UI thread too).
            let (blocks, headings) = cx
                .background_spawn({
                    let text = text.clone();
                    async move { highlight::outline(&text) }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.show_preview(id, text, blocks, headings, cx)
            });
        });
        if let Some(tab) = self.tab_by_id_mut(id) {
            tab.preview_refresh = Some(task);
        }
    }

    /// Hand `text` to tab `id`'s preview, with `blocks` its block table and
    /// `headings` its outline.
    fn show_preview(
        &mut self,
        id: TabId,
        text: SharedString,
        blocks: Vec<usize>,
        headings: Vec<Heading>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tab_by_id_mut(id) else {
            return;
        };
        tab.previewed = text.clone();
        tab.blocks = blocks;
        tab.headings = headings;
        tab.preview
            .update(cx, |state, cx| state.set_text(&text, cx));
        tab.scroll_sync = None;
        cx.notify();
    }

    /// Point tab `id`'s preview and rendered view at its current source in
    /// `format`, right away. The block table follows a moment later; until
    /// then the scroll sync goes by proportion.
    fn set_preview(
        &mut self,
        id: TabId,
        format: PreviewFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tab_by_id_mut(id) else {
            return;
        };
        tab.preview_refresh = None;
        let text = tab.source.clone();
        if format != tab.format {
            tab.format = format;
            tab.preview = cx.new(|cx| preview_state(format, &text, cx));
            tab.rendered
                .clone()
                .update(cx, |rendered, cx| rendered.set_format(format, window, cx));
        }
        let headings = Vec::new();
        self.show_preview(id, text, Vec::new(), headings, cx);
        self.schedule_outline(id, window, cx);
    }

    /// Compute the block table and the outline for what tab `id`'s preview
    /// shows, off the UI thread, and adopt them if the preview still shows
    /// that text.
    fn schedule_outline(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.tab_by_id(id).map(|tab| tab.previewed.clone()) else {
            return;
        };
        let task = cx.spawn_in(window, async move |this, cx| {
            let (blocks, headings) = cx
                .background_spawn({
                    let text = text.clone();
                    async move { highlight::outline(&text) }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(tab) = this.tab_by_id_mut(id)
                    && tab.previewed == text
                {
                    tab.blocks = blocks;
                    tab.headings = headings;
                    tab.scroll_sync = None;
                    cx.notify();
                }
            });
        });
        if let Some(tab) = self.tab_by_id_mut(id) {
            tab.preview_refresh = Some(task);
        }
    }

    /// The preview item holding top-level block `block`: the block itself
    /// while the preview has one item per block, else by proportion of
    /// `line` in `lines` (mid-parse, or split differently).
    fn preview_item(
        tab: &DocumentTab,
        list: &ListState,
        block: usize,
        line: usize,
        lines: usize,
    ) -> Option<usize> {
        let count = list.item_count();
        if count == 0 {
            return None;
        }
        Some(if count == tab.blocks.len() {
            block.min(count - 1)
        } else {
            (count * line / lines.max(1)).min(count - 1)
        })
    }

    /// Scroll the preview to the block that holds the editor's top line.
    /// Editor scrolling drives the preview; the preview never drives the editor.
    fn sync_preview_scroll(&mut self, cx: &mut Context<Self>) {
        let ix = self.active;
        let Some(top) = top_visible_line(self.tabs[ix].editor.read(cx)) else {
            return;
        };
        let tab = &mut self.tabs[ix];
        if tab.scroll_sync == Some(top) {
            return;
        }
        tab.scroll_sync = Some(top);
        let tab = &self.tabs[ix];
        let list = tab.preview.read(cx).list_state().clone();
        // The last block starting at or above `top`.
        let block = tab
            .blocks
            .partition_point(|&start| start <= top)
            .saturating_sub(1);
        let lines = tab.editor.read(cx).text().lines_len();
        if let Some(item_ix) = Self::preview_item(tab, &list, block, top, lines) {
            list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
    }

    /// Bring heading `ix` of the outline to the top of whatever shows the
    /// document: the page being read, the editor (the split's preview
    /// follows it), or the rendered blocks.
    pub fn jump_to_heading(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.tab();
        let Some(heading) = tab.headings.get(ix).cloned() else {
            return;
        };
        match (self.editing, self.layout()) {
            (false, _) => {
                let list = tab.preview.read(cx).list_state().clone();
                let lines = tab.previewed.lines().count();
                if let Some(item_ix) =
                    Self::preview_item(tab, &list, heading.block, heading.line, lines)
                {
                    list.scroll_to(ListOffset {
                        item_ix,
                        offset_in_item: px(0.),
                    });
                }
                self.reading_focus.focus(window, cx);
            }
            (true, ViewMode::Rendered) => {
                tab.rendered.clone().update(cx, |rendered, cx| {
                    rendered.scroll_to_block(heading.block, window, cx)
                });
            }
            (true, _) => {
                let editor = tab.editor.clone();
                let line = heading
                    .line
                    .min(editor.read(cx).text().lines_len().saturating_sub(1));
                editor.update(cx, |state, cx| {
                    state.set_cursor_position(Position::new(line as u32, 0), window, cx);
                });
                // The cursor move scrolls the line into view, at whatever
                // edge it came from. Two frames on, the line is laid out
                // and the editor scrolls it up to the top.
                window.on_next_frame(move |window, _| {
                    window.on_next_frame(move |_, cx| {
                        editor.update(cx, |state, cx| {
                            let offset = state.text().line_start_offset(line);
                            let Some(bounds) = state.range_to_bounds(&(offset..offset)) else {
                                return;
                            };
                            let below = bounds.top() - state.input_bounds().top();
                            let scroll = state.scroll_offset();
                            state.set_scroll_offset(point(scroll.x, scroll.y - below), cx);
                        });
                    });
                });
            }
        }
        if self.settings.effects.jump_flash && !cx.reduce_motion() {
            self.flash = Some(Flash {
                id: self.next_mark(),
                tab: self.tab().id,
                heading: ix,
                started: cx.background_executor().now(),
            });
        }
        cx.notify();
    }

    /// The column of text while reading in `palette`, or `None` for the
    /// whole pane.
    fn reading_column(&self, palette: &theme::Palette, window: &Window) -> Option<Pixels> {
        palette.measure(self.settings.text_width, window.rem_size())
    }

    /// The paper either side of the text while reading: what centres the
    /// column in the pane (the window less the outline), never less than
    /// `theme::PAGE_MARGIN`.
    fn reading_margin(&self, palette: &theme::Palette, window: &Window) -> Pixels {
        let Some(column) = self.reading_column(palette, window) else {
            return theme::PAGE_MARGIN;
        };
        let outline = if self.outline_shown() {
            OUTLINE_WIDTH
        } else {
            OUTLINE_STRIP
        };
        let pane = window.viewport_size().width - outline;
        ((pane - column) / 2.).max(theme::PAGE_MARGIN)
    }

    pub fn text_width(&self) -> TextWidth {
        self.settings.text_width
    }

    fn text_narrow(&mut self, _: &TextNarrow, _: &mut Window, cx: &mut Context<Self>) {
        self.set_text_width(TextWidth::Narrow, cx);
    }

    fn text_medium(&mut self, _: &TextMedium, _: &mut Window, cx: &mut Context<Self>) {
        self.set_text_width(TextWidth::Medium, cx);
    }

    fn text_wide(&mut self, _: &TextWide, _: &mut Window, cx: &mut Context<Self>) {
        self.set_text_width(TextWidth::Wide, cx);
    }

    fn text_full(&mut self, _: &TextFull, _: &mut Window, cx: &mut Context<Self>) {
        self.set_text_width(TextWidth::Full, cx);
    }

    /// Run the text this wide while reading; remembered.
    pub fn set_text_width(&mut self, width: TextWidth, cx: &mut Context<Self>) {
        if self.settings.text_width != width {
            self.settings.text_width = width;
            self.save_settings();
            cx.notify();
        }
    }
    /// The heading the document is at: the last one at or above the top of
    /// what shows it.
    fn current_heading(&self, cx: &App) -> Option<usize> {
        let tab = self.tab();
        if tab.headings.is_empty() {
            return None;
        }
        let at_or_above = |above: &dyn Fn(&Heading) -> bool| tab.headings.iter().rposition(above);
        match self.layout() {
            ViewMode::Source => {
                let top = top_visible_line(tab.editor.read(cx))?;
                at_or_above(&|heading| heading.line <= top)
            }
            ViewMode::Rendered if self.editing => {
                let top = tab.rendered.read(cx).top_block();
                at_or_above(&|heading| heading.block <= top)
            }
            _ => {
                let list = tab.preview.read(cx).list_state();
                if list.item_count() != tab.blocks.len() {
                    return None;
                }
                let top = list.logical_scroll_top().item_ix;
                at_or_above(&|heading| heading.block <= top)
            }
        }
    }

    /// The outline's lines for the tab on screen: its headings down to the
    /// chosen depth, less those in a folded section.
    pub fn outline_rows(&self) -> Vec<outline::Row> {
        let tab = self.tab();
        outline::rows(&tab.headings, &tab.folded, self.outline_depth())
    }

    /// The depth the outline lists to, 1 to 6, whatever a hand-edited
    /// settings file says.
    pub fn outline_depth(&self) -> u8 {
        self.settings.outline_depth.clamp(1, outline::ALL_LEVELS)
    }

    /// Fold or unfold the section of heading `ix` in the outline of the tab
    /// on screen (the document is untouched).
    pub fn toggle_section(&mut self, ix: usize, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.active];
        let Some(key) = outline::keys(&tab.headings).into_iter().nth(ix) else {
            return;
        };
        if !tab.folded.remove(&key) {
            tab.folded.insert(key);
        }
        cx.notify();
    }

    /// List headings down to level `depth` in the outline (6 lists all).
    pub fn set_outline_depth(&mut self, depth: u8, cx: &mut Context<Self>) {
        self.settings.outline_depth = depth.clamp(1, outline::ALL_LEVELS);
        self.save_settings();
        cx.notify();
    }

    /// The outline: the document's headings, indented by level, the one the
    /// document is at marked (or the folded section holding it). A click
    /// goes there; the triangle before a section folds what it holds.
    /// The outline's rows and the one marked (the section being read, or
    /// the row its folded section shows under): worked out once a frame
    /// for the outline and its marker.
    fn outline_marks(&self, cx: &App) -> (Vec<outline::Row>, Option<usize>) {
        let rows = self.outline_rows();
        let marked = self
            .current_heading(cx)
            .and_then(|ix| outline::shown_for(&self.tab().headings, &rows, ix));
        (rows, marked)
    }

    fn render_outline(
        &self,
        rows: Vec<outline::Row>,
        marked: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (foreground, muted, accent, hover, border, background) = (
            theme.foreground,
            theme.muted_foreground,
            theme.link,
            theme.muted,
            theme.border,
            theme.title_bar,
        );
        let headings = &self.tab().headings;
        let follow = self.settings.effects.outline_follow;
        let marked_row = self.marked_row.clone();
        let this = cx.weak_entity();
        let entries = rows.iter().map(|row| {
            let ix = row.ix;
            let heading = &headings[ix];
            // The triangle's column, empty for a section with nothing to
            // fold, so the titles of one level line up.
            let triangle = div()
                .id(("fold-section", ix))
                .debug_selector(|| format!("fold-section-{ix}"))
                .w(px(14.))
                .h(px(14.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .when(row.foldable, |this| {
                    this.cursor_pointer()
                        .hover(move |style| style.bg(hover))
                        .child(
                            menu::icon(if row.folded {
                                "chevron-right"
                            } else {
                                "chevron-down"
                            })
                            .size(px(12.))
                            .text_color(muted),
                        )
                        // Folding is not going there: the click stops here.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_section(ix, cx);
                        }))
                });
            h_flex()
                .id(("heading", ix))
                .mx(px(6.))
                .h(px(30.))
                .flex_shrink_0()
                .gap(px(4.))
                .rounded(px(7.))
                .pl(px(4. + 12. * f32::from(heading.level.saturating_sub(1))))
                .pr(px(10.))
                .text_size(px(13.))
                .cursor_pointer()
                // The marker (when it follows) lights the row; else a wash.
                .when(marked == Some(ix), |this| {
                    this.font_weight(FontWeight::MEDIUM)
                })
                .when(marked == Some(ix) && !follow, |this| {
                    this.bg(accent.opacity(0.1))
                })
                .text_color(if marked == Some(ix) {
                    accent
                } else if heading.level <= 2 {
                    foreground
                } else {
                    muted
                })
                .hover(move |style| style.bg(hover))
                .child(triangle)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(SharedString::from(heading.title.clone())),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.jump_to_heading(ix, window, cx);
                }))
                // The marker slides over the marked row: it is drawn where
                // the row was laid out, and a row laid out anew redraws it.
                .when(marked == Some(ix), |row| {
                    let (marked_row, this) = (marked_row.clone(), this.clone());
                    row.on_prepaint(move |bounds, window, _| {
                        if marked_row.get() != Some((ix, bounds)) {
                            marked_row.set(Some((ix, bounds)));
                            window.on_next_frame(move |_, cx| {
                                let _ = this.update(cx, |_, cx| cx.notify());
                            });
                        }
                    })
                })
        });
        // The depth: how deep the outline lists, one level to all.
        let depth = self.outline_depth();
        let on_page = theme.background;
        let depths = h_flex()
            .p(px(2.))
            .gap(px(1.))
            .rounded(px(7.))
            .bg(hover)
            .children(
                [("1", 1), ("2", 2), ("3", 3), ("All", outline::ALL_LEVELS)].map(
                    |(label, level)| {
                        div()
                            .id(("outline-depth", usize::from(level)))
                            .debug_selector(|| format!("outline-depth-{level}"))
                            .h(px(20.))
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .rounded(px(5.))
                            .text_size(px(11.5))
                            .cursor_pointer()
                            .when(depth == level, |this| {
                                this.text_color(foreground)
                                    .bg(on_page)
                                    .font_weight(FontWeight::MEDIUM)
                            })
                            .when(depth != level, |this| {
                                this.hover(move |style| style.text_color(foreground))
                            })
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_outline_depth(level, cx);
                            }))
                    },
                ),
            );
        // Its head: the name, the depth, and the fold that puts it away.
        let head = h_flex()
            .w_full()
            .h(px(42.))
            .flex_shrink_0()
            .pl(px(16.))
            .pr(px(8.))
            .justify_between()
            .text_color(muted)
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Outline"),
            )
            .child(
                h_flex().gap(px(4.)).child(depths).child(
                    div()
                        .id("fold-outline")
                        .size(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover))
                        .child(menu::icon("chevron-left").size(px(14.)).text_color(muted))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_outline(&ToggleOutline, window, cx);
                        })),
                ),
            );
        v_flex()
            .id("outline")
            .w(OUTLINE_WIDTH)
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .pb_3()
            .bg(background)
            .border_r_1()
            .border_color(border)
            .child(head)
            .when(headings.is_empty(), |this| {
                this.child(
                    div()
                        .px_4()
                        .text_sm()
                        .text_color(muted)
                        .child("No headings yet."),
                )
            })
            .children(entries)
            .into_any_element()
    }

    /// The outline folded away: a strip along the edge, a click unfolds it.
    fn render_outline_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, hover, border, background) = (
            theme.muted_foreground,
            theme.muted,
            theme.border,
            theme.title_bar,
        );
        div()
            .id("unfold-outline")
            .w(OUTLINE_STRIP)
            .flex_shrink_0()
            .h_full()
            .pt(px(14.))
            .flex()
            .justify_center()
            .bg(background)
            .border_r_1()
            .border_color(border)
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child(menu::icon("chevron-right").size(px(13.)).text_color(muted))
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_outline(&ToggleOutline, window, cx);
            }))
            .into_any_element()
    }
    /// The window title for a document: `● name — smep` while dirty.
    pub fn title_for(path: Option<&Path>, dirty: bool) -> String {
        let marker = if dirty { "● " } else { "" };
        format!("{marker}{} — smep", Document::display_name(path))
    }

    /// Whether any open document has unsaved changes.
    pub fn is_dirty(&self) -> bool {
        self.tabs.iter().any(DocumentTab::is_dirty)
    }

    fn refresh_title(&self, window: &mut Window) {
        let tab = self.tab();
        window.set_window_title(&Self::title_for(
            tab.named_path().as_deref(),
            tab.is_dirty(),
        ));
    }

    /// Replace the active tab's buffer with `document`, as after Open or
    /// Import into a blank tab.
    fn load(&mut self, document: Document, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.active;
        let tab = &mut self.tabs[ix];
        let id = tab.id;
        tab.path = document.path;
        tab.origin = document.origin;
        tab.folded.clear();
        tab.source = document.text.clone().into();
        tab.saved = if tab.origin.is_some() {
            SharedString::default()
        } else {
            tab.source.clone()
        };
        // `set_value` emits no change event, so `source` is set by hand above
        // and the rendered view is told that its block is gone. It drops the
        // search highlight too: the next sync finds the new text's matches.
        tab.marked = None;
        let (rendered, editor) = (tab.rendered.clone(), tab.editor.clone());
        rendered.update(cx, |rendered, cx| rendered.deactivate(window, cx));
        editor.update(cx, |state, cx| state.set_value(document.text, window, cx));
        self.set_preview(id, document.format, window, cx);
        self.refresh_title(window);
    }

    /// Show `document`: in the active tab when that is blank, else in a new
    /// tab.
    fn place(&mut self, document: Document, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab().is_pristine() {
            self.load(document, window, cx);
            self.show_active(window, cx);
        } else {
            let ix = self.push_tab(document, window, cx);
            self.activate(ix, window, cx);
        }
    }

    /// Write tab `id`'s buffer to `path` and adopt it as the document's path.
    fn write_to(
        &mut self,
        id: TabId,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.tab_by_id(id) else {
            return false;
        };
        let text = tab.editor.read(cx).value();
        match io::write(&path, &text) {
            Ok(()) => {
                let tab = self.tab_by_id_mut(id).expect("looked up above");
                tab.saved = text.clone();
                tab.source = text;
                let format = PreviewFormat::for_path(&path);
                let changed = format != tab.format;
                tab.path = Some(path);
                if changed {
                    self.set_preview(id, format, window, cx);
                }
                self.refresh_title(window);
                cx.notify();
                true
            }
            Err(err) => {
                self.report(
                    &format!("Could not save {}", path.display()),
                    &err.to_string(),
                    window,
                    cx,
                );
                false
            }
        }
    }

    fn report(&self, what: &str, detail: &str, window: &mut Window, cx: &mut Context<Self>) {
        let answered = window.prompt(PromptLevel::Critical, what, Some(detail), &["OK"], cx);
        cx.spawn(async move |_, _| {
            let _ = answered.await;
        })
        .detach();
    }

    /// Save tab `id` to its path, or ask for one. Resolves to whether it
    /// saved.
    fn save_task(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        match self.tab_by_id(id).map(|tab| tab.path.clone()) {
            Some(Some(path)) => Task::ready(self.write_to(id, path, window, cx)),
            Some(None) => self.save_as_task(id, window, cx),
            None => Task::ready(false),
        }
    }

    /// Ask for a path, then save tab `id` there. Resolves to whether it
    /// saved.
    fn save_as_task(
        &mut self,
        id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let Some(tab) = self.tab_by_id(id) else {
            return Task::ready(false);
        };
        let named = tab.named_path();
        let directory = named
            .as_deref()
            .and_then(Path::parent)
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        let suggested = named
            .as_deref()
            .map(|path| Document::display_name(Some(path)))
            .unwrap_or_else(|| "untitled.md".to_string());
        let chosen = cx.prompt_for_new_path(&directory, Some(&suggested));

        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return false;
            };
            this.update_in(cx, |this, window, cx| {
                // One tab per file: two would overwrite each other.
                if this.tabs.iter().any(|tab| tab.id != id && tab.holds(&path)) {
                    this.report(
                        &format!("{} is open in another tab", path.display()),
                        "Close that tab first, or save under another name.",
                        window,
                        cx,
                    );
                    return false;
                }
                this.write_to(id, path, window, cx)
            })
            .unwrap_or(false)
        })
    }

    /// Ask before discarding the active tab's unsaved changes. Resolves to
    /// whether to proceed.
    fn confirm_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let tab = self.tab();
        if !tab.is_dirty() {
            return Task::ready(true);
        }
        let id = tab.id;
        let detail = format!(
            "{} has unsaved changes.",
            Document::display_name(tab.named_path().as_deref())
        );
        let answer = window.prompt(
            PromptLevel::Warning,
            "Save changes?",
            Some(&detail),
            &["Save", "Don't Save", "Cancel"],
            cx,
        );

        cx.spawn_in(window, async move |this, cx| match answer.await {
            Ok(0) => match this.update_in(cx, |this, window, cx| this.save_task(id, window, cx)) {
                Ok(saved) => saved.await,
                Err(_) => false,
            },
            Ok(1) => true,
            _ => false,
        })
    }

    /// Ask about every tab with unsaved changes, one after the other, each
    /// shown while it is asked about. Resolves to whether to proceed: false
    /// as soon as one is cancelled (or fails to save).
    fn confirm_discard_all(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let dirty: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|tab| tab.is_dirty())
            .map(|tab| tab.id)
            .collect();
        cx.spawn_in(window, async move |this, cx| {
            for id in dirty {
                let Ok(proceed) = this.update_in(cx, |this, window, cx| match this.tab_index(id) {
                    Some(ix) => {
                        this.activate(ix, window, cx);
                        this.confirm_discard(window, cx)
                    }
                    None => Task::ready(true),
                }) else {
                    return false;
                };
                if !proceed.await {
                    return false;
                }
            }
            true
        })
    }

    fn open(&mut self, _: &Open, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                for path in paths {
                    this.load_path(path, window, cx);
                }
            });
        })
        .detach();
    }

    /// Open the files at `paths`, each in a tab (a blank tab is used up
    /// first, a file already open is shown); none opens an empty tab. This
    /// is what a double-click in the file manager, and `smep FILE` while
    /// smep runs, end up in.
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if paths.is_empty() {
            if !self.tab().is_pristine() {
                self.new_tab(window, cx);
            }
        } else {
            for path in paths {
                self.load_path(path, window, cx);
            }
        }
        window.activate_window();
    }

    /// Show `path`: its tab if it is open, else read into a tab (a file
    /// that does not exist yet is a new document that saves there). A PDF,
    /// Word or text file is converted into a new Markdown document instead.
    fn load_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.tabs.iter().position(|tab| tab.holds(&path)) {
            self.activate(ix, window, cx);
            return;
        }
        if let Some(format) = convert::Format::for_import(&path) {
            self.import_path(path, format, window, cx);
            return;
        }
        match Document::open(path.clone()) {
            Ok(document) => self.place(document, window, cx),
            Err(err) => self.report(
                &format!("Could not open {}", path.display()),
                &err.to_string(),
                window,
                cx,
            ),
        }
    }

    /// Convert `path` off the UI thread (a PDF can take a while), then
    /// show the Markdown as a new, unsaved document.
    fn import_path(
        &mut self,
        path: PathBuf,
        format: convert::Format,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let converted = cx
                .background_spawn({
                    let path = path.clone();
                    async move { Document::import(path, format) }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match converted {
                Ok(document) => this.place(document, window, cx),
                Err(err) => this.report(
                    &format!("Could not import {}", path.display()),
                    &format!("{err:#}"),
                    window,
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Pick a file to convert to Markdown: PDF, Word, HTML or text.
    fn import(&mut self, _: &Import, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                match convert::Format::for_explicit_import(&path) {
                    Some(format) => this.import_path(path, format, window, cx),
                    None => this.report(
                        &format!("Cannot import {}", path.display()),
                        "smep converts PDF (.pdf), Word (.docx), HTML (.html) and text (.txt) files.",
                        window,
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    /// Ask where to put an export of the document with `extension`: next to
    /// it, named after it. Resolves to the chosen path.
    fn ask_export_path(&self, extension: &str, cx: &mut Context<Self>) -> Task<Option<PathBuf>> {
        let named = self.tab().named_path();
        let directory = named
            .as_deref()
            .and_then(Path::parent)
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        let stem = named
            .as_deref()
            .and_then(Path::file_stem)
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".to_string());
        let chosen = cx.prompt_for_new_path(&directory, Some(&format!("{stem}.{extension}")));
        cx.background_spawn(async move {
            match chosen.await {
                Ok(Ok(Some(path))) => Some(path),
                _ => None,
            }
        })
    }

    /// Typeset the document as a PDF (off the UI thread; Typst takes a
    /// moment) and write it where the user asks.
    fn export_pdf(&mut self, _: &ExportPdf, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self.ask_export_path("pdf", cx);
        let text = self.tab().editor.read(cx).value();
        let base = self.tab().document_dir();
        // Print is ink on paper: the light theme of the preview's family,
        // unless the user wrote a preamble of their own.
        let preamble = export::user_preamble(self.settings.dir())
            .unwrap_or_else(|| export::preamble(&self.preview_theme().print_palette()));
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = chosen.await else {
                return;
            };
            let written = cx
                .background_spawn({
                    let path = path.clone();
                    async move {
                        let pdf = export::to_pdf(&text, base.as_deref(), &preamble)?;
                        std::fs::write(&path, pdf)?;
                        anyhow::Ok(())
                    }
                })
                .await;
            if let Err(err) = written {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.report(
                        &format!("Could not export {}", path.display()),
                        &format!("{err:#}"),
                        window,
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    /// The document as a standalone HTML page, written where the user asks.
    fn export_html(&mut self, _: &ExportHtml, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self.ask_export_path("html", cx);
        let text = self.tab().editor.read(cx).value();
        let title = export::first_heading(&text)
            .unwrap_or_else(|| Document::display_name(self.tab().named_path().as_deref()));
        // The page wears the preview's theme, dark or light, unless the
        // user wrote a stylesheet of their own.
        let stylesheet = export::user_stylesheet(self.settings.dir())
            .unwrap_or_else(|| export::stylesheet(&self.preview_theme().resolve(cx.theme())));
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = chosen.await else {
                return;
            };
            if let Err(err) = std::fs::write(&path, export::to_html(&text, &title, &stylesheet)) {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.report(
                        &format!("Could not export {}", path.display()),
                        &err.to_string(),
                        window,
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    /// Become the system's program for Markdown files, as far as it allows,
    /// and say what happened (or what is left to do).
    fn make_default(&mut self, _: &MakeDefault, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_spawn(async { defaults::make_default() })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match outcome {
                Ok(outcome) => {
                    let title = if outcome.done {
                        "smep is the default for Markdown"
                    } else {
                        "One step left"
                    };
                    let answered = window.prompt(
                        PromptLevel::Info,
                        title,
                        Some(&outcome.message),
                        &["OK"],
                        cx,
                    );
                    cx.spawn(async move |_, _| {
                        let _ = answered.await;
                    })
                    .detach();
                }
                Err(err) => this.report(
                    "Could not make smep the default for Markdown",
                    &format!("{err:#}"),
                    window,
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Files dropped on the window: each opens in a tab (a PDF, Word or text
    /// file is converted).
    fn on_drop(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        for path in paths.paths() {
            self.load_path(path.clone(), window, cx);
        }
    }

    fn save(&mut self, _: &Save, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.tab().id;
        self.save_task(id, window, cx).detach();
    }

    fn save_as(&mut self, _: &SaveAs, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.tab().id;
        self.save_as_task(id, window, cx).detach();
    }

    /// A lone `/` on the cursor's line, with the cursor after it.
    fn slash_typed(state: &EditorState) -> bool {
        insert::cursor_line_trimmed(state) == "/"
            && state.cursor() == insert::cursor_line_range(state).end
    }

    /// The editor the user is typing in: the active block in the rendered
    /// view, otherwise the source editor.
    fn active_editor(&self, cx: &App) -> ActiveEditor {
        if self.layout() == ViewMode::Rendered
            && let Some(editor) = self.tab().rendered.read(cx).active_editor()
        {
            return ActiveEditor::Block(editor);
        }
        ActiveEditor::Source(self.tab().editor.clone())
    }

    /// Window-space bounds of the cursor's line, once the editor has laid out.
    fn cursor_line_bounds(&self, cx: &App) -> Option<Bounds<Pixels>> {
        self.active_editor(cx).cursor_line_bounds(cx)
    }

    /// Where a menu's actions are dispatched from, and where focus returns
    /// when it closes: the editor being typed in, or the rendered view while
    /// no block is being edited (the source editor is not on screen then,
    /// and an action sent through its focus handle would go nowhere).
    fn menu_focus(&self, cx: &App) -> FocusHandle {
        if !self.editing {
            return self.reading_focus.clone();
        }
        match self.active_editor(cx) {
            ActiveEditor::Source(_) if self.layout() == ViewMode::Rendered => {
                self.tab().rendered.read(cx).focus_handle().clone()
            }
            editor => editor.focus_handle(cx),
        }
    }
    /// The focus a menu sends its actions from, asked when it needs it.
    fn menu_target(cx: &Context<Self>) -> menu::Target {
        let this = cx.weak_entity();
        Rc::new(move |cx| this.upgrade().map(|smep| smep.read(cx).menu_focus(cx)))
    }

    /// Open a menu of `kind`, its `corner` at `position`, replacing any menu
    /// open. Opened from the keyboard, its first entry is selected.
    #[allow(clippy::too_many_arguments)]
    fn open_menu(
        &mut self,
        kind: MenuKind,
        position: Point<Pixels>,
        corner: Anchor,
        build: menu::Build,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A press on a bar button is outside the menu, which dismisses
        // itself; the button, reached after, still finds it open and closes
        // or replaces it. The dismissal arrives later and is dropped then,
        // as it is not from the menu open.
        let target = Self::menu_target(cx);
        let menu = cx.new(|cx| {
            let mut menu = Menu::new(build, target, cx);
            if keyboard {
                menu.select_first(cx);
            }
            menu
        });
        let dismissed = cx.subscribe_in(&menu, window, |this, menu, _: &DismissEvent, _, cx| {
            if this.menu.as_ref().is_some_and(|open| open.menu == *menu) {
                this.menu = None;
                cx.notify();
            }
        });
        let stepped = cx.subscribe_in(&menu, window, |this, _, step: &Step, window, cx| {
            this.step_menu(step.0, window, cx);
        });
        self.menu = Some(OpenMenu {
            kind,
            menu,
            position,
            corner,
            _events: [dismissed, stepped],
        });
        cx.notify();
    }

    /// Close the open menu from outside it, the focus back where it was.
    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            self.menu_focus(cx).focus(window, cx);
            cx.notify();
        }
    }

    fn open_kind(&self) -> Option<MenuKind> {
        self.menu.as_ref().map(|open| open.kind)
    }

    /// Open the title bar's menu `kind` under its button.
    fn open_bar_menu(
        &mut self,
        kind: MenuKind,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = MenuKind::BAR.iter().position(|bar| *bar == kind) else {
            return;
        };
        let button = self.bar.buttons.get()[ix];
        let this = cx.weak_entity();
        let build = match kind {
            MenuKind::File => smep_menu(this, |_, _| file_blocks()),
            MenuKind::Edit => smep_menu(this, edit_blocks),
            _ => smep_menu(this, view_blocks),
        };
        // Just under the bar, which is the window's top.
        let position = point(button.left(), TITLE_BAR);
        self.open_menu(kind, position, Anchor::TopLeft, build, keyboard, window, cx);
    }

    /// A press on a title bar menu's button: open its menu, or close it.
    fn toggle_bar_menu(&mut self, kind: MenuKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_kind() == Some(kind) {
            self.close_menu(window, cx);
        } else {
            self.open_bar_menu(kind, false, window, cx);
        }
    }

    /// The pointer on a title bar menu's button while another's is open:
    /// that one opens instead.
    fn hover_bar_menu(&mut self, kind: MenuKind, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.open_kind();
        if open != Some(kind) && open.is_some_and(|open| MenuKind::BAR.contains(&open)) {
            self.open_bar_menu(kind, false, window, cx);
        }
    }

    /// Left or Right past a title bar menu's ends: the menu beside it, while
    /// the bar shows (Menu Bar can be turned off from View).
    fn step_menu(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.menu_bar_shown() {
            return;
        }
        let Some(ix) = self
            .open_kind()
            .and_then(|open| MenuKind::BAR.iter().position(|bar| *bar == open))
        else {
            return;
        };
        let next = (ix as isize + step).rem_euclid(MenuKind::BAR.len() as isize) as usize;
        self.open_bar_menu(MenuKind::BAR[next], true, window, cx);
    }

    /// The title bar's swatch: the theme picker under it, or closed.
    fn toggle_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_kind() == Some(MenuKind::Themes) {
            self.close_menu(window, cx);
            return;
        }
        let swatch = self.bar.swatch.get();
        let position = point(swatch.right(), TITLE_BAR);
        let build = smep_menu(cx.weak_entity(), picker_blocks);
        self.open_menu(
            MenuKind::Themes,
            position,
            Anchor::TopRight,
            build,
            false,
            window,
            cx,
        );
    }

    /// Open the block menu under the cursor's line.
    pub fn open_insert_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            return;
        }
        let Some(bounds) = self.cursor_line_bounds(cx) else {
            return;
        };
        let editor = self.active_editor(cx);
        let build: menu::Build = Rc::new(move |_, _| insert_blocks(&editor));
        let position = bounds.bottom_left();
        self.open_menu(
            MenuKind::Popup,
            position,
            Anchor::TopLeft,
            build,
            false,
            window,
            cx,
        );
    }

    /// The editor's right-click menu: clipboard, then the blocks. The editor
    /// has already moved the cursor to the click, so blocks land there.
    pub fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = self.active_editor(cx);
        let build: menu::Build = Rc::new(move |_, _| {
            let row = |icon, label, action: Box<dyn Action>| {
                Block::Row(Entry::action(icon, label, action))
            };
            let mut blocks = vec![
                row("scissors", "Cut", Box::new(Cut)),
                row("copy", "Copy", Box::new(Copy)),
                row("clipboard-paste", "Paste", Box::new(Paste)),
                Block::Separator,
            ];
            blocks.extend(insert_blocks(&editor));
            blocks
        });
        self.open_menu(
            MenuKind::Popup,
            position,
            Anchor::TopLeft,
            build,
            false,
            window,
            cx,
        );
    }

    /// The page's right-click menu: the theme picker.
    pub fn open_theme_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let build = smep_menu(cx.weak_entity(), picker_blocks);
        self.open_menu(
            MenuKind::Popup,
            position,
            Anchor::TopLeft,
            build,
            false,
            window,
            cx,
        );
    }
    /// A click in the editor below its last line: the Feishu gesture for
    /// "add something at the end". The editor handles the click first (it
    /// moves the cursor); the menu opens on the deferred pass, at the end.
    fn on_editor_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left || !self.is_below_text(event.position, cx) {
            return;
        }
        let this = cx.entity();
        window.defer(cx, move |window, cx| {
            this.update(cx, |this, cx| {
                this.tab().editor.clone().update(cx, |state, cx| {
                    let end = state.text().len();
                    state.set_selected_range(end..end, cx);
                });
                this.open_insert_menu(window, cx);
            });
        });
    }

    /// Whether `position` is inside the editor but under its last line.
    /// The last line answers `None` while it is scrolled out of view, and
    /// then nothing is "below the text".
    fn is_below_text(&self, position: Point<Pixels>, cx: &App) -> bool {
        let state = self.tab().editor.read(cx);
        if !state.input_bounds().contains(&position) {
            return false;
        }
        let len = state.text().len();
        match state.range_to_bounds(&(len..len)) {
            Some(last) => position.y > last.bottom(),
            None => false,
        }
    }

    /// The "+" beside an empty line while the editor has focus.
    fn render_plus(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.menu.is_some() {
            return None;
        }
        let editor = self.active_editor(cx);
        if !editor.focus_handle(cx).is_focused(window) || !editor.cursor_line_is_blank(cx) {
            return None;
        }
        let bounds = editor.cursor_line_bounds(cx)?;

        let size = px(18.);
        let origin = point(
            bounds.left() - px(24.),
            bounds.top() + (bounds.size.height - size) / 2.,
        );
        let border = cx.theme().border;
        let color = cx.theme().muted_foreground;
        let hover = cx.theme().muted;

        let plus = div()
            .id("insert-plus")
            .size(size)
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(border)
            .text_color(color)
            .text_sm()
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child("+")
            .on_click(cx.listener(|this, _, window, cx| this.open_insert_menu(window, cx)));

        Some(
            deferred(anchored().position(origin).child(plus))
                .with_priority(1)
                .into_any_element(),
        )
    }

    /// Vim's block cursor over the character at the cursor, in Normal mode.
    /// The editor's own caret stays; the block shows the character a
    /// command starts from.
    fn render_vim_cursor(&self, window: &Window, cx: &App) -> Option<AnyElement> {
        if !self.vim_active() || self.vim.mode() != vim::Mode::Normal || self.menu.is_some() {
            return None;
        }
        let editor = self.active_editor(cx);
        if !editor.focus_handle(cx).is_focused(window) {
            return None;
        }
        let bounds = editor.read(cx, |state| state.cursor_char_bounds())?;
        let block = div()
            .debug_selector(|| "vim-cursor".into())
            .w(bounds.size.width)
            .h(bounds.size.height)
            .bg(cx.theme().caret.opacity(0.35));
        Some(
            deferred(anchored().position(bounds.origin).child(block))
                .with_priority(1)
                .into_any_element(),
        )
    }

    /// The accents of the window's own colours (the cursor, the outline
    /// and the bars are the application theme's, not the page's): the
    /// theme's second accent and glow where the theme dresses the window.
    fn chrome_palette(&self, palette: &theme::Palette, cx: &App) -> theme::Palette {
        let own = self.preview_theme().chrome().is_some();
        theme::Palette {
            link: cx.theme().link,
            accent2: palette.accent2.filter(|_| own),
            glow: palette.glow && own,
            ..*palette
        }
    }

    /// The effects drawn over the window: the cursor's glow and line, the
    /// ink, a heading's flash and §, the outline's marker. Asks for the next
    /// frame while a mark is on its way.
    fn render_effects(
        &mut self,
        palette: &theme::Palette,
        marked: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let effects = self.settings.effects;
        let (now, still) = (cx.background_executor().now(), cx.reduce_motion());
        let chrome = self.chrome_palette(palette, cx);
        let caret_colour = cx.theme().caret;
        let mut out = Vec::new();
        let mut moving = false;

        // The cursor: its line lit, a glow on it, both gliding after it.
        let editor = self.active_editor(cx);
        let caret = (self.editing
            && self.menu.is_none()
            && (effects.caret_glow || effects.line_glide)
            && editor.focus_handle(cx).is_focused(window))
        .then(|| editor.read(cx, |state| state.caret()))
        .flatten();
        match caret {
            Some(caret) => {
                let key = (editor.entity_id().as_u64(), caret.offset);
                if effects.line_glide {
                    let band = Bounds::new(
                        point(caret.field.left(), caret.bounds.top()),
                        size(caret.field.size.width, caret.bounds.size.height),
                    );
                    let glide = motion::glide(
                        &mut self.line_glide,
                        key,
                        band,
                        motion::LINE_GLIDE,
                        still,
                        now,
                    );
                    moving |= glide.moving(now);
                    out.push(motion::line_band(glide.at(now), chrome.link));
                }
                if effects.caret_glow {
                    let glide = motion::glide(
                        &mut self.caret_glide,
                        key,
                        caret.bounds,
                        motion::CARET_GLIDE,
                        still,
                        now,
                    );
                    moving |= glide.moving(now);
                    out.push(motion::caret_glow(glide.at(now), caret_colour, chrome.glow));
                }
            }
            // Off screen or unfocused: the next one starts where it shows.
            None => {
                self.caret_glide = None;
                self.line_glide = None;
            }
        }

        // The ink still spreading.
        self.ink
            .retain(|drop| now.saturating_duration_since(drop.started) < motion::INK);
        out.extend(
            self.ink
                .iter()
                .map(|drop| motion::ink_drop(drop, caret_colour)),
        );

        // A heading jumped to, lit wherever it shows.
        let flash = self.flash.filter(|flash| {
            flash.tab == self.tab().id
                && now.saturating_duration_since(flash.started) < motion::FLASH
        });
        self.flash = flash;
        if let Some(flash) = flash {
            for bounds in self.heading_bounds(flash.heading, cx) {
                out.push(motion::flash(bounds, chrome.link, flash.id));
            }
        }

        // The § beside the heading under the pointer (never set while the
        // effect is off: `on_page_mouse_move`, `set_effect`).
        if let Some(ix) = self.anchor {
            out.extend(self.render_anchor(ix, palette, cx));
        }

        // The outline's marker, over the row of the section being read.
        if effects.outline_follow && self.outline_shown() {
            let laid_out = self.marked_row.get().filter(|(ix, _)| Some(*ix) == marked);
            match (marked, laid_out, self.body_view.get()) {
                (Some(ix), Some((_, row)), Some(body)) => {
                    let inset = px(6.);
                    let at = Bounds::new(
                        point(row.left() + inset, row.top()),
                        size(row.size.width - inset * 2., row.size.height),
                    );
                    let key = (self.tab().id, ix);
                    let glide = motion::glide(
                        &mut self.marker_glide,
                        key,
                        at,
                        motion::MARKER_GLIDE,
                        still,
                        now,
                    );
                    moving |= glide.moving(now);
                    let shown = glide.at(now);
                    // Only inside the outline: rows scroll out of it.
                    if shown.top() >= body.top() && shown.bottom() <= body.bottom() {
                        out.push(motion::marker(shown, &chrome));
                    }
                }
                // The marked row is laid out this frame; draw it next.
                (Some(_), None, _) => window.request_animation_frame(),
                _ => self.marker_glide = None,
            }
        }

        if moving {
            window.request_animation_frame();
        }
        out
    }

    /// Where heading `ix` of the tab on screen shows: its block in the page
    /// (reading, or the split's preview) and its line in the source editor,
    /// each clipped to the pane it is in.
    fn heading_bounds(&self, ix: usize, cx: &App) -> Vec<Bounds<Pixels>> {
        let tab = self.tab();
        let Some(heading) = tab.headings.get(ix) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        let layout = self.layout();
        if !self.editing || layout == ViewMode::Split {
            let list = tab.preview.read(cx).list_state();
            let lines = tab.previewed.lines().count();
            let item = Self::preview_item(tab, list, heading.block, heading.line, lines);
            if let Some(bounds) = item.and_then(|item| list.bounds_for_item(item)) {
                found.push(bounds.intersect(&list.viewport_bounds()));
            }
        }
        if self.editing && layout != ViewMode::Rendered {
            let state = tab.editor.read(cx);
            let start = state.text().line_start_offset(heading.line);
            if let Some(line) = state.range_to_bounds(&(start..start)) {
                let field = state.input_bounds();
                let row = Bounds::new(
                    point(field.left(), line.top()),
                    size(field.size.width, line.size.height),
                );
                found.push(row.intersect(&field));
            }
        }
        found.retain(|bounds| bounds.size.height > px(0.) && bounds.size.width > px(0.));
        found
    }

    /// Heading `ix`'s §, beside its first line in the page; a click goes to
    /// the heading.
    fn render_anchor(
        &self,
        ix: usize,
        palette: &theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.editing && self.layout() != ViewMode::Split {
            return None;
        }
        let tab = self.tab();
        let heading = tab.headings.get(ix)?;
        let list = tab.preview.read(cx).list_state();
        if list.item_count() != tab.blocks.len() {
            return None;
        }
        let bounds = list.bounds_for_item(heading.block)?;
        let view = list.viewport_bounds();
        if bounds.top() < view.top() || bounds.top() >= view.bottom() {
            return None;
        }
        // The heading's first line, at its size on the design's scale.
        let size_of =
            palette.body_size(cx.theme().font_size) * palette.design.heading_scale(heading.level);
        let line = size_of * 1.4;
        let width = px(22.);
        let anchor = div()
            .id(("heading-anchor", ix))
            .debug_selector(|| "heading-anchor".into())
            .w(width)
            .h(line)
            .flex()
            .items_center()
            .justify_center()
            .text_size(size_of * 0.8)
            .text_color(palette.link)
            .cursor_pointer()
            .child("§")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.jump_to_heading(ix, window, cx);
            }))
            .with_animation(
                ("anchor-in", ix),
                Animation::new(motion::ANCHOR_IN).with_easing(motion::ease_out),
                |this, t| this.opacity(0.8 * t),
            );
        Some(
            deferred(
                anchored()
                    .position(point(bounds.left() - width - px(6.), bounds.top()))
                    .child(anchor),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// The heading under `position` in the page, counting the margin left
    /// of the text where its § shows.
    fn heading_at(&self, position: Point<Pixels>, cx: &App) -> Option<usize> {
        let tab = self.tab();
        let list = tab.preview.read(cx).list_state();
        if list.item_count() != tab.blocks.len() {
            return None;
        }
        let view = list.viewport_bounds();
        if !view.contains(&position) {
            return None;
        }
        tab.headings.iter().position(|heading| {
            list.bounds_for_item(heading.block).is_some_and(|bounds| {
                position.y >= bounds.top()
                    && position.y < bounds.bottom()
                    && position.x >= bounds.left() - ANCHOR_REACH
            })
        })
    }

    fn on_page_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.settings.effects.heading_anchors {
            return;
        }
        let anchor = self.heading_at(event.position, cx);
        if anchor != self.anchor {
            self.anchor = anchor;
            cx.notify();
        }
    }

    /// How far through the document the reader is, 0 to 1, in whatever
    /// shows it; `None` while it all fits.
    fn reading_progress(&self, cx: &App) -> Option<f32> {
        let tab = self.tab();
        match self.layout() {
            ViewMode::Source => {
                let top = top_visible_line(tab.editor.read(cx))?;
                let lines = tab.editor.read(cx).text().lines_len();
                (lines > 1).then(|| top as f32 / (lines - 1) as f32)
            }
            ViewMode::Rendered if self.editing => {
                let blocks = tab.blocks.len();
                let top = tab.rendered.read(cx).top_block();
                (blocks > 1).then(|| top as f32 / (blocks - 1) as f32)
            }
            _ => {
                let list = tab.preview.read(cx).list_state();
                let max = list.max_offset_for_scrollbar().y;
                (max > px(0.)).then(|| {
                    let scrolled = -list.scroll_px_offset_for_scrollbar().y;
                    (scrolled / max).clamp(0., 1.)
                })
            }
        }
    }

    /// Vim's mode, and the keys of a command being typed, in the corner of
    /// the pane being edited.
    fn render_vim_status(&self, cx: &App) -> Option<AnyElement> {
        if !self.vim_active() || self.vim_prompt.is_some() {
            return None;
        }
        let mut label = self.vim.mode().label().to_string();
        for part in [
            self.vim.pending_keys().as_str(),
            self.vim.message().unwrap_or(""),
        ] {
            if !part.is_empty() {
                label.push_str("  ");
                label.push_str(part);
            }
        }
        Some(
            div()
                .debug_selector(|| "vim-status".into())
                .absolute()
                .bottom_2()
                .right_4()
                .px_1p5()
                .rounded_sm()
                .bg(cx.theme().background.opacity(0.85))
                .text_xs()
                .font_family(cx.theme().mono_font_family.clone())
                .text_color(cx.theme().muted_foreground)
                .child(label)
                .into_any_element(),
        )
    }

    /// Vim's command line along the foot of the pane: `:`, `/` or `?`, then
    /// what is typed.
    fn render_vim_prompt(&self, cx: &App) -> Option<AnyElement> {
        let open = self.vim_prompt.as_ref()?;
        // Opaque even on a translucent window: it covers the text under it.
        let mut paper = cx.theme().background;
        paper.a = 1.;
        Some(
            h_flex()
                .debug_selector(|| "vim-prompt".into())
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(px(30.))
                .px_3()
                .gap_1()
                .bg(paper)
                .border_t_1()
                .border_color(cx.theme().border)
                .font_family(cx.theme().mono_font_family.clone())
                .text_sm()
                .child(open.prompt.symbol().to_string())
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&open.input).appearance(false)),
                )
                .into_any_element(),
        )
    }

    /// The open menu, focused (or a submenu of it) so the keyboard drives it.
    fn render_menu(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.menu.as_ref()?;
        if !open.menu.read(cx).holds_focus(window, cx) {
            open.menu.focus_handle(cx).focus(window, cx);
        }
        Some(
            deferred(
                anchored()
                    .position(open.position)
                    .anchor(open.corner)
                    .snap_to_window_with_margin(px(8.))
                    .child(open.menu.clone()),
            )
            .with_priority(POPUP_PRIORITY)
            .into_any_element(),
        )
    }
}

impl Render for Smep {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The editor lays out before the preview (it comes first in the
        // split), so by the preview's prepaint the editor's rows for this
        // frame are known and the preview can follow them in the same frame.
        let follow_editor = {
            let this = cx.weak_entity();
            move |_, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.sync_preview_scroll(cx));
            }
        };
        let palette = self.page_palette(cx);
        let backdrop = if self.settings.effects.translucent {
            BLUR
        } else {
            WindowBackgroundAppearance::Opaque
        };
        if self.backdrop != backdrop {
            window.set_background_appearance(backdrop);
            self.backdrop = backdrop;
        }
        let text_size = cx.theme().font_size;
        let style = palette.text_view_style(palette.body_size(text_size));
        let tab = self.tab();
        let base = tab.document_dir();
        let editing = self.editing;
        // Reading an empty document: a hint in place of the (empty) page.
        let hint = (!editing && tab.previewed.trim().is_empty()).then(|| {
            div()
                .text_color(palette.muted)
                .child("Nothing to read yet. Write (the button in the title bar) to start.")
        });
        // The one rendering of the whole document: the split view's preview
        // while editing, the page being read otherwise.
        // The paper fills the pane and the text runs in a column of the
        // chosen width, centred by the paper either side; the list, and its
        // scrollbar, span the pane.
        let margin = if editing {
            px(24.)
        } else {
            self.reading_margin(&palette, window)
        };
        let body = match hint {
            Some(hint) => div().px(margin).child(hint).into_any_element(),
            None => TextView::new(&tab.preview)
                .scrollable(true)
                .style(style)
                .image_source(rendered::image_resolver(base.clone()))
                .code_block_actions(rendered::code_block_actions(palette))
                .px(margin)
                .into_any_element(),
        };
        // A page shown rises into place (the system's reduced motion shows
        // it in place at once).
        let body = if self.settings.effects.page_entrance {
            div()
                .relative()
                .size_full()
                .child(body)
                .with_animation(
                    ElementId::NamedInteger("page-in".into(), self.pages_shown),
                    Animation::new(motion::PAGE_IN).with_easing(motion::ease_out),
                    |page, t| page.opacity(t).top(motion::PAGE_RISE * (1. - t)),
                )
                .into_any_element()
        } else {
            body
        };
        let preview_list = tab.preview.read(cx).list_state().clone();
        let preview = palette
            .page(div(), text_size)
            .id("preview")
            .size_full()
            .overflow_hidden()
            .py_4()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.open_theme_menu(event.position, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(Self::on_page_mouse_move))
            // The wheel over the paper beside the text scrolls the text, as
            // anywhere in a reader's window.
            .on_scroll(move |event: &ScrollEvent, window, cx| {
                if preview_list.viewport_bounds().contains(&event.position) {
                    return;
                }
                let delta = event.delta.pixel_delta(window.line_height());
                preview_list.scroll_by(-delta.y);
                cx.refresh_windows();
            })
            // Only an editor on screen has a top line to follow.
            .when(editing, |this| this.on_prepaint(follow_editor))
            .child(body); // Right-click: the editor moves the cursor to the click, then hands
        // over here while it is still borrowed, so the menu opens one step
        // later. An empty native menu is returned, so none shows.
        let context_menu = {
            let this = cx.weak_entity();
            move |menu, window: &mut Window, cx: &mut App| {
                let position = window.mouse_position();
                let this = this.clone();
                window.defer(cx, move |window, cx| {
                    let _ =
                        this.update(cx, |this, cx| this.open_context_menu(position, window, cx));
                });
                menu
            }
        };
        let editor = div()
            .id("editor")
            .size_full()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_editor_mouse_down))
            .child(
                Editor::new(&tab.editor)
                    .bordered(false)
                    .size_full()
                    .pl(px(28.))
                    .context_menu(context_menu),
            );
        let rendered_view = tab.rendered.clone();

        let progress = self
            .settings
            .effects
            .outline_follow
            .then(|| self.reading_progress(cx))
            .flatten()
            .map(|fraction| motion::progress_bar(fraction, &self.chrome_palette(&palette, cx)));
        let (rows, marked) = self.outline_marks(cx);
        let effects = self.render_effects(&palette, marked, window, cx);
        let body_view = self.body_view.clone();
        let plus = self.render_plus(window, cx);
        let vim_cursor = self.render_vim_cursor(window, cx);
        let vim_status = self.render_vim_status(cx);
        let vim_prompt = self.render_vim_prompt(cx);
        let menu = self.render_menu(window, cx);
        let title_bar = self.render_title_bar(&palette, window, cx);
        let tab_bar = self.render_tab_bar(cx);
        let outline = if self.outline_shown() {
            self.render_outline(rows, marked, cx)
        } else {
            self.render_outline_strip(cx)
        };

        let content = if !editing {
            // Reading: the document as one page, scrolled by the keys from
            // the pane (or from the text inside it, which takes the focus
            // for selection).
            div()
                .id("reading")
                .size_full()
                .track_focus(&self.reading_focus)
                .on_key_down(cx.listener(Self::on_reading_key))
                .child(preview)
                .into_any_element()
        } else {
            match self.layout() {
                ViewMode::Source => editor.into_any_element(),
                ViewMode::Rendered => {
                    let measure = self.reading_column(&palette, window);
                    rendered_view.update(cx, |rendered, cx| {
                        rendered.set_palette(palette, cx);
                        rendered.set_base(base.clone(), cx);
                        rendered.set_measure(measure, cx);
                    });
                    // Right-click picks the theme here as on the split
                    // preview (an open block keeps its own menu and stops
                    // the event).
                    div()
                        .id("rendered-pane")
                        .size_full()
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                this.open_theme_menu(event.position, window, cx);
                            }),
                        )
                        .child(rendered_view)
                        .into_any_element()
                }
                ViewMode::Split => h_resizable("smep-split")
                    .child(resizable_panel().child(editor.into_any_element()))
                    .child(resizable_panel().child(preview.into_any_element()))
                    .into_any_element(),
            }
        };

        let drop_highlight = cx.theme().ring;
        window_border().child(
            v_flex()
                .size_full()
                .key_context(keymap::CONTEXT)
                .track_focus(&self.focus_handle)
                // Files from the desktop: a border while they hover, open on drop.
                .drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style.border_2().border_color(drop_highlight)
                })
                .on_drop(cx.listener(Self::on_drop))
                .on_action(cx.listener(Self::open))
                .on_action(cx.listener(Self::import))
                .on_action(cx.listener(Self::export_pdf))
                .on_action(cx.listener(Self::export_html))
                .on_action(cx.listener(Self::make_default))
                .on_action(cx.listener(Self::save))
                .on_action(cx.listener(Self::save_as))
                .on_action(cx.listener(Self::quit))
                .on_action(cx.listener(Self::view_source))
                .on_action(cx.listener(Self::view_split))
                .on_action(cx.listener(Self::view_rendered))
                .on_action(cx.listener(Self::toggle_editing))
                .on_action(cx.listener(Self::toggle_menu_bar))
                .on_action(cx.listener(Self::toggle_outline))
                .on_action(cx.listener(Self::toggle_vim))
                .on_action(cx.listener(Self::text_narrow))
                .on_action(cx.listener(Self::text_medium))
                .on_action(cx.listener(Self::text_wide))
                .on_action(cx.listener(Self::text_full))
                .on_action(cx.listener(Self::toggle_fullscreen))
                .on_action(cx.listener(Self::new_tab_action))
                .on_action(cx.listener(Self::close_tab_action))
                .on_action(cx.listener(Self::next_tab))
                .on_action(cx.listener(Self::previous_tab))
                .child(title_bar)
                .children(tab_bar)
                .child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .on_prepaint(move |bounds, _, _| body_view.set(Some(bounds)))
                        .child(outline)
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .child(content)
                                .children(progress)
                                .children(vim_status)
                                .children(vim_prompt),
                        ),
                )
                .children(effects)
                .children(plus)
                .children(vim_cursor)
                .children(menu),
        )
    }
}

#[cfg(test)]
mod tests {
    // Not `use gpui_kit::*`: with `test-support` on, the glob would also pull
    // in GPUI's `test` attribute and shadow the built-in `#[test]`.
    use std::path::{Path, PathBuf};

    use gpui_kit::base::input::{InputBaseState, InputModeKind};
    use gpui_kit::component::input::{EditorState, InputState, Position, TextareaState};
    use gpui_kit::{
        Entity, Focusable as _, MouseButton, MouseDownEvent, TestAppContext, VisualTestContext,
        point, px,
    };

    use super::{PREVIEW_DEBOUNCE, PreviewFormat, Smep};
    use crate::insert::{self, BlockKind};
    use crate::io::Document;
    use crate::keymap::{Open, Save};
    use crate::motion::{self, Effect, Effects};
    use crate::settings::{Settings, TextWidth, ViewMode};
    use crate::theme::PreviewTheme;
    use gpui_kit::component::ActiveTheme as _;

    /// `cmd-…` on macOS, `ctrl-…` elsewhere, as in the key bindings.
    fn primary(keys: &str) -> String {
        format!(
            "{}-{keys}",
            if cfg!(target_os = "macos") {
                "cmd"
            } else {
                "ctrl"
            }
        )
    }

    fn open<'a>(
        cx: &'a mut TestAppContext,
        text: &str,
    ) -> (Entity<Smep>, &'a mut VisualTestContext) {
        open_document(
            cx,
            Document {
                path: None,
                text: text.to_string(),
                format: PreviewFormat::Markdown,
                origin: None,
            },
        )
    }

    fn open_document(
        cx: &mut TestAppContext,
        document: Document,
    ) -> (Entity<Smep>, &mut VisualTestContext) {
        open_with(cx, document, Settings::default())
    }

    /// A window in editing mode (what most tests exercise); smep itself
    /// starts reading, see `open_reading`.
    fn open_with(
        cx: &mut TestAppContext,
        document: Document,
        settings: Settings,
    ) -> (Entity<Smep>, &mut VisualTestContext) {
        let (smep, cx) = open_reading(cx, document, settings);
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| this.set_editing(true, window, cx));
        });
        (smep, cx)
    }

    /// A window as smep opens it: reading.
    fn open_reading(
        cx: &mut TestAppContext,
        document: Document,
        settings: Settings,
    ) -> (Entity<Smep>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
            crate::keymap::init(cx);
        });
        cx.add_window_view(|window, cx| Smep::new(document, settings, window, cx))
    }

    fn mouse_down(cx: &mut VisualTestContext, button: MouseButton, x: f32, y: f32) {
        cx.simulate_event(MouseDownEvent {
            button,
            position: point(px(x), px(y)),
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        });
        cx.run_until_parked();
    }

    fn editor(smep: &Entity<Smep>, cx: &VisualTestContext) -> Entity<EditorState> {
        cx.read(|cx| smep.read(cx).tab().editor.clone())
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    fn value<M: InputModeKind>(
        editor: &Entity<InputBaseState<M>>,
        cx: &VisualTestContext,
    ) -> String {
        cx.read(|cx| editor.read(cx).value().to_string())
    }

    fn menu_open(smep: &Entity<Smep>, cx: &VisualTestContext) -> bool {
        cx.read(|cx| smep.read(cx).menu.is_some())
    }

    fn dirty(smep: &Entity<Smep>, cx: &VisualTestContext) -> bool {
        cx.read(|cx| smep.read(cx).is_dirty())
    }

    fn type_text<M: InputModeKind>(
        editor: &Entity<InputBaseState<M>>,
        text: &str,
        cx: &mut VisualTestContext,
    ) {
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| state.replace_all(text, window, cx));
        });
    }

    /// A fresh directory under the system temp dir, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("smep-{tag}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[gpui_kit::test]
    fn an_edit_in_the_editor_reaches_the_preview(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "");
        let editor = editor(&smep, cx);

        type_text(&editor, "# Hello", cx);

        assert_eq!(
            cx.read(|cx| smep.read(cx).tab().source.to_string()),
            "# Hello"
        );
    }

    #[gpui_kit::test]
    fn the_preview_follows_after_a_pause_in_typing(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "");
        let editor = editor(&smep, cx);

        type_text(&editor, "# One", cx);
        type_text(&editor, "# One two", cx);
        assert_eq!(cx.read(|cx| smep.read(cx).tab().previewed.to_string()), "");

        cx.executor().advance_clock(PREVIEW_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| smep.read(cx).tab().previewed.to_string()),
            "# One two"
        );
    }

    #[gpui_kit::test]
    fn scrolling_the_editor_scrolls_the_preview(cx: &mut TestAppContext) {
        let text: String = (1..=400).map(|n| format!("Paragraph {n}\n\n")).collect();
        let (smep, cx) = open(cx, &text);
        let editor = editor(&smep, cx);
        draw(cx);
        let list = cx.read(|cx| smep.read(cx).tab().preview.read(cx).list_state().clone());
        assert_eq!(list.logical_scroll_top().item_ix, 0);
        assert!(list.item_count() > 100, "one item per paragraph");

        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.set_scroll_offset(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-5000.)), cx)
            });
        });
        draw(cx);
        draw(cx);

        // 5000 px at the editor's row height lands well past line 100; each
        // paragraph is two buffer lines, so the preview item is about half that.
        // No soft wrap kicks in for these short lines, so the display row the
        // editor reports is also the buffer line.
        let display_row = cx.read(|cx| editor.read(cx).visible_row_range().unwrap().start);
        let top_line = cx.read(|cx| smep.read(cx).tab().scroll_sync);
        let top_line = top_line.expect("the editor has laid out");
        assert!(top_line > 100, "editor top line {top_line}");
        assert_eq!(top_line, display_row);
        let item = list.logical_scroll_top().item_ix;
        assert_eq!(item, top_line / 2, "preview item for line {top_line}");
    }

    #[gpui_kit::test]
    fn the_top_line_under_soft_wrap_is_a_buffer_line(cx: &mut TestAppContext) {
        // Every paragraph wraps into several display rows, so the first
        // display row on screen is far below the first buffer line on it.
        let long = "word ".repeat(120);
        let text: String = (1..=200).map(|n| format!("{n} {long}\n\n")).collect();
        let (smep, cx) = open(cx, &text);
        let editor = editor(&smep, cx);
        draw(cx);
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.set_scroll_offset(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-5000.)), cx)
            });
        });
        draw(cx);
        draw(cx);

        // The top line is the buffer line that owns the first display row on
        // screen: checked through the inverse map, line → its rows.
        let (top, display_row, rows) = cx.read(|cx| {
            let state = editor.read(cx);
            let top = super::top_visible_line(state).expect("laid out");
            let display_row = state.visible_row_range().unwrap().start;
            let rows = state.display_map().buffer_line_to_display_row_range(top);
            (top, display_row, rows)
        });
        assert!(display_row > top, "rows {display_row} wrap past line {top}");
        assert!(top > 0, "scrolled");
        let rows = rows.expect("the line is shown");
        assert!(
            rows.contains(&display_row),
            "line {top} has rows {rows:?}, the screen starts at row {display_row}"
        );
    }

    #[gpui_kit::test]
    fn the_initial_text_is_the_preview_source(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "- one\n- two");
        let editor = editor(&smep, cx);

        assert_eq!(
            cx.read(|cx| smep.read(cx).tab().source.to_string()),
            "- one\n- two"
        );
        assert_eq!(value(&editor, cx), "- one\n- two");
        assert!(!dirty(&smep, cx));
    }

    #[gpui_kit::test]
    fn editing_marks_the_document_dirty_and_saving_clears_it(cx: &mut TestAppContext) {
        let dir = TempDir::new("save");
        let path = dir.path("notes.md");
        std::fs::write(&path, "before").unwrap();
        let (smep, cx) = open_document(cx, Document::read(path.clone()).unwrap());
        let editor = editor(&smep, cx);
        assert!(!dirty(&smep, cx));

        type_text(&editor, "after\r\n", cx);
        assert!(dirty(&smep, cx));
        assert_eq!(
            cx.read(|cx| Smep::title_for(smep.read(cx).tab().path.as_deref(), true)),
            "● notes.md — smep"
        );

        cx.update(|window, cx| smep.update(cx, |this, cx| this.save(&Save, window, cx)));
        cx.run_until_parked();

        assert!(!dirty(&smep, cx));
        assert_eq!(std::fs::read(&path).unwrap(), b"after\r\n");
        // Undoing back to the saved text is clean again; one more edit is not.
        type_text(&editor, "before", cx);
        assert!(dirty(&smep, cx));
    }

    #[gpui_kit::test]
    async fn saving_an_untitled_document_asks_for_a_path(cx: &mut TestAppContext) {
        let dir = TempDir::new("save-as");
        let target = dir.path("chosen.md");
        let (smep, cx) = open(cx, "");
        let editor = editor(&smep, cx);
        type_text(&editor, "fresh", cx);

        // The dialog is pending only once the task has asked for it.
        let saved = cx.update(|window, cx| {
            smep.update(cx, |this, cx| this.save_task(this.tab().id, window, cx))
        });
        cx.simulate_new_path_selection({
            let target = target.clone();
            move |_| Some(target)
        });

        assert!(saved.await);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "fresh");
        assert!(!dirty(&smep, cx));
        assert_eq!(cx.read(|cx| smep.read(cx).tab().path.clone()), Some(target));
    }

    #[gpui_kit::test]
    async fn cancelling_save_as_leaves_the_document_dirty(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "");
        let editor = editor(&smep, cx);
        type_text(&editor, "fresh", cx);

        let saved = cx.update(|window, cx| {
            smep.update(cx, |this, cx| this.save_task(this.tab().id, window, cx))
        });
        cx.simulate_new_path_selection(|_| None);

        assert!(!saved.await);
        assert!(dirty(&smep, cx));
        assert_eq!(cx.read(|cx| smep.read(cx).tab().path.clone()), None);
    }

    #[gpui_kit::test]
    async fn discarding_asks_only_while_dirty(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "");
        let editor = editor(&smep, cx);

        let clean =
            cx.update(|window, cx| smep.update(cx, |this, cx| this.confirm_discard(window, cx)));
        assert!(clean.await, "a clean document needs no prompt");
        assert!(!cx.has_pending_prompt());

        type_text(&editor, "unsaved", cx);
        let proceed =
            cx.update(|window, cx| smep.update(cx, |this, cx| this.confirm_discard(window, cx)));
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        assert!(!proceed.await, "cancel keeps the document");

        let proceed =
            cx.update(|window, cx| smep.update(cx, |this, cx| this.confirm_discard(window, cx)));
        cx.simulate_prompt_answer("Don't Save");
        assert!(proceed.await, "don't save proceeds without writing");
        assert!(dirty(&smep, cx));
    }

    #[gpui_kit::test]
    fn open_fills_a_blank_tab_and_resets_dirty(cx: &mut TestAppContext) {
        let dir = TempDir::new("open");
        let path = dir.path("other.html");
        std::fs::write(&path, "<b>bold</b>").unwrap();
        let (smep, cx) = open(cx, "");
        let editor = editor(&smep, cx);

        cx.update(|window, cx| smep.update(cx, |this, cx| this.open(&Open, window, cx)));
        cx.run_until_parked();
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response({
            let path = path.clone();
            move |_| Some(vec![path])
        });
        cx.run_until_parked();

        assert_eq!(value(&editor, cx), "<b>bold</b>");
        assert_eq!(
            cx.read(|cx| smep.read(cx).tab().previewed.to_string()),
            "<b>bold</b>",
            "open refreshes the preview at once, no debounce"
        );
        assert_eq!(
            cx.read(|cx| smep.read(cx).tab().source.to_string()),
            "<b>bold</b>"
        );
        assert_eq!(
            cx.read(|cx| smep.read(cx).tab().format),
            PreviewFormat::Html
        );
        assert_eq!(cx.read(|cx| smep.read(cx).tab().path.clone()), Some(path));
        assert!(!dirty(&smep, cx));
    }

    #[gpui_kit::test]
    fn view_modes_switch_by_keyboard_and_are_remembered(cx: &mut TestAppContext) {
        let dir = TempDir::new("view-mode");
        let settings = Settings {
            path: Some(dir.path("settings.toml")),
            ..Settings::default()
        };
        let document = Document {
            path: None,
            text: "# T".into(),
            format: PreviewFormat::Markdown,
            origin: None,
        };
        let (smep, cx) = open_with(cx, document, settings);
        let editor = editor(&smep, cx);
        cx.update(|window, cx| editor.update(cx, |state, cx| state.focus(window, cx)));
        draw(cx);
        assert_eq!(cx.read(|cx| smep.read(cx).view_mode()), ViewMode::Split);

        cx.simulate_keystrokes(&primary("1"));
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| smep.read(cx).view_mode()), ViewMode::Source);
        assert!(
            std::fs::read_to_string(dir.path("settings.toml"))
                .unwrap()
                .contains("view_mode = \"source\"")
        );

        cx.simulate_keystrokes(&primary("3"));
        cx.run_until_parked();
        draw(cx);
        assert_eq!(cx.read(|cx| smep.read(cx).view_mode()), ViewMode::Rendered);

        // Back to split: keystrokes still reach the root even though the
        // editor was not rendered in the rendered mode.
        cx.simulate_keystrokes(&primary("2"));
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| smep.read(cx).view_mode()), ViewMode::Split);
    }

    #[gpui_kit::test]
    fn opens_reading_and_a_key_or_the_view_menu_starts_editing(cx: &mut TestAppContext) {
        let dir = TempDir::new("reading");
        let settings = Settings {
            path: Some(dir.path("settings.toml")),
            ..Settings::default()
        };
        let document = Document {
            path: None,
            text: "# Title\n\npara".into(),
            format: PreviewFormat::Markdown,
            origin: None,
        };
        let (smep, cx) = open_reading(cx, document, settings);
        draw(cx);
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        let reading = |cx: &VisualTestContext| {
            cx.read(|cx| {
                let this = smep.read(cx);
                (
                    !this.is_editing(),
                    this.layout(),
                    this.tab().rendered.read(cx).is_read_only(),
                )
            })
        };
        assert_eq!(reading(cx), (true, ViewMode::Rendered, true));
        assert_eq!(cx.read(|cx| smep.read(cx).view_mode()), ViewMode::Split);
        assert!(
            cx.update(|window, cx| smep.read(cx).reading_focus().is_focused(window)),
            "the reading pane holds the focus while reading"
        );

        // A click on a block does nothing while reading.
        activate_block(&smep, 9..13, cx);
        assert!(cx.read(|cx| rendered.read(cx).active_editor()).is_none());

        // The editing key brings the remembered view mode (split) back.
        cx.simulate_keystrokes(&primary("e"));
        cx.run_until_parked();
        draw(cx);
        assert_eq!(reading(cx), (false, ViewMode::Split, false));
        let source = editor(&smep, cx);
        assert!(
            cx.update(|window, cx| source.read(cx).focus_handle(cx).is_focused(window)),
            "the source editor takes the focus for editing"
        );

        // And back to reading: an edit in progress ends.
        rendered_mode(&smep, cx);
        activate_block(&smep, 9..13, cx);
        assert!(cx.read(|cx| rendered.read(cx).active_editor()).is_some());
        cx.simulate_keystrokes(&primary("e"));
        cx.run_until_parked();
        draw(cx);
        assert_eq!(reading(cx), (true, ViewMode::Rendered, true));
        assert!(cx.read(|cx| rendered.read(cx).active_editor()).is_none());
        assert!(
            cx.update(|window, cx| smep.read(cx).reading_focus().is_focused(window)),
            "back to reading, the pane takes the focus again"
        );

        // A view-mode key while reading means editing in that mode.
        cx.simulate_keystrokes(&primary("1"));
        cx.run_until_parked();
        assert_eq!(reading(cx), (false, ViewMode::Source, false));

        // Reading is not a setting: the file knows the view mode only.
        let saved = std::fs::read_to_string(dir.path("settings.toml")).unwrap();
        assert!(saved.contains("view_mode = \"source\""), "{saved}");
        assert!(!saved.contains("editing"), "{saved}");
    }

    #[gpui_kit::test]
    fn an_html_document_is_one_html_block_in_the_rendered_view(cx: &mut TestAppContext) {
        let dir = TempDir::new("html-rendered");
        let page = dir.path("page.html");
        let html = "<h1>Title</h1>\n<p>Some <b>bold</b> text.</p>\n\n<ul><li>one</li></ul>\n";
        std::fs::write(&page, html).unwrap();
        let document = Document::read(page.clone()).unwrap();
        let settings = Settings::default();
        let (smep, cx) = open_reading(cx, document, settings);
        draw(cx);
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());

        // Editing an .html file in the rendered view: the whole page is one
        // block, rendered as HTML, not Markdown's reading of the tags (which
        // would be several). (Reading shows the preview, which is HTML too.)
        rendered_mode(&smep, cx);
        assert_eq!(
            cx.read(|cx| rendered.read(cx).format()),
            PreviewFormat::Html
        );
        assert_eq!(
            cx.read(|cx| rendered.read(cx).block_ranges()),
            vec![0..html.trim_end().len()]
        );
        assert!(
            crate::highlight::block_ranges(html).len() > 1,
            "Markdown would split it"
        );

        // A Markdown document, in a tab of its own, is in blocks.
        let notes = dir.path("notes.md");
        std::fs::write(&notes, "# T\n\npara\n").unwrap();
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| this.load_path(notes.clone(), window, cx))
        });
        draw(cx);
        let page_view = rendered;
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        assert_eq!(
            cx.read(|cx| page_view.read(cx).format()),
            PreviewFormat::Html,
            "the page's tab is as it was"
        );
        assert_eq!(
            cx.read(|cx| rendered.read(cx).format()),
            PreviewFormat::Markdown
        );
        assert_eq!(
            cx.read(|cx| rendered.read(cx).block_ranges()),
            vec![0..3, 5..9]
        );

        // Save As to .html while a block is open: the edit ends, one block again.
        rendered_mode(&smep, cx);
        activate_block(&smep, 5..9, cx);
        let saved = cx.update(|window, cx| {
            smep.update(cx, |this, cx| this.save_as_task(this.tab().id, window, cx))
        });
        let target = dir.path("notes.html");
        cx.simulate_new_path_selection({
            let target = target.clone();
            move |_| Some(target)
        });
        cx.run_until_parked();
        assert!(cx.read(|cx| rendered.read(cx).active_editor()).is_none());
        assert_eq!(
            cx.read(|cx| rendered.read(cx).format()),
            PreviewFormat::Html
        );
        assert_eq!(cx.read(|cx| rendered.read(cx).block_ranges()), vec![0..9]);
        drop(saved);
    }

    #[gpui_kit::test]
    fn the_text_runs_in_a_column_and_the_wheel_beside_it_scrolls(cx: &mut TestAppContext) {
        use gpui_kit::{ScrollDelta, ScrollEvent};
        let text: String = (1..=200).map(|n| format!("Paragraph {n}\n\n")).collect();
        let document = Document {
            path: None,
            text,
            format: PreviewFormat::Markdown,
            origin: None,
        };
        let (smep, cx) = open_reading(cx, document, Settings::default());
        draw(cx);
        let (window, rem) =
            cx.update(|window, _| (window.viewport_size().width, window.rem_size()));
        let list = cx.read(|cx| smep.read(cx).reading_list(cx));
        let bounds = list.viewport_bounds();
        // The default column, Book's medium measure (38 ems of its 18 px
        // body at 16), centred in the pane right of the outline; the paper
        // either side is the list's own margin, so its scrollbar is at the
        // pane's right edge.
        assert_eq!(cx.read(|cx| smep.read(cx).text_width()), TextWidth::Medium);
        let book = rem * crate::theme::BOOK_SCALE;
        let column = book * 38.;
        assert!(
            window > column + super::OUTLINE_WIDTH,
            "a wide window: {window:?}"
        );
        assert!((bounds.size.width - column).abs() < px(2.), "{bounds:?}");
        let left = bounds.left() - super::OUTLINE_WIDTH;
        let right = window - bounds.right();
        assert!(
            (left - right).abs() < px(2.),
            "centred: {left:?} vs {right:?}"
        );
        assert_eq!(list.logical_scroll_top().item_ix, 0);

        // The wheel over the paper beside the text scrolls the text.
        cx.simulate_event(ScrollEvent {
            position: point(bounds.left() - px(10.), bounds.center().y),
            delta: ScrollDelta::Pixels(point(px(0.), px(-600.))),
            ..Default::default()
        });
        draw(cx);
        assert!(
            list.logical_scroll_top().item_ix > 0,
            "{:?}",
            list.logical_scroll_top()
        );

        // Full width: the text runs to the least margin either side.
        cx.update(|_, cx| smep.update(cx, |this, cx| this.set_text_width(TextWidth::Full, cx)));
        draw(cx);
        let bounds = list.viewport_bounds();
        assert_eq!(
            bounds.left(),
            super::OUTLINE_WIDTH + crate::theme::PAGE_MARGIN
        );
        assert_eq!(window - bounds.right(), crate::theme::PAGE_MARGIN);
        // Narrow, with the outline folded: the strip is all that is left of it.
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| {
                this.set_text_width(TextWidth::Narrow, cx);
                this.toggle_outline(&crate::keymap::ToggleOutline, window, cx);
            })
        });
        draw(cx);
        let bounds = list.viewport_bounds();
        assert!(
            (bounds.size.width - book * 32.).abs() < px(2.),
            "{bounds:?}"
        );
        let left = bounds.left() - super::OUTLINE_STRIP;
        assert!((left - (window - bounds.right())).abs() < px(2.));

        // Paper, a Blog theme, keeps its measure in rems: 44 for narrow.
        cx.update(|_, cx| {
            smep.update(cx, |this, cx| {
                this.set_preview_theme(crate::theme::PreviewTheme::Paper, cx)
            })
        });
        draw(cx);
        let bounds = list.viewport_bounds();
        assert!((bounds.size.width - rem * 44.).abs() < px(2.), "{bounds:?}");
    }
    #[gpui_kit::test]
    fn a_click_beside_a_blocks_text_edits_that_block(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "First paragraph.\n\nSecond paragraph.\n");
        rendered_mode(&smep, cx);
        draw(cx);
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        let view = cx.read(|cx| rendered.read(cx).bounds());
        // The text sits in the page's column; left of it, in the first
        // block's row, is still the first block.
        assert!(view.size.width > px(56. * 16. + 100.), "{view:?}");
        mouse_down(
            cx,
            MouseButton::Left,
            f32::from(view.left()) + 30.,
            f32::from(view.top()) + 22.,
        );
        draw(cx);
        let block = cx
            .read(|cx| rendered.read(cx).active_editor())
            .expect("a block is open");
        assert_eq!(value(&block, cx), "First paragraph.");
        assert_eq!(
            value(&editor(&smep, cx), cx),
            "First paragraph.\n\nSecond paragraph.\n",
            "no new block at the end"
        );
    }
    #[gpui_kit::test]
    fn keys_scroll_the_document_while_reading(cx: &mut TestAppContext) {
        let text: String = (1..=200).map(|n| format!("Paragraph {n}\n\n")).collect();
        let document = Document {
            path: None,
            text,
            format: PreviewFormat::Markdown,
            origin: None,
        };
        let (smep, cx) = open_reading(cx, document, Settings::default());
        draw(cx);
        // Reading shows the one preview of the whole document, as one list
        // item per block; the keys move its scroll offset (negative = down).
        let list = cx.read(|cx| smep.read(cx).reading_list(cx));
        assert_eq!(list.item_count(), 200, "one item per paragraph");
        let offset = |cx: &mut VisualTestContext| {
            draw(cx);
            f32::from(list.scroll_px_offset_for_scrollbar().y)
        };
        let viewport = f32::from(list.viewport_bounds().size.height);
        assert!(viewport > 100., "the pane is laid out: {viewport}");
        assert_eq!(offset(cx), 0.);

        cx.simulate_keystrokes("pagedown");
        let after_page = offset(cx);
        assert_eq!(after_page, -(viewport - 40.), "a page less a line");
        cx.simulate_keystrokes("space");
        assert_eq!(offset(cx), 2. * after_page);
        cx.simulate_keystrokes("shift-space pageup");
        assert_eq!(offset(cx), 0.);
        cx.simulate_keystrokes("down down up");
        assert_eq!(offset(cx), -40.);
        cx.simulate_keystrokes("end");
        let end = offset(cx);
        assert!(end < 2. * after_page, "the end is far down: {end}");
        cx.simulate_keystrokes("pagedown");
        assert_eq!(offset(cx), end, "stays at the end");
        cx.simulate_keystrokes("up");
        assert_eq!(offset(cx), end + 40., "and comes back up a line from it");
        cx.simulate_keystrokes("home");
        assert_eq!(offset(cx), 0.);
        cx.simulate_keystrokes("up");
        assert_eq!(offset(cx), 0., "clamped at the top");

        // Ctrl+E is a shortcut, not a scroll: editing starts, the preview in
        // the split keeps its place.
        cx.simulate_keystrokes(&primary("e"));
        cx.run_until_parked();
        assert!(cx.read(|cx| smep.read(cx).is_editing()));

        // A block editor keeps its keys: Space types a space.
        rendered_mode(&smep, cx);
        activate_block(&smep, 0..11, cx);
        let block = active_block(&smep, cx);
        cx.simulate_keystrokes("space end");
        cx.run_until_parked();
        assert_eq!(value(&block, cx), "Paragraph 1 ");
    }

    #[gpui_kit::test]
    fn right_click_on_the_document_being_read_opens_the_theme_menu(cx: &mut TestAppContext) {
        let document = Document {
            path: None,
            text: "# T\n\npara".into(),
            format: PreviewFormat::Markdown,
            origin: None,
        };
        // Reading, as smep opens: the one place a right-click reaches a theme.
        let (smep, cx) = open_reading(cx, document, Settings::default());
        draw(cx);
        assert_eq!(
            cx.read(|cx| smep.read(cx).preview_theme()),
            PreviewTheme::System
        );

        mouse_down(cx, MouseButton::Right, 300., 300.);
        assert!(
            menu_open(&smep, cx),
            "the theme menu opens over the document"
        );
        draw(cx);
        // As on the split preview: `down` is System, `right` Book beside it.
        cx.simulate_keystrokes("down right enter");
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| smep.read(cx).preview_theme()),
            PreviewTheme::Book
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!menu_open(&smep, cx));

        // Over an open block the right-click is the block editor's own.
        rendered_mode(&smep, cx);
        activate_block(&smep, 5..9, cx);
        let block = active_block(&smep, cx);
        draw(cx);
        let bounds = cx.read(|cx| block.read(cx).input_bounds());
        mouse_down(
            cx,
            MouseButton::Right,
            f32::from(bounds.left()) + 4.,
            f32::from(bounds.top()) + 4.,
        );
        assert!(!menu_open(&smep, cx), "no theme menu over the block");
    }

    fn rendered_mode(smep: &Entity<Smep>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| {
                this.set_view_mode(ViewMode::Rendered, window, cx)
            })
        });
        draw(cx);
    }

    fn activate_block(
        smep: &Entity<Smep>,
        range: std::ops::Range<usize>,
        cx: &mut VisualTestContext,
    ) {
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        cx.update(|window, cx| {
            rendered.update(cx, |rendered, cx| rendered.activate(range, window, cx))
        });
        draw(cx);
    }

    fn active_block(smep: &Entity<Smep>, cx: &VisualTestContext) -> Entity<TextareaState> {
        cx.read(|cx| smep.read(cx).tab().rendered.read(cx).active_editor())
            .expect("a block is being edited")
    }

    #[gpui_kit::test]
    fn editing_a_block_in_the_rendered_view_writes_through(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "# Title\n\npara\n\n- x");
        let document = editor(&smep, cx);
        rendered_mode(&smep, cx);

        activate_block(&smep, 9..13, cx);
        let block = active_block(&smep, cx);
        assert_eq!(value(&block, cx), "para");
        assert_eq!(
            cx.read(|cx| block.read(cx).cursor()),
            4,
            "cursor at the block's end"
        );

        type_text(&block, "para two", cx);
        assert_eq!(value(&document, cx), "# Title\n\npara two\n\n- x");
        assert!(dirty(&smep, cx));

        // Grow the block into two paragraphs; the document follows exactly.
        type_text(&block, "para two\n\nthree", cx);
        assert_eq!(value(&document, cx), "# Title\n\npara two\n\nthree\n\n- x");

        // Moving to another block keeps everything and edits that one.
        activate_block(&smep, 0..7, cx);
        let block = active_block(&smep, cx);
        assert_eq!(value(&block, cx), "# Title");
        type_text(&block, "# Big Title", cx);
        assert_eq!(
            value(&document, cx),
            "# Big Title\n\npara two\n\nthree\n\n- x"
        );
    }

    #[gpui_kit::test]
    fn a_new_block_at_the_end_gets_its_blank_line(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "# Title");
        let document = editor(&smep, cx);
        rendered_mode(&smep, cx);
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());

        cx.update(|window, cx| {
            rendered.update(cx, |rendered, cx| rendered.activate_at_end(window, cx))
        });
        draw(cx);
        let block = active_block(&smep, cx);
        type_text(&block, "new", cx);
        assert_eq!(value(&document, cx), "# Title\n\nnew");
        type_text(&block, "new text", cx);
        assert_eq!(
            value(&document, cx),
            "# Title\n\nnew text",
            "the gap is added once"
        );

        // CRLF documents get a CRLF gap.
        let (smep, cx) = open(cx, "a\r\nb");
        let document = cx.read(|cx| smep.read(cx).tab().editor.clone());
        rendered_mode(&smep, cx);
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        cx.update(|window, cx| {
            rendered.update(cx, |rendered, cx| rendered.activate_at_end(window, cx))
        });
        draw(cx);
        let block = active_block(&smep, cx);
        type_text(&block, "c", cx);
        assert_eq!(value(&document, cx), "a\r\nb\r\n\r\nc");
    }

    #[gpui_kit::test]
    fn a_slash_in_a_block_opens_the_menu_and_inserts_there(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "# Title");
        let document = editor(&smep, cx);
        rendered_mode(&smep, cx);
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        cx.update(|window, cx| {
            rendered.update(cx, |rendered, cx| rendered.activate_at_end(window, cx))
        });
        draw(cx);

        cx.simulate_input("/");
        assert!(menu_open(&smep, cx), "the slash in a block opens the menu");
        draw(cx);
        cx.simulate_keystrokes("down down enter");
        cx.run_until_parked();

        let block = active_block(&smep, cx);
        assert_eq!(value(&block, cx), "## ");
        assert_eq!(value(&document, cx), "# Title\n\n## ");
        assert!(!menu_open(&smep, cx));
    }

    #[gpui_kit::test]
    fn saving_from_a_block_editor_writes_the_whole_document(cx: &mut TestAppContext) {
        let dir = TempDir::new("block-save");
        let path = dir.path("blocks.md");
        std::fs::write(&path, "# Title\n\npara\n").unwrap();
        let (smep, cx) = open_document(cx, Document::read(path.clone()).unwrap());
        rendered_mode(&smep, cx);

        // Activating a block focuses its editor; the shortcut must still
        // reach the root from there.
        activate_block(&smep, 9..13, cx);
        let block = active_block(&smep, cx);
        assert!(cx.update(|window, cx| block.focus_handle(cx).is_focused(window)));
        type_text(&block, "para (edited)", cx);
        assert!(dirty(&smep, cx));

        cx.simulate_keystrokes(&primary("s"));
        cx.run_until_parked();

        assert!(!dirty(&smep, cx));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# Title\n\npara (edited)\n"
        );
    }

    #[gpui_kit::test]
    fn a_click_below_the_blocks_starts_a_focused_block_at_the_end(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "# Title");
        rendered_mode(&smep, cx);
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());

        // Well under the one heading, inside the view.
        mouse_down(cx, MouseButton::Left, 300., 500.);
        draw(cx);

        let block = active_block(&smep, cx);
        assert!(
            cx.update(|window, cx| block.focus_handle(cx).is_focused(window)),
            "the new block keeps focus after the view's own click handling"
        );
        assert!(!cx.update(|window, cx| rendered.read(cx).focus_handle().is_focused(window)));
        type_text(&block, "tail", cx);
        assert_eq!(value(&editor(&smep, cx), cx), "# Title\n\ntail");
    }

    #[gpui_kit::test]
    async fn importing_a_file_makes_a_new_unsaved_markdown_document(cx: &mut TestAppContext) {
        let dir = TempDir::new("import");
        let source = dir.path("notes.txt");
        std::fs::write(&source, "plain notes\r\n\r\n\r\nmore\r\n").unwrap();
        let (smep, cx) = open(cx, "");
        let editor = editor(&smep, cx);

        cx.update(|window, cx| {
            smep.update(cx, |this, cx| this.load_path(source.clone(), window, cx))
        });
        cx.run_until_parked();

        assert_eq!(value(&editor, cx), "plain notes\n\nmore\n");
        assert!(dirty(&smep, cx), "converted text is not on disk yet");
        assert_eq!(cx.read(|cx| smep.read(cx).tab().path.clone()), None);
        assert_eq!(
            cx.read(|cx| Smep::title_for(smep.read(cx).tab().named_path().as_deref(), true)),
            "● notes.md — smep"
        );

        // Save As suggests notes.md next to the original; saving there
        // makes it the document's own path.
        let saved = cx.update(|window, cx| {
            smep.update(cx, |this, cx| this.save_task(this.tab().id, window, cx))
        });
        let target = dir.path("notes.md");
        cx.simulate_new_path_selection({
            let target = target.clone();
            let expected_dir = dir.0.clone();
            move |directory| {
                assert_eq!(
                    directory, expected_dir,
                    "the dialog opens next to the original"
                );
                Some(target)
            }
        });
        assert!(saved.await);
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "plain notes\n\nmore\n"
        );
        assert!(!dirty(&smep, cx));
        assert_eq!(cx.read(|cx| smep.read(cx).tab().path.clone()), Some(target));
    }

    #[gpui_kit::test]
    fn dropped_files_open_in_tabs_beside_unsaved_changes(cx: &mut TestAppContext) {
        use gpui_kit::{ExternalPaths, FileDropEvent};

        let dir = TempDir::new("drop");
        let dropped = dir.path("dropped.md");
        std::fs::write(&dropped, "# Dropped").unwrap();
        let second = dir.path("second.md");
        std::fs::write(&second, "second").unwrap();
        let (smep, cx) = open(cx, "");
        let editor = editor(&smep, cx);
        type_text(&editor, "unsaved", cx);
        draw(cx);

        let position = point(px(300.), px(300.));
        let paths = ExternalPaths([dropped.clone(), second.clone()].into_iter().collect());
        cx.simulate_event(FileDropEvent::Entered { position, paths });
        cx.simulate_event(FileDropEvent::Submit { position });
        cx.run_until_parked();

        assert!(
            !cx.has_pending_prompt(),
            "the unsaved edit stays in its tab"
        );
        assert_eq!(value(&editor, cx), "unsaved");
        assert_eq!(tabs(&smep, cx), (3, 2));
        assert_eq!(cx.read(|cx| smep.read(cx).tab().path.clone()), Some(second));
        cx.update(|window, cx| smep.update(cx, |this, cx| this.activate(1, window, cx)));
        assert_eq!(value(&self::editor(&smep, cx), cx), "# Dropped");
    }

    #[gpui_kit::test]
    fn importing_something_unreadable_reports_instead_of_loading(cx: &mut TestAppContext) {
        let dir = TempDir::new("import-bad");
        let bad = dir.path("scan.pdf");
        std::fs::write(&bad, b"not a pdf").unwrap();
        let (smep, cx) = open(cx, "kept");
        let editor = editor(&smep, cx);

        cx.update(|window, cx| smep.update(cx, |this, cx| this.load_path(bad, window, cx)));
        cx.run_until_parked();

        assert!(cx.has_pending_prompt(), "an error dialog is shown");
        cx.simulate_prompt_answer("OK");
        assert_eq!(value(&editor, cx), "kept");
        assert!(!dirty(&smep, cx));
    }

    #[cfg(all(feature = "pdf-export", feature = "pdf-import"))]
    #[gpui_kit::test]
    fn exporting_writes_a_pdf_and_an_html_page_next_to_the_document(cx: &mut TestAppContext) {
        use crate::keymap::ExportHtml;

        let dir = TempDir::new("export");
        let path = dir.path("report.md");
        std::fs::write(&path, "# Report\n\nBody *text*.\n").unwrap();
        let (smep, cx) = open_document(cx, Document::read(path.clone()).unwrap());
        let editor = editor(&smep, cx);
        cx.update(|window, cx| editor.update(cx, |state, cx| state.focus(window, cx)));
        draw(cx);

        // The dialog opens next to the document, suggesting report.pdf.
        cx.simulate_keystrokes(&primary("shift-e"));
        let pdf_path = dir.path("out.pdf");
        cx.simulate_new_path_selection({
            let pdf_path = pdf_path.clone();
            let expected_dir = dir.0.clone();
            move |directory| {
                assert_eq!(directory, expected_dir);
                Some(pdf_path)
            }
        });
        cx.run_until_parked();
        let pdf = std::fs::read(&pdf_path).expect("the PDF was written");
        assert!(pdf.starts_with(b"%PDF-"));
        let text = crate::convert::from_bytes(&pdf, crate::convert::Format::Pdf).unwrap();
        assert!(text.contains("Report") && text.contains("Body"), "{text:?}");
        // Set in Book's serif, which smep hands Typst itself.
        assert!(
            pdf.windows(b"Newsreader".len()).any(|w| w == b"Newsreader"),
            "the PDF carries Newsreader"
        );

        cx.update(|window, cx| {
            smep.update(cx, |this, cx| this.export_html(&ExportHtml, window, cx))
        });
        let html_path = dir.path("out.html");
        cx.simulate_new_path_selection({
            let html_path = html_path.clone();
            move |_| Some(html_path)
        });
        cx.run_until_parked();
        let html = std::fs::read_to_string(&html_path).expect("the HTML was written");
        assert!(html.contains("<title>Report</title>"));
        assert!(html.contains("<em>text</em>"));
        // The page wears the preview's look (the theme that follows the
        // application is Book, light or dark).
        assert!(html.contains("<style>\n/* smep: the Book"), "{html}");
        assert!(!dirty(&smep, cx), "exporting is not saving");
    }

    #[cfg(all(feature = "pdf-export", feature = "pdf-import"))]
    #[gpui_kit::test]
    fn the_users_own_stylesheet_and_preamble_dress_the_exports(cx: &mut TestAppContext) {
        use crate::keymap::ExportHtml;

        // (Not "export-look": the export module's own test owns that name
        // in the same temp directory, and the two run side by side.)
        let dir = TempDir::new("own-look");
        let config = dir.path("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join(crate::export::STYLESHEET_FILE),
            "body{color:rebeccapurple}\n",
        )
        .unwrap();
        // A preamble of the user's own: the page gets a header, which the
        // text read back out of the PDF shows.
        std::fs::write(
            config.join(crate::export::PREAMBLE_FILE),
            "#set page(paper: \"a4\", header: [OWN-PREAMBLE])\n#set text(size: 11pt)\n",
        )
        .unwrap();
        let settings = Settings {
            path: Some(config.join("settings.toml")),
            ..Settings::default()
        };
        let path = dir.path("report.md");
        std::fs::write(&path, "# Report\n\nBody.\n").unwrap();
        let (smep, cx) = open_with(cx, Document::read(path.clone()).unwrap(), settings);
        let editor = editor(&smep, cx);
        cx.update(|window, cx| editor.update(cx, |state, cx| state.focus(window, cx)));
        draw(cx);

        cx.simulate_keystrokes(&primary("shift-e"));
        let pdf_path = dir.path("own.pdf");
        cx.simulate_new_path_selection({
            let pdf_path = pdf_path.clone();
            move |_| Some(pdf_path)
        });
        cx.run_until_parked();
        assert!(
            !cx.has_pending_prompt(),
            "no error dialog: {:?}",
            cx.pending_prompt()
        );
        let pdf = std::fs::read(&pdf_path).expect("the PDF was written");
        let text = crate::convert::from_bytes(&pdf, crate::convert::Format::Pdf).unwrap();
        assert!(text.contains("OWN-PREAMBLE"), "{text:?}");
        assert!(text.contains("Report"), "{text:?}");

        cx.update(|window, cx| {
            smep.update(cx, |this, cx| this.export_html(&ExportHtml, window, cx))
        });
        let html_path = dir.path("own.html");
        cx.simulate_new_path_selection({
            let html_path = html_path.clone();
            move |_| Some(html_path)
        });
        cx.run_until_parked();
        let html = std::fs::read_to_string(&html_path).expect("the HTML was written");
        assert!(
            html.contains("<style>\nbody{color:rebeccapurple}\n</style>"),
            "{html}"
        );
        assert!(
            !html.contains("/* smep:"),
            "the built-in stylesheet is replaced, not layered"
        );
    }

    #[gpui_kit::test]
    fn menus_dispatch_from_whatever_is_on_screen(cx: &mut TestAppContext) {
        let dir = TempDir::new("menu-focus");
        let path = dir.path("menu.md");
        std::fs::write(&path, "# T\n\npara").unwrap();
        let (smep, cx) = open_document(cx, Document::read(path.clone()).unwrap());
        let editor = editor(&smep, cx);
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        let focus = |cx: &VisualTestContext| cx.read(|cx| smep.read(cx).menu_focus(cx));

        assert_eq!(
            focus(cx),
            cx.read(|cx| editor.focus_handle(cx)),
            "split: the editor"
        );
        rendered_mode(&smep, cx);
        assert_eq!(
            focus(cx),
            cx.read(|cx| rendered.read(cx).focus_handle().clone()),
            "rendered, no block: the view itself"
        );
        activate_block(&smep, 5..9, cx);
        let block = active_block(&smep, cx);
        assert_eq!(focus(cx), cx.read(|cx| block.focus_handle(cx)), "the block");

        // What a menu does: focus its context, dispatch. With no block on
        // screen the action must still arrive (here: at the root's Save).
        type_text(&block, "para!", cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(dirty(&smep, cx));
        cx.update(|window, cx| {
            let handle = smep.read(cx).menu_focus(cx);
            handle.focus(window, cx);
            window.dispatch_action(Box::new(Save), cx);
        });
        cx.run_until_parked();
        assert!(!dirty(&smep, cx));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# T\n\npara!");
    }

    #[gpui_kit::test]
    fn a_large_document_is_highlighted_after_the_pause_not_on_the_keystroke(
        cx: &mut TestAppContext,
    ) {
        use crate::highlight::{self, MarkdownHighlighter};
        use gpui_kit::HighlightStyle;
        use gpui_kit::component::input::{HighlightStyleResolver, InputHighlighter};

        struct Faded;
        impl HighlightStyleResolver for Faded {
            fn style(&self, _: &str) -> Option<HighlightStyle> {
                Some(HighlightStyle {
                    fade_out: Some(0.5),
                    ..Default::default()
                })
            }
        }
        let styled = |highlighter: &MarkdownHighlighter| {
            highlighter
                .styles(&(0..9), &Faded)
                .iter()
                .any(|(_, style)| style.fade_out.is_some())
        };
        let update = |highlighter: &mut MarkdownHighlighter,
                      editor: &Entity<EditorState>,
                      cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                editor.update(cx, |state, cx| {
                    highlighter.update(None, state.text(), false, window, cx)
                })
            });
        };

        let big = "# Heading\n\ntext\n\n".repeat(highlight::SYNC_LIMIT / 16 + 1);
        assert!(big.len() > highlight::SYNC_LIMIT);
        let (smep, cx) = open(cx, &big);
        let source = editor(&smep, cx);
        let mut highlighter = MarkdownHighlighter::default();
        update(&mut highlighter, &source, cx);
        assert!(!styled(&highlighter), "nothing is parsed on the keystroke");
        cx.executor().advance_clock(highlight::DEBOUNCE);
        cx.run_until_parked();
        assert!(styled(&highlighter), "parsed once typing paused");

        // A small document is parsed on the spot.
        let (smep, cx) = open(cx, "# Heading");
        let source = editor(&smep, cx);
        let mut highlighter = MarkdownHighlighter::default();
        update(&mut highlighter, &source, cx);
        assert!(styled(&highlighter));
    }

    #[gpui_kit::test]
    fn block_edits_keep_the_block_list_equal_to_a_fresh_parse(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "# Title\n\npara\n\n- x\n- y\n\n> quote");
        let document = editor(&smep, cx);
        rendered_mode(&smep, cx);
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        let check = |cx: &mut VisualTestContext, when: &str| {
            draw(cx);
            let text = value(&document, cx);
            assert_eq!(
                cx.read(|cx| rendered.read(cx).block_ranges()),
                crate::highlight::block_ranges(&text),
                "{when}: {text:?}"
            );
        };

        // A middle block: grown, split in two, emptied, refilled.
        activate_block(&smep, 9..13, cx);
        let block = active_block(&smep, cx);
        for typed in ["para longer", "para\n\nsecond", "", "back"] {
            type_text(&block, typed, cx);
            check(cx, typed);
        }

        // The first block, then a new one at the end (with its gap).
        activate_block(&smep, 0..7, cx);
        type_text(&active_block(&smep, cx), "## Small", cx);
        check(cx, "first block");
        cx.update(|window, cx| {
            rendered.update(cx, |rendered, cx| rendered.activate_at_end(window, cx))
        });
        type_text(&active_block(&smep, cx), "tail", cx);
        check(cx, "new block at the end");

        // A change made elsewhere ends the edit and is parsed afresh.
        type_text(&document, "# Other\n\nthing", cx);
        check(cx, "source edit");

        // From nothing, and with CRLF line endings.
        for start in ["", "a\r\n\r\nb\r\n"] {
            let (smep, cx) = open(cx, start);
            let document = editor(&smep, cx);
            rendered_mode(&smep, cx);
            let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());
            cx.update(|window, cx| {
                rendered.update(cx, |rendered, cx| rendered.activate_at_end(window, cx))
            });
            for typed in ["x", "x\r\n\r\ny", ""] {
                type_text(&active_block(&smep, cx), typed, cx);
                draw(cx);
                let text = value(&document, cx);
                assert_eq!(
                    cx.read(|cx| rendered.read(cx).block_ranges()),
                    crate::highlight::block_ranges(&text),
                    "{start:?} then {typed:?}: {text:?}"
                );
            }
        }
    }

    #[gpui_kit::test]
    fn an_emptied_block_stays_on_screen_and_takes_typing(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "# Title\n\npara\n\n- x");
        let document = editor(&smep, cx);
        rendered_mode(&smep, cx);
        activate_block(&smep, 9..13, cx);
        let block = active_block(&smep, cx);

        type_text(&block, "", cx);
        assert_eq!(value(&document, cx), "# Title\n\n\n\n- x");
        draw(cx);

        // Keys reach the editor only while it is painted.
        cx.simulate_input("n");
        cx.run_until_parked();
        assert_eq!(value(&block, cx), "n");
        assert_eq!(value(&document, cx), "# Title\n\nn\n\n- x");
    }

    #[gpui_kit::test]
    fn a_change_from_elsewhere_ends_the_block_edit(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "# Title\n\npara");
        let document = editor(&smep, cx);
        rendered_mode(&smep, cx);
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        let active = |cx: &VisualTestContext| cx.read(|cx| rendered.read(cx).active_editor());

        // Typing in the source view moves the block.
        activate_block(&smep, 9..13, cx);
        type_text(&document, "# Longer Title\n\npara", cx);
        assert!(active(cx).is_none(), "the block's offsets went stale");

        // Opening another document.
        activate_block(&smep, 9..13, cx);
        assert!(active(cx).is_some());
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| {
                this.load(
                    Document {
                        path: None,
                        text: "new".into(),
                        format: PreviewFormat::Markdown,
                        origin: None,
                    },
                    window,
                    cx,
                )
            })
        });
        assert!(active(cx).is_none());

        // The block's own commits do not end the edit.
        activate_block(&smep, 0..3, cx);
        let block = active_block(&smep, cx);
        type_text(&block, "newer", cx);
        type_text(&block, "newest", cx);
        assert!(active(cx).is_some());
        assert_eq!(value(&document, cx), "newest");
    }

    #[gpui_kit::test]
    fn escape_ends_the_block_edit_and_keeps_the_text(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "# Title\n\npara");
        let document = editor(&smep, cx);
        rendered_mode(&smep, cx);
        activate_block(&smep, 9..13, cx);
        let block = active_block(&smep, cx);
        type_text(&block, "para!", cx);

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();

        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        assert!(cx.read(|cx| rendered.read(cx).active_editor().is_none()));
        assert_eq!(value(&document, cx), "# Title\n\npara!");
        assert!(
            cx.update(|window, cx| rendered.read(cx).focus_handle().is_focused(window)),
            "focus returns to the view so shortcuts keep working"
        );
    }

    #[gpui_kit::test]
    fn a_block_editor_grows_with_its_text(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "# Title\n\n- a\n- b\n- c\n- d");
        rendered_mode(&smep, cx);
        activate_block(&smep, 9..24, cx);
        let block = active_block(&smep, cx);
        draw(cx);

        let line_height = cx
            .read(|cx| block.read(cx).line_height())
            .expect("laid out");
        let height = cx.read(|cx| block.read(cx).input_bounds().size.height);
        assert!(
            height >= line_height * 4.,
            "four lines need four rows: {height:?} < 4 × {line_height:?}"
        );
    }

    #[gpui_kit::test]
    fn the_menu_bar_and_fullscreen_toggle_by_keyboard(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "");
        let editor = editor(&smep, cx);
        cx.update(|window, cx| editor.update(cx, |state, cx| state.focus(window, cx)));
        draw(cx);
        assert!(cx.read(|cx| smep.read(cx).menu_bar_shown()));

        cx.simulate_keystrokes(&primary("shift-m"));
        cx.run_until_parked();
        assert!(!cx.read(|cx| smep.read(cx).menu_bar_shown()));
        cx.simulate_keystrokes(&primary("shift-m"));
        cx.run_until_parked();
        assert!(cx.read(|cx| smep.read(cx).menu_bar_shown()));

        let fullscreen = if cfg!(target_os = "macos") {
            "ctrl-cmd-f"
        } else {
            "f11"
        };
        assert!(!cx.update(|window, _| window.is_fullscreen()));
        cx.simulate_keystrokes(fullscreen);
        cx.run_until_parked();
        assert!(cx.update(|window, _| window.is_fullscreen()));
        cx.simulate_keystrokes(fullscreen);
        cx.run_until_parked();
        assert!(!cx.update(|window, _| window.is_fullscreen()));
    }

    fn open_paths(smep: &Entity<Smep>, paths: Vec<PathBuf>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| smep.update(cx, |this, cx| this.open_paths(paths, window, cx)));
        cx.run_until_parked();
    }

    fn tabs(smep: &Entity<Smep>, cx: &VisualTestContext) -> (usize, usize) {
        cx.read(|cx| (smep.read(cx).tab_count(), smep.read(cx).active_tab()))
    }

    #[gpui_kit::test]
    fn files_from_the_os_open_in_tabs_without_asking(cx: &mut TestAppContext) {
        let dir = TempDir::new("os-open");
        let path = dir.path("incoming.md");
        std::fs::write(&path, "# From Finder").unwrap();
        let (smep, cx) = open(cx, "");
        let first = editor(&smep, cx);

        // The blank tab takes the first file.
        open_paths(&smep, vec![path.clone()], cx);
        assert_eq!(value(&first, cx), "# From Finder");
        assert_eq!(tabs(&smep, cx), (1, 0));
        assert_eq!(
            cx.read(|cx| smep.read(cx).tab().path.clone()),
            Some(path.clone())
        );

        // An edited document stays as it is: the next file gets a tab of its
        // own, with no prompt.
        type_text(&first, "edited", cx);
        let other = dir.path("other.md");
        std::fs::write(&other, "other").unwrap();
        open_paths(&smep, vec![other.clone()], cx);
        assert!(!cx.has_pending_prompt());
        assert_eq!(tabs(&smep, cx), (2, 1));
        assert_eq!(value(&editor(&smep, cx), cx), "other");
        assert_eq!(value(&first, cx), "edited");
        assert!(
            dirty(&smep, cx),
            "the window has unsaved changes, in a tab not shown"
        );

        // A file already open is shown, not opened again.
        open_paths(&smep, vec![path.clone()], cx);
        assert_eq!(tabs(&smep, cx), (2, 0));

        // Nothing: an empty tab; nothing again while that tab is blank: no
        // second one.
        open_paths(&smep, Vec::new(), cx);
        assert_eq!(tabs(&smep, cx), (3, 2));
        assert_eq!(value(&editor(&smep, cx), cx), "");
        open_paths(&smep, Vec::new(), cx);
        assert_eq!(tabs(&smep, cx), (3, 2));

        // A file in a folder that does not exist is reported.
        open_paths(&smep, vec![dir.path("no/such.md")], cx);
        assert!(cx.has_pending_prompt(), "an error dialog is shown");
        cx.simulate_prompt_answer("OK");
        assert_eq!(tabs(&smep, cx), (3, 2));

        // A file not there yet, in a folder that is: a new document that
        // saves there, in the blank tab.
        open_paths(&smep, vec![dir.path("new.md")], cx);
        assert_eq!(tabs(&smep, cx), (3, 2));
        assert_eq!(
            cx.read(|cx| smep.read(cx).tab().path.clone()),
            Some(dir.path("new.md"))
        );
    }

    #[gpui_kit::test]
    fn tabs_switch_by_keyboard_and_close_after_asking(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "one");
        draw(cx);
        cx.simulate_keystrokes(&primary("t"));
        assert_eq!(tabs(&smep, cx), (2, 1));
        let second = cx.read(|cx| smep.read(cx).tab().editor.clone());
        assert_eq!(value(&second, cx), "");
        type_text(&second, "two", cx);
        draw(cx);

        cx.simulate_keystrokes("ctrl-tab");
        assert_eq!(tabs(&smep, cx), (2, 0));
        assert_eq!(value(&editor(&smep, cx), cx), "one");
        cx.simulate_keystrokes("ctrl-shift-tab");
        assert_eq!(tabs(&smep, cx), (2, 1), "back, round the end");
        cx.simulate_keystrokes("ctrl-tab");
        cx.simulate_keystrokes("ctrl-tab");
        assert_eq!(tabs(&smep, cx), (2, 1), "forward, round the end");

        // Closing the edited tab asks; Cancel keeps it.
        cx.simulate_keystrokes(&primary("w"));
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(tabs(&smep, cx), (2, 1));
        cx.simulate_keystrokes(&primary("w"));
        cx.simulate_prompt_answer("Don't Save");
        cx.run_until_parked();
        assert_eq!(tabs(&smep, cx), (1, 0));
        assert_eq!(value(&editor(&smep, cx), cx), "one");
        assert!(!dirty(&smep, cx));

        // The last tab closed leaves a blank one; the window stays.
        cx.simulate_keystrokes(&primary("w"));
        cx.run_until_parked();
        assert!(
            !cx.has_pending_prompt(),
            "a clean tab closes without asking"
        );
        assert_eq!(tabs(&smep, cx), (1, 0));
        assert_eq!(value(&editor(&smep, cx), cx), "");
    }

    #[gpui_kit::test]
    async fn closing_the_window_asks_about_each_unsaved_tab(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "");
        type_text(&editor(&smep, cx), "first", cx);
        cx.update(|window, cx| smep.update(cx, |this, cx| this.new_tab(window, cx)));
        type_text(&editor(&smep, cx), "second", cx);
        cx.update(|window, cx| smep.update(cx, |this, cx| this.new_tab(window, cx)));
        assert_eq!(tabs(&smep, cx), (3, 2));

        // Each unsaved tab is shown while it is asked about; a Cancel stops.
        let proceed = cx
            .update(|window, cx| smep.update(cx, |this, cx| this.confirm_discard_all(window, cx)));
        cx.run_until_parked();
        assert_eq!(tabs(&smep, cx), (3, 0));
        cx.simulate_prompt_answer("Don't Save");
        cx.run_until_parked();
        assert_eq!(tabs(&smep, cx), (3, 1));
        cx.simulate_prompt_answer("Cancel");
        assert!(!proceed.await);

        let proceed = cx
            .update(|window, cx| smep.update(cx, |this, cx| this.confirm_discard_all(window, cx)));
        cx.run_until_parked();
        cx.simulate_prompt_answer("Don't Save");
        cx.run_until_parked();
        cx.simulate_prompt_answer("Don't Save");
        assert!(proceed.await, "every tab answered");
        assert!(!cx.has_pending_prompt(), "the blank tab is not asked about");
    }

    #[gpui_kit::test]
    fn only_the_tab_on_screen_edits_blocks(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "# A\n\nfirst\n");
        rendered_mode(&smep, cx);
        activate_block(&smep, 5..10, cx);
        let first = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        assert!(cx.read(|cx| first.read(cx).active_editor().is_some()));

        cx.update(|window, cx| smep.update(cx, |this, cx| this.new_tab(window, cx)));
        let second = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        assert!(cx.read(|cx| first.read(cx).is_read_only()), "the tab left");
        assert!(
            cx.read(|cx| first.read(cx).active_editor().is_none()),
            "its edit ended"
        );
        assert!(!cx.read(|cx| second.read(cx).is_read_only()));

        cx.update(|window, cx| smep.update(cx, |this, cx| this.activate(0, window, cx)));
        assert!(!cx.read(|cx| first.read(cx).is_read_only()));
        assert!(cx.read(|cx| second.read(cx).is_read_only()));
        cx.update(|window, cx| smep.update(cx, |this, cx| this.set_editing(false, window, cx)));
        assert!(cx.read(|cx| first.read(cx).is_read_only()), "reading");
    }

    #[gpui_kit::test]
    fn several_files_on_the_command_line_open_in_tabs(cx: &mut TestAppContext) {
        let dir = TempDir::new("cli-tabs");
        let (a, b) = (dir.path("a.md"), dir.path("b.md"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let (smep, cx) = open_document(cx, Document::read(a.clone()).unwrap());
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| {
                let documents = vec![
                    Document::read(b.clone()).unwrap(),
                    Document::read(a.clone()).unwrap(),
                ];
                this.add_documents(documents, window, cx)
            })
        });
        assert_eq!(tabs(&smep, cx), (2, 0), "a.md twice is one tab");
        assert_eq!(value(&editor(&smep, cx), cx), "a");

        // Saving a.md's tab as b.md, which the other tab holds, is refused:
        // one tab per file.
        type_text(&editor(&smep, cx), "a, edited", cx);
        let saved = cx.update(|window, cx| {
            smep.update(cx, |this, cx| this.save_as_task(this.tab().id, window, cx))
        });
        cx.simulate_new_path_selection({
            let b = b.clone();
            move |_| Some(b)
        });
        cx.run_until_parked();
        assert!(cx.has_pending_prompt(), "the refusal is reported");
        cx.simulate_prompt_answer("OK");
        drop(saved);
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "b", "b.md untouched");
        assert_eq!(cx.read(|cx| smep.read(cx).tab().path.clone()), Some(a));
        assert!(dirty(&smep, cx));
    }

    #[gpui_kit::test]
    fn the_outline_lists_the_headings_and_jumps_to_them(cx: &mut TestAppContext) {
        let filler = "Some text in a paragraph.\n\n".repeat(40);
        let text = format!("# One\n\n{filler}## Two\n\n{filler}> ### Three, quoted\n\n{filler}");
        let (smep, cx) = open_reading(
            cx,
            Document {
                path: None,
                text: text.clone(),
                format: PreviewFormat::Markdown,
                origin: None,
            },
            Settings::default(),
        );
        draw(cx);
        // Shown from the start; the key folds it and unfolds it.
        assert!(cx.read(|cx| smep.read(cx).outline_shown()));
        cx.simulate_keystrokes(&primary("shift-l"));
        assert!(!cx.read(|cx| smep.read(cx).outline_shown()));
        cx.simulate_keystrokes(&primary("shift-l"));
        assert!(cx.read(|cx| smep.read(cx).outline_shown()));
        // Folded, a click on the strip left of it unfolds it.
        cx.simulate_keystrokes(&primary("shift-l"));
        draw(cx);
        cx.simulate_click(point(px(9.), px(300.)), Default::default());
        draw(cx);
        assert!(
            cx.read(|cx| smep.read(cx).outline_shown()),
            "the strip unfolds it"
        );
        draw(cx);
        let headings = cx.read(|cx| smep.read(cx).tab().headings.clone());
        let titles: Vec<&str> = headings.iter().map(|h| h.title.as_str()).collect();
        assert_eq!(titles, ["One", "Two", "Three, quoted"]);

        // Reading: the page scrolls to the heading's block.
        cx.update(|window, cx| smep.update(cx, |this, cx| this.jump_to_heading(2, window, cx)));
        draw(cx);
        let list = cx.read(|cx| smep.read(cx).reading_list(cx));
        assert_eq!(list.logical_scroll_top().item_ix, headings[2].block);
        assert_eq!(cx.read(|cx| smep.read(cx).current_heading(cx)), Some(2));
        cx.update(|window, cx| smep.update(cx, |this, cx| this.jump_to_heading(1, window, cx)));
        draw(cx);
        assert_eq!(list.logical_scroll_top().item_ix, headings[1].block);
        assert_eq!(cx.read(|cx| smep.read(cx).current_heading(cx)), Some(1));

        // Editing in the split: the editor's cursor goes to the heading.
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| {
                this.set_view_mode(ViewMode::Split, window, cx)
            })
        });
        cx.update(|window, cx| smep.update(cx, |this, cx| this.jump_to_heading(2, window, cx)));
        draw(cx);
        let editor = editor(&smep, cx);
        assert_eq!(
            cx.read(|cx| editor.read(cx).cursor_position().line as usize),
            headings[2].line
        );

        // The block view: no edit left open, the heading's block on top.
        rendered_mode(&smep, cx);
        cx.update(|window, cx| smep.update(cx, |this, cx| this.jump_to_heading(1, window, cx)));
        draw(cx);
        draw(cx);
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        assert_eq!(
            cx.read(|cx| rendered.read(cx).top_block()),
            headings[1].block
        );
        // Out of range: nothing happens.
        cx.update(|window, cx| smep.update(cx, |this, cx| this.jump_to_heading(9, window, cx)));
    }

    #[gpui_kit::test]
    fn a_hand_edited_depth_is_kept_in_range(cx: &mut TestAppContext) {
        for (saved, depth, listed) in [(0, 1, 1), (9, 6, 3), (2, 2, 2)] {
            let settings = Settings {
                outline_depth: saved,
                ..Settings::default()
            };
            let (smep, cx) = open_with(
                cx,
                Document {
                    path: None,
                    text: "# A\n\n## B\n\n### C\n".into(),
                    format: PreviewFormat::Markdown,
                    origin: None,
                },
                settings,
            );
            cx.executor().advance_clock(PREVIEW_DEBOUNCE);
            cx.run_until_parked();
            draw(cx);
            cx.read(|cx| {
                let this = smep.read(cx);
                assert_eq!(this.outline_depth(), depth, "saved {saved}");
                assert_eq!(this.outline_rows().len(), listed, "saved {saved}");
            });
        }
    }

    #[gpui_kit::test]
    fn the_outline_folds_a_section_and_lists_to_a_depth(cx: &mut TestAppContext) {
        let filler = "Some text in a paragraph.\n\n".repeat(20);
        let text = ["# A", "## A1", "### A1a", "## A2", "# B", "## B1"]
            .map(|heading| format!("{heading}\n\n{filler}"))
            .concat();
        let dir = TempDir::new("outline-depth");
        let settings = Settings {
            path: Some(dir.path("settings.toml")),
            ..Settings::default()
        };
        let (smep, cx) = open_reading(
            cx,
            Document {
                path: None,
                text,
                format: PreviewFormat::Markdown,
                origin: None,
            },
            settings,
        );
        draw(cx);
        let listed = |cx: &mut VisualTestContext| {
            cx.read(|cx| {
                let this = smep.read(cx);
                this.outline_rows()
                    .iter()
                    .map(|row| this.tab().headings[row.ix].title.clone())
                    .collect::<Vec<_>>()
            })
        };
        let click = |cx: &mut VisualTestContext, selector: &'static str| {
            let bounds = cx.debug_bounds(selector).expect(selector);
            cx.simulate_click(bounds.center(), Default::default());
            draw(cx);
        };
        assert_eq!(listed(cx), ["A", "A1", "A1a", "A2", "B", "B1"]);
        let reading = cx.read(|cx| smep.read(cx).reading_list(cx));
        let top = reading.logical_scroll_top().item_ix;

        // Its triangle folds A1: A1a goes, and the page does not move.
        click(cx, "fold-section-1");
        assert_eq!(listed(cx), ["A", "A1", "A2", "B", "B1"]);
        assert_eq!(
            reading.logical_scroll_top().item_ix,
            top,
            "folding is not going"
        );
        // Reading in A1a: the folded A1 is marked for it.
        cx.update(|window, cx| smep.update(cx, |this, cx| this.jump_to_heading(2, window, cx)));
        draw(cx);
        let marked = cx.read(|cx| {
            let this = smep.read(cx);
            crate::outline::shown_for(
                &this.tab().headings,
                &this.outline_rows(),
                this.current_heading(cx).unwrap(),
            )
        });
        assert_eq!(marked, Some(1));
        // A folds over it; unfolding A shows A1 still folded.
        click(cx, "fold-section-0");
        assert_eq!(listed(cx), ["A", "B", "B1"]);
        click(cx, "fold-section-0");
        assert_eq!(listed(cx), ["A", "A1", "A2", "B", "B1"]);

        // An edit above keeps the fold with its section.
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| this.set_editing(true, window, cx));
        });
        let source = editor(&smep, cx);
        let before = cx.read(|cx| source.read(cx).value());
        type_text(&source, &format!("# New\n\n{before}"), cx);
        cx.executor().advance_clock(PREVIEW_DEBOUNCE);
        cx.run_until_parked();
        draw(cx);
        assert_eq!(listed(cx), ["New", "A", "A1", "A2", "B", "B1"]);

        // The depth: one level, then two, then all; saved.
        click(cx, "outline-depth-1");
        assert_eq!(listed(cx), ["New", "A", "B"]);
        assert!(
            std::fs::read_to_string(dir.path("settings.toml"))
                .unwrap()
                .contains("outline_depth = 1")
        );
        click(cx, "outline-depth-2");
        assert_eq!(listed(cx), ["New", "A", "A1", "A2", "B", "B1"]);
        click(cx, "outline-depth-6");
        assert_eq!(listed(cx), ["New", "A", "A1", "A2", "B", "B1"]);
        // Unfolded, A1a is back (A1 is the third heading now).
        click(cx, "fold-section-2");
        assert_eq!(listed(cx), ["New", "A", "A1", "A1a", "A2", "B", "B1"]);

        // The folds are the tab's: a new tab starts with none.
        cx.simulate_keystrokes(&primary("t"));
        draw(cx);
        assert!(cx.read(|cx| smep.read(cx).tab().folded.is_empty()));

        // A fold in a tab emptied again does not reach the file opened in it.
        let fresh = editor(&smep, cx);
        type_text(&fresh, "# A\n\n## A1\n", cx);
        cx.executor().advance_clock(PREVIEW_DEBOUNCE);
        cx.run_until_parked();
        cx.update(|_, cx| smep.update(cx, |this, cx| this.toggle_section(0, cx)));
        assert_eq!(listed(cx), ["A"]);
        type_text(&fresh, "", cx);
        cx.run_until_parked();
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| {
                assert!(this.tab().is_pristine());
                let document = Document {
                    path: None,
                    text: "# A\n\n## A1\n".into(),
                    format: PreviewFormat::Markdown,
                    origin: None,
                };
                this.place(document, window, cx);
            })
        });
        cx.executor().advance_clock(PREVIEW_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(listed(cx), ["A", "A1"]);
    }
    #[gpui_kit::test]
    fn ctrl_s_reaches_the_save_action(cx: &mut TestAppContext) {
        let dir = TempDir::new("keys");
        let path = dir.path("keys.md");
        std::fs::write(&path, "").unwrap();
        let (smep, cx) = open_document(cx, Document::read(path.clone()).unwrap());
        let editor = editor(&smep, cx);
        cx.update(|window, cx| editor.update(cx, |state, cx| state.focus(window, cx)));
        draw(cx);
        type_text(&editor, "typed", cx);
        assert!(dirty(&smep, cx));

        let save = if cfg!(target_os = "macos") {
            "cmd-s"
        } else {
            "ctrl-s"
        };
        cx.simulate_keystrokes(save);
        cx.run_until_parked();

        assert!(!dirty(&smep, cx));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "typed");
    }

    #[cfg(not(target_os = "macos"))]
    #[gpui_kit::test]
    fn ctrl_end_and_ctrl_home_jump_across_the_document(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "first\nsecond\nthird");
        let editor = editor(&smep, cx);
        cx.update(|window, cx| editor.update(cx, |state, cx| state.focus(window, cx)));
        draw(cx);

        cx.simulate_keystrokes("ctrl-end");
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| editor.read(cx).cursor()),
            "first\nsecond\nthird".len()
        );

        cx.simulate_keystrokes("ctrl-home");
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| editor.read(cx).cursor()), 0);

        cx.simulate_keystrokes("ctrl-shift-end");
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| editor.read(cx).selected_range()),
            0.."first\nsecond\nthird".len()
        );
    }

    #[gpui_kit::test]
    fn a_slash_on_an_empty_line_opens_the_menu_and_escape_closes_it(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "");
        let editor = editor(&smep, cx);
        cx.update(|window, cx| editor.update(cx, |state, cx| state.focus(window, cx)));
        draw(cx);

        cx.simulate_input("/");
        assert!(
            menu_open(&smep, cx),
            "typing / on an empty line opens the menu"
        );

        draw(cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!menu_open(&smep, cx), "escape closes the menu");
        assert_eq!(value(&editor, cx), "/", "escape keeps what was typed");
    }

    #[gpui_kit::test]
    fn a_slash_inside_text_does_not_open_the_menu(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "a");
        let editor = editor(&smep, cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.focus(window, cx);
                state.set_cursor_position(Position::new(0, 1), window, cx);
            });
        });
        draw(cx);

        cx.simulate_input("/");
        assert_eq!(value(&editor, cx), "a/");
        assert!(!menu_open(&smep, cx));
    }

    #[gpui_kit::test]
    fn choosing_the_first_entry_replaces_the_line(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "intro\n\nend");
        let editor = editor(&smep, cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.focus(window, cx);
                state.set_cursor_position(Position::new(1, 0), window, cx);
            });
        });
        draw(cx);

        cx.update(|window, cx| smep.update(cx, |this, cx| this.open_insert_menu(window, cx)));
        assert!(menu_open(&smep, cx));
        draw(cx);

        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();

        assert_eq!(value(&editor, cx), "intro\n# \nend");
        assert_eq!(cx.read(|cx| editor.read(cx).cursor()), "intro\n# ".len());
        assert!(!menu_open(&smep, cx), "the menu closes after a choice");
        assert_eq!(
            cx.read(|cx| smep.read(cx).tab().source.to_string()),
            "intro\n# \nend",
            "the preview sees the inserted block"
        );
    }

    #[gpui_kit::test]
    fn a_click_below_the_text_opens_the_menu_at_the_end(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "one\ntwo");
        let editor = editor(&smep, cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.focus(window, cx);
                state.set_cursor_position(Position::new(0, 0), window, cx);
            });
        });
        draw(cx);
        let (input, last) = cx.read(|cx| {
            let state = editor.read(cx);
            let len = state.text().len();
            (
                state.input_bounds(),
                state
                    .range_to_bounds(&(len..len))
                    .expect("the last line is on screen"),
            )
        });
        assert!(
            input.bottom() > last.bottom() + px(40.),
            "room below the text"
        );

        // On the text: the editor's own click, no menu.
        mouse_down(
            cx,
            MouseButton::Left,
            f32::from(last.left()) + 4.,
            f32::from(last.top()) + 4.,
        );
        assert!(!menu_open(&smep, cx));

        // Well below it: cursor to the end, menu open.
        mouse_down(
            cx,
            MouseButton::Left,
            f32::from(last.left()) + 4.,
            f32::from(input.bottom()) - 10.,
        );
        assert!(
            menu_open(&smep, cx),
            "a click below the text opens the menu"
        );
        assert_eq!(cx.read(|cx| editor.read(cx).cursor()), "one\ntwo".len());
    }

    #[gpui_kit::test]
    fn right_click_in_the_editor_opens_the_context_menu(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "one\ntwo");
        let editor = editor(&smep, cx);
        cx.update(|window, cx| editor.update(cx, |state, cx| state.focus(window, cx)));
        draw(cx);
        let first = cx.read(|cx| editor.read(cx).range_to_bounds(&(0..0)).unwrap());

        // Down then up: the editor opens its context menu on release.
        let (x, y) = (f32::from(first.left()) + 4., f32::from(first.top()) + 4.);
        mouse_down(cx, MouseButton::Right, x, y);
        cx.simulate_event(gpui_kit::MouseUpEvent {
            button: MouseButton::Right,
            position: point(px(x), px(y)),
            modifiers: Default::default(),
            click_count: 1,
        });
        cx.run_until_parked();
        draw(cx);
        cx.run_until_parked();

        assert!(menu_open(&smep, cx), "right-click opens smep's menu");
        assert!(!cx.read(|cx| {
            smep.read(cx)
                .menu
                .as_ref()
                .unwrap()
                .menu
                .read(cx)
                .is_empty()
        }));
    }

    #[gpui_kit::test]
    fn right_click_on_the_preview_picks_a_theme_and_saves_it(cx: &mut TestAppContext) {
        let dir = TempDir::new("theme");
        let settings = Settings {
            preview_theme: PreviewTheme::System,
            path: Some(dir.path("settings.toml")),
            ..Settings::default()
        };
        let document = Document {
            path: None,
            text: "# T".into(),
            format: PreviewFormat::Markdown,
            origin: None,
        };
        let (smep, cx) = open_with(cx, document, settings);
        draw(cx);
        let editor = editor(&smep, cx);
        let preview_x = f32::from(cx.read(|cx| editor.read(cx).input_bounds().right())) + 60.;

        mouse_down(cx, MouseButton::Right, preview_x, 200.);
        assert!(
            menu_open(&smep, cx),
            "right-click on the preview opens the theme menu"
        );
        draw(cx);

        // The themes are tiles, four a row: `down` selects the first,
        // System (the current one), then Book, Book Dark, Paper along it.
        cx.simulate_keystrokes("down right right right enter");
        cx.run_until_parked();

        assert_eq!(
            cx.read(|cx| smep.read(cx).preview_theme()),
            PreviewTheme::Paper
        );
        // The picker stays to try another; Escape puts it away.
        assert!(menu_open(&smep, cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!menu_open(&smep, cx));
        assert!(
            std::fs::read_to_string(dir.path("settings.toml"))
                .unwrap()
                .contains("preview_theme = \"paper\"")
        );
    }

    #[gpui_kit::test]
    fn inserting_on_a_line_with_text_adds_a_line_below(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "text\nnext");
        let editor = editor(&smep, cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(0, 2), window, cx);
                insert::insert_block(state, BlockKind::Heading1, window, cx);
            });
        });
        assert_eq!(value(&editor, cx), "text\n# \nnext");
        assert_eq!(cx.read(|cx| editor.read(cx).cursor()), "text\n# ".len());

        let (smep, cx) = open(cx, "a\r\nb");
        let crlf_editor = cx.read(|cx| smep.read(cx).tab().editor.clone());
        cx.update(|window, cx| {
            crlf_editor.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(0, 1), window, cx);
                insert::insert_block(state, BlockKind::Quote, window, cx);
            });
        });
        assert_eq!(value(&crlf_editor, cx), "a\r\n> \r\nb");
        assert_eq!(cx.read(|cx| crlf_editor.read(cx).cursor()), "a\r\n> ".len());
    }

    #[gpui_kit::test]
    fn insert_block_keeps_crlf_line_endings(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "a\r\n\r\nb");
        let editor = editor(&smep, cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(1, 0), window, cx);
                insert::insert_block(state, BlockKind::Heading2, window, cx);
            });
        });

        assert_eq!(value(&editor, cx), "a\r\n## \r\nb");
        assert_eq!(cx.read(|cx| editor.read(cx).cursor()), "a\r\n## ".len());
    }

    #[gpui_kit::test]
    fn multi_line_snippets_put_the_cursor_inside(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "/");
        let editor = editor(&smep, cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(0, 1), window, cx);
                insert::insert_block(state, BlockKind::CodeBlock, window, cx);
            });
        });

        assert_eq!(value(&editor, cx), "```\n\n```");
        assert_eq!(cx.read(|cx| editor.read(cx).cursor()), "```\n".len());
    }

    #[test]
    fn html_files_get_the_html_preview() {
        assert_eq!(
            PreviewFormat::for_path(Path::new("a.html")),
            PreviewFormat::Html
        );
        assert_eq!(
            PreviewFormat::for_path(Path::new("a.HTM")),
            PreviewFormat::Html
        );
        assert_eq!(
            PreviewFormat::for_path(Path::new("a.md")),
            PreviewFormat::Markdown
        );
        assert_eq!(
            PreviewFormat::for_path(Path::new("README")),
            PreviewFormat::Markdown
        );
    }

    /// A window writing with Vim mode on; the source editor has the focus.
    fn open_vim<'a>(
        cx: &'a mut TestAppContext,
        text: &str,
    ) -> (Entity<Smep>, &'a mut VisualTestContext) {
        let (smep, cx) = open_with(
            cx,
            Document {
                path: None,
                text: text.to_string(),
                format: PreviewFormat::Markdown,
                origin: None,
            },
            Settings {
                vim_mode: true,
                ..Settings::default()
            },
        );
        draw(cx);
        (smep, cx)
    }

    fn vim_mode(smep: &Entity<Smep>, cx: &VisualTestContext) -> crate::vim::Mode {
        cx.read(|cx| smep.read(cx).vim.mode())
    }

    fn cursor<M: InputModeKind>(
        editor: &Entity<InputBaseState<M>>,
        cx: &VisualTestContext,
    ) -> usize {
        cx.read(|cx| editor.read(cx).cursor())
    }

    #[gpui_kit::test]
    fn vim_mode_edits_with_commands_and_types_in_insert_mode(cx: &mut TestAppContext) {
        use crate::vim::Mode;
        let (smep, cx) = open_vim(cx, "one two\nthree");
        let editor = editor(&smep, cx);
        assert_eq!(
            vim_mode(&smep, cx),
            Mode::Normal,
            "writing starts in Normal mode"
        );

        // Letters are commands in Normal mode; none reaches the text.
        cx.simulate_keystrokes("x");
        assert_eq!(value(&editor, cx), "ne two\nthree");
        cx.simulate_keystrokes("d w");
        assert_eq!(value(&editor, cx), "two\nthree");
        cx.simulate_keystrokes("q z shift-q");
        assert_eq!(
            value(&editor, cx),
            "two\nthree",
            "unbound keys type nothing"
        );
        cx.simulate_keystrokes("j d d");
        assert_eq!(value(&editor, cx), "two");
        assert!(dirty(&smep, cx), "Vim's edits are the document's");

        // Insert mode types; Escape steps back onto the last character.
        cx.simulate_keystrokes("i h i");
        assert_eq!(vim_mode(&smep, cx), Mode::Insert);
        assert_eq!(value(&editor, cx), "hitwo");
        cx.simulate_keystrokes("escape");
        assert_eq!(vim_mode(&smep, cx), Mode::Normal);
        assert_eq!(cursor(&editor, cx), 1);

        // `u` is the editor's own undo; the cursor lands, nothing selected.
        cx.simulate_keystrokes("u");
        assert_eq!(value(&editor, cx), "two");
        let (start, end) = cx.read(|cx| {
            let range = editor.read(cx).selected_range();
            (range.start, range.end)
        });
        assert_eq!(start, end, "a cursor, not a selection");
        cx.simulate_keystrokes("ctrl-r");
        assert_eq!(value(&editor, cx), "hitwo");

        // Visual mode selects through the editor's selection.
        cx.simulate_keystrokes("0 v right");
        assert_eq!(vim_mode(&smep, cx), Mode::Visual);
        assert_eq!(
            cx.read(|cx| editor.read(cx).selected_text().to_string()),
            "hi"
        );
        cx.simulate_keystrokes("d");
        assert_eq!(value(&editor, cx), "two");
        assert_eq!(vim_mode(&smep, cx), Mode::Normal);

        // `p` puts what `d` took; `.` repeats the put.
        cx.simulate_keystrokes("p .");
        assert_eq!(value(&editor, cx), "thihiwo");
    }

    #[gpui_kit::test]
    fn vim_mode_leaves_the_shortcuts_and_shows_its_mode(cx: &mut TestAppContext) {
        use crate::vim::Mode;
        let (smep, cx) = open_vim(cx, "# A\n\ntext");
        let editor = editor(&smep, cx);

        // The window's shortcuts pass through Normal mode.
        let outline = cx.read(|cx| smep.read(cx).outline_shown());
        cx.simulate_keystrokes(&primary("shift-l"));
        assert_ne!(cx.read(|cx| smep.read(cx).outline_shown()), outline);
        cx.simulate_keystrokes(&primary("2"));
        assert_eq!(value(&editor, cx), "# A\n\ntext", "shortcuts edit nothing");

        // The mode in the corner, the block cursor in Normal mode only.
        draw(cx);
        assert!(cx.debug_bounds("vim-status").is_some());
        assert!(cx.debug_bounds("vim-cursor").is_some());
        let status = |cx: &VisualTestContext| {
            cx.read(|cx| {
                let this = smep.read(cx);
                (this.vim.mode().label(), this.vim.pending_keys())
            })
        };
        cx.simulate_keystrokes("2 d");
        assert_eq!(status(cx), ("NORMAL", "2d".to_string()));
        cx.simulate_keystrokes("escape");
        assert_eq!(status(cx), ("NORMAL", String::new()));
        cx.simulate_keystrokes("a");
        draw(cx);
        assert_eq!(status(cx), ("INSERT", String::new()));
        assert!(
            cx.debug_bounds("vim-cursor").is_none(),
            "Insert mode keeps the caret"
        );

        // Off (from Insert mode): the keys type, and nothing of Vim shows.
        cx.dispatch_action(crate::keymap::ToggleVim);
        assert!(!cx.read(|cx| smep.read(cx).vim_enabled()));
        cx.simulate_keystrokes("x");
        assert_eq!(value(&editor, cx), "#x A\n\ntext");
        draw(cx);
        assert!(cx.debug_bounds("vim-status").is_none());
        assert!(cx.debug_bounds("vim-cursor").is_none());

        // On again: Normal mode, whatever mode it was left in.
        cx.dispatch_action(crate::keymap::ToggleVim);
        assert_eq!(vim_mode(&smep, cx), Mode::Normal);
        cx.simulate_keystrokes("0 x");
        assert_eq!(value(&editor, cx), "x A\n\ntext");
    }

    #[gpui_kit::test]
    fn vim_mode_resets_where_it_should_and_undo_leaves_a_cursor(cx: &mut TestAppContext) {
        use crate::vim::Mode;
        let (smep, cx) = open_vim(cx, "one two three");
        let editor = editor(&smep, cx);

        // The editor's undo selects what it restores; Vim puts a cursor at
        // its start, or the next key would take it for a mouse selection.
        cx.simulate_keystrokes("w d w u");
        assert_eq!(value(&editor, cx), "one two three");
        assert_eq!(vim_mode(&smep, cx), Mode::Normal);
        cx.simulate_keystrokes("x");
        assert_eq!(value(&editor, cx), "one wo three");
        assert_eq!(vim_mode(&smep, cx), Mode::Normal);

        // Writing again starts in Normal mode.
        cx.simulate_keystrokes("i");
        assert_eq!(vim_mode(&smep, cx), Mode::Insert);
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| {
                this.set_editing(false, window, cx);
                this.set_editing(true, window, cx);
            })
        });
        assert_eq!(vim_mode(&smep, cx), Mode::Normal);

        // A command half typed in one editor does not finish in another.
        cx.simulate_keystrokes("d");
        rendered_mode(&smep, cx);
        activate_block(&smep, 0..12, cx);
        let block = active_block(&smep, cx);
        cx.simulate_keystrokes("x");
        assert_eq!(value(&block, cx), "one wo thre", "`x` alone, not `dx`");
    }

    #[gpui_kit::test]
    fn vim_mode_works_in_a_block_and_not_while_reading(cx: &mut TestAppContext) {
        use crate::vim::Mode;
        let (smep, cx) = open_vim(cx, "# Title\n\npara");
        let document = editor(&smep, cx);
        rendered_mode(&smep, cx);
        activate_block(&smep, 9..13, cx);
        let block = active_block(&smep, cx);

        // A block editor takes Vim's keys too.
        cx.simulate_keystrokes("0 x");
        assert_eq!(value(&block, cx), "ara");
        assert_eq!(value(&document, cx), "# Title\n\nara");
        cx.simulate_keystrokes("A !");
        assert_eq!(value(&document, cx), "# Title\n\nara!");

        // Escape leaves Insert mode first; the next one ends the block edit.
        cx.simulate_keystrokes("escape");
        assert_eq!(vim_mode(&smep, cx), Mode::Normal);
        let rendered = cx.read(|cx| smep.read(cx).tab().rendered.clone());
        assert!(cx.read(|cx| rendered.read(cx).active_editor().is_some()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.read(|cx| rendered.read(cx).active_editor().is_none()));

        // Reading: the keys scroll the page, as without Vim mode.
        cx.update(|window, cx| smep.update(cx, |this, cx| this.set_editing(false, window, cx)));
        cx.simulate_keystrokes("x d d");
        assert_eq!(value(&document, cx), "# Title\n\nara!");
    }

    fn vim_prompt_input(smep: &Entity<Smep>, cx: &VisualTestContext) -> Option<Entity<InputState>> {
        cx.read(|cx| {
            smep.read(cx)
                .vim_prompt
                .as_ref()
                .map(|open| open.input.clone())
        })
    }

    fn vim_message(smep: &Entity<Smep>, cx: &VisualTestContext) -> Option<String> {
        cx.read(|cx| smep.read(cx).vim.message().map(str::to_string))
    }

    #[gpui_kit::test]
    fn vim_mode_searches_through_its_command_line(cx: &mut TestAppContext) {
        let (smep, cx) = open_vim(cx, "one 中文 two 中文 two");
        let editor = editor(&smep, cx);

        // `/` opens the command line, focused; typing goes there, not into
        // the document; Enter searches.
        cx.simulate_keystrokes("/");
        draw(cx);
        let input = vim_prompt_input(&smep, cx).expect("the command line is open");
        assert!(cx.update(|window, cx| input.focus_handle(cx).is_focused(window)));
        assert!(cx.debug_bounds("vim-prompt").is_some());
        cx.simulate_keystrokes("t w o");
        assert_eq!(value(&input, cx), "two");
        assert_eq!(value(&editor, cx), "one 中文 two 中文 two");
        cx.simulate_keystrokes("enter");
        assert!(vim_prompt_input(&smep, cx).is_none());
        assert!(cx.update(|window, cx| editor.read(cx).focus_handle(cx).is_focused(window)));
        assert_eq!(cursor(&editor, cx), "one 中文 ".len());
        cx.simulate_keystrokes("n");
        assert_eq!(cursor(&editor, cx), "one 中文 two 中文 ".len());
        cx.simulate_keystrokes("n");
        assert_eq!(cursor(&editor, cx), "one 中文 ".len(), "round the end");
        assert_eq!(
            vim_message(&smep, cx).as_deref(),
            Some("search hit BOTTOM, continuing at TOP")
        );

        // Text from an input method lands in the command line too.
        cx.simulate_keystrokes("0 /");
        let input = vim_prompt_input(&smep, cx).expect("open again");
        type_text(&input, "中文", cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(cursor(&editor, cx), "one ".len());

        // Escape drops it; so does Backspace on an empty line.
        cx.simulate_keystrokes("? x escape");
        assert!(vim_prompt_input(&smep, cx).is_none());
        cx.simulate_keystrokes("/ backspace");
        assert!(vim_prompt_input(&smep, cx).is_none());
        assert_eq!(cursor(&editor, cx), "one ".len(), "nothing moved");
        assert_eq!(value(&editor, cx), "one 中文 two 中文 two");
    }

    #[gpui_kit::test]
    fn vim_mode_shifts_lines_as_the_editors_tab_indents(cx: &mut TestAppContext) {
        let (smep, cx) = open_vim(cx, "a\nb\nc");
        let editor = editor(&smep, cx);

        // `>>` indents as far as Tab does in Insert mode.
        cx.simulate_keystrokes("> > j 0 i tab escape");
        assert_eq!(value(&editor, cx), "  a\n  b\nc");
        assert_eq!(
            crate::vim::SHIFT_WIDTH,
            2,
            "the editor's Tab: gpui's TabSize default"
        );

        // One undo step each; Visual mode takes a count of widths.
        cx.simulate_keystrokes("u");
        assert_eq!(value(&editor, cx), "  a\nb\nc");
        cx.simulate_keystrokes("g g u");
        assert_eq!(value(&editor, cx), "a\nb\nc");
        cx.simulate_keystrokes("shift-v j 2 >");
        assert_eq!(value(&editor, cx), "    a\n    b\nc");
        assert_eq!(cursor(&editor, cx), 4, "on the first non-blank");
        cx.simulate_keystrokes("< j");
        assert_eq!(value(&editor, cx), "  a\n  b\nc");
        cx.simulate_keystrokes(".");
        assert_eq!(value(&editor, cx), "a\nb\nc");
    }

    fn search_marks(
        smep: &Entity<Smep>,
        ix: usize,
        cx: &VisualTestContext,
    ) -> Vec<std::ops::Range<usize>> {
        cx.read(|cx| {
            smep.read(cx).tabs[ix]
                .search_marks
                .as_ref()
                .map_or_else(Vec::new, |marks| marks.get_ranges(cx))
        })
    }

    #[gpui_kit::test]
    fn vim_mode_highlights_the_last_search(cx: &mut TestAppContext) {
        let (smep, cx) = open_vim(cx, "foo bar foo\nfoo");
        assert!(search_marks(&smep, 0, cx).is_empty());
        cx.simulate_keystrokes("/ f o o enter");
        assert_eq!(search_marks(&smep, 0, cx), [0..3, 8..11, 12..15]);
        draw(cx);

        // Typing keeps them in step: a new match shows, a broken one goes.
        cx.simulate_keystrokes("shift-g o f o o escape");
        assert_eq!(search_marks(&smep, 0, cx), [0..3, 8..11, 12..15, 16..19]);
        cx.simulate_keystrokes("g g x");
        assert_eq!(search_marks(&smep, 0, cx), [7..10, 11..14, 15..18]);

        // `:noh` hides them; the next search shows them again.
        cx.simulate_keystrokes(": n o h enter");
        assert!(search_marks(&smep, 0, cx).is_empty());
        cx.simulate_keystrokes("n");
        assert_eq!(search_marks(&smep, 0, cx).len(), 3);

        // `*`: whole words only.
        cx.simulate_keystrokes("g g o f o o b a r escape *");
        assert_eq!(
            search_marks(&smep, 0, cx),
            vec![11..17],
            "foobar, not the bar of line 1"
        );

        // The tab on screen shows them; one left behind drops them, and the
        // one come back finds them again.
        cx.simulate_keystrokes("/ b a r enter");
        let bars = search_marks(&smep, 0, cx);
        assert_eq!(bars.len(), 2);
        cx.update(|window, cx| smep.update(cx, |this, cx| this.new_tab(window, cx)));
        assert!(search_marks(&smep, 0, cx).is_empty());
        cx.update(|window, cx| smep.update(cx, |this, cx| this.activate(0, window, cx)));
        assert_eq!(search_marks(&smep, 0, cx), bars);

        // Vim mode off: none; on again: back, as the search is remembered.
        cx.dispatch_action(crate::keymap::ToggleVim);
        assert!(search_marks(&smep, 0, cx).is_empty());
        cx.dispatch_action(crate::keymap::ToggleVim);
        assert_eq!(search_marks(&smep, 0, cx), bars);
        draw(cx);
    }

    /// Run an Ex command through the command line, typed as an input
    /// method would type it (the test platform shifts no `$` or `=`).
    fn ex_command(smep: &Entity<Smep>, command: &str, cx: &mut VisualTestContext) {
        cx.simulate_keystrokes(":");
        let input = vim_prompt_input(smep, cx).expect("the command line");
        type_text(&input, command, cx);
        cx.simulate_keystrokes("enter");
    }

    #[gpui_kit::test]
    fn vim_mode_substitutes_over_ex_ranges(cx: &mut TestAppContext) {
        let (smep, cx) = open_vim(cx, "a a\nb b\nc");
        let editor = editor(&smep, cx);
        cx.simulate_keystrokes(": s / a / x / g enter");
        assert_eq!(value(&editor, cx), "x x\nb b\nc");
        cx.simulate_keystrokes("u");
        assert_eq!(value(&editor, cx), "a a\nb b\nc", "one undo step");

        // From Visual mode the line starts with `'<,'>`, the caret after it.
        cx.simulate_keystrokes("j shift-v j :");
        let input = vim_prompt_input(&smep, cx).expect("open");
        assert_eq!(value(&input, cx), "'<,'>");
        cx.simulate_keystrokes("s");
        assert_eq!(value(&input, cx), "'<,'>s");
        type_text(&input, "'<,'>s/.$/!/", cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(value(&editor, cx), "a a\nb !\n!");
        assert_eq!(vim_mode(&smep, cx), crate::vim::Mode::Normal);
        let (start, end) = cx.read(|cx| {
            let range = editor.read(cx).selected_range();
            (range.start, range.end)
        });
        assert_eq!(start, end, "the selection ended with Visual mode");
        // The pattern is the last search: highlighted.
        assert_eq!(search_marks(&smep, 0, cx), [2..3, 6..7, 8..9]);

        // Errors show, and change nothing.
        ex_command(&smep, "%s/zzz/y/", cx);
        assert_eq!(
            vim_message(&smep, cx).as_deref(),
            Some("E486: Pattern not found: zzz")
        );
        assert_eq!(value(&editor, cx), "a a\nb !\n!");

        // `:` from Visual mode, then Escape: the selection is gone too, or
        // the next key would take it for a mouse selection.
        cx.simulate_keystrokes("g g v l : escape");
        let (start, end) = cx.read(|cx| {
            let range = editor.read(cx).selected_range();
            (range.start, range.end)
        });
        assert_eq!(start, end);
        cx.simulate_keystrokes("x");
        assert_eq!(
            value(&editor, cx),
            "aa\nb !\n!",
            "one character, as Normal mode"
        );
    }

    #[gpui_kit::test]
    fn vim_mode_set_shows_in_the_editors(cx: &mut TestAppContext) {
        let long = "word ".repeat(300);
        let (smep, cx) = open_vim(cx, &format!("a\n{long}"));
        let editor = editor(&smep, cx);
        let top = |at: usize, cx: &VisualTestContext| {
            cx.read(|cx| editor.read(cx).range_to_bounds(&(at..at)).map(|b| b.top()))
        };
        let left = |cx: &VisualTestContext| {
            cx.read(|cx| editor.read(cx).range_to_bounds(&(0..0)).map(|b| b.left()))
        };
        // Two places 400 bytes apart on the long line: on one row unwrapped.
        let wrapped = |cx: &VisualTestContext| {
            let line = value(&editor, cx).find('\n').expect("two lines") + 1;
            top(line + 400, cx) != top(line, cx)
        };
        draw(cx);
        let plain = left(cx);
        assert!(wrapped(cx), "smep wraps long lines");

        // 'number' and 'wrap' show at once.
        ex_command(&smep, "set nu nowrap", cx);
        draw(cx);
        assert!(left(cx) > plain, "the numbers push the text right");
        assert!(!wrapped(cx));

        // 'shiftwidth': `>` and Tab both, in a tab opened later too.
        ex_command(&smep, "set sw=4", cx);
        cx.simulate_keystrokes("g g > > j 0 i tab escape");
        assert!(value(&editor, cx).starts_with("    a\n    word"));
        cx.update(|window, cx| smep.update(cx, |this, cx| this.new_tab(window, cx)));
        let second = cx.read(|cx| smep.read(cx).tab().editor.clone());
        cx.simulate_keystrokes("i tab escape");
        assert_eq!(value(&second, cx), "    ");

        // Vim mode off: smep's own look; on again: the options are back.
        cx.update(|window, cx| smep.update(cx, |this, cx| this.activate(0, window, cx)));
        cx.dispatch_action(crate::keymap::ToggleVim);
        draw(cx);
        assert_eq!(left(cx), plain);
        assert!(wrapped(cx));
        cx.dispatch_action(crate::keymap::ToggleVim);
        draw(cx);
        assert!(left(cx) > plain);
        assert!(!wrapped(cx));
    }

    #[gpui_kit::test]
    fn vim_mode_highlights_a_file_opened_into_the_blank_tab(cx: &mut TestAppContext) {
        let (smep, cx) = open_vim(cx, "");
        cx.simulate_keystrokes("/ a enter");
        assert!(search_marks(&smep, 0, cx).is_empty(), "nothing to find yet");
        // Opening into the blank tab replaces its text without a change event.
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| {
                this.place(
                    Document {
                        path: None,
                        text: "a b a".into(),
                        format: PreviewFormat::Markdown,
                        origin: None,
                    },
                    window,
                    cx,
                )
            })
        });
        assert_eq!(cx.read(|cx| smep.read(cx).tabs.len()), 1, "loaded in place");
        assert_eq!(search_marks(&smep, 0, cx), [0..1, 4..5]);
    }

    /// Typing with a search highlighted finds its matches again at each
    /// change: on 2 MB with five matches in every line, still quick. (The
    /// text is set, not typed: the test platform lays out a large document
    /// slowly on every frame, highlight or not.)
    #[gpui_kit::test]
    fn vim_mode_highlight_keeps_up_on_a_large_document(cx: &mut TestAppContext) {
        let line = "Some words on a line, and (a bracket) for good measure.\n";
        let text = line.repeat(2 * 1024 * 1024 / line.len());
        let (smep, cx) = open_vim(cx, "a");
        cx.simulate_keystrokes("/ a enter");
        let editor = editor(&smep, cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| state.set_value(text.clone(), window, cx))
        });
        let matches = text.matches('a').count();
        let started = std::time::Instant::now();
        cx.update(|_, cx| {
            smep.update(cx, |this, cx| {
                let id = this.tab().id;
                this.sync_search_marks(Some(id), cx);
            })
        });
        let elapsed = started.elapsed();
        eprintln!("{matches} matches found again on 2 MB: {elapsed:?}");
        assert_eq!(search_marks(&smep, 0, cx).len(), matches);
        assert!(elapsed < std::time::Duration::from_secs(2), "{elapsed:?}");
    }

    #[gpui_kit::test]
    fn vim_mode_command_line_closes_when_left(cx: &mut TestAppContext) {
        let (smep, cx) = open_vim(cx, "abc abc");
        let editor = editor(&smep, cx);
        let pending = |cx: &VisualTestContext| cx.read(|cx| smep.read(cx).vim.pending_keys());
        // Focus and blur events reach an active window only.
        cx.update(|window, _| window.activate_window());
        draw(cx);

        // Escape drops the command the line was part of: nothing pending.
        cx.simulate_keystrokes("d /");
        assert_eq!(pending(cx), "d/");
        cx.simulate_keystrokes("escape");
        assert_eq!(pending(cx), "");

        // A click elsewhere (the focus leaving) closes it unrun.
        cx.simulate_keystrokes("/");
        let input = vim_prompt_input(&smep, cx).expect("open");
        type_text(&input, "abc", cx);
        draw(cx);
        cx.update(|window, cx| editor.update(cx, |state, cx| state.focus(window, cx)));
        // Focus changes reach their listeners with the next frame.
        draw(cx);
        assert!(vim_prompt_input(&smep, cx).is_none());
        assert_eq!(pending(cx), "");
        assert_eq!(cursor(&editor, cx), 0, "not searched");

        // Leaving the editor (here: back to reading) closes it too, even with
        // the window inactive (a file opened from outside), when no blur comes.
        cx.simulate_keystrokes(":");
        assert!(vim_prompt_input(&smep, cx).is_some());
        draw(cx);
        cx.deactivate_window();
        assert!(
            vim_prompt_input(&smep, cx).is_some(),
            "another application in front leaves it open"
        );
        cx.update(|window, cx| smep.update(cx, |this, cx| this.set_editing(false, window, cx)));
        assert!(vim_prompt_input(&smep, cx).is_none());
    }

    #[gpui_kit::test]
    fn vim_mode_writes_and_quits_with_ex_commands(cx: &mut TestAppContext) {
        let dir = TempDir::new("vim-ex");
        let first = dir.path("first.md");
        let second = dir.path("second.md");
        std::fs::write(&first, "first").unwrap();
        std::fs::write(&second, "second").unwrap();
        let (smep, cx) = open_with(
            cx,
            Document {
                path: Some(first.clone()),
                text: "first".into(),
                format: PreviewFormat::Markdown,
                origin: None,
            },
            Settings {
                vim_mode: true,
                ..Settings::default()
            },
        );
        draw(cx);
        let count = |cx: &VisualTestContext| cx.read(|cx| smep.read(cx).tab_count());

        // `:w` saves and says so.
        cx.simulate_keystrokes("x : w enter");
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "irst");
        assert!(!dirty(&smep, cx));
        assert_eq!(
            vim_message(&smep, cx).as_deref(),
            Some("\"first.md\" written")
        );
        // Gone with the next key, even one that is the window's shortcut.
        cx.simulate_keystrokes(&primary("shift-l"));
        assert_eq!(vim_message(&smep, cx), None);

        // Two tabs: `:q` refuses while there are changes, `:q!` does not.
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| {
                this.add_documents(
                    vec![Document {
                        path: Some(second.clone()),
                        text: "second".into(),
                        format: PreviewFormat::Markdown,
                        origin: None,
                    }],
                    window,
                    cx,
                );
                this.activate(1, window, cx);
            })
        });
        draw(cx);
        cx.simulate_keystrokes("x : q enter");
        assert_eq!(count(cx), 2);
        assert_eq!(
            vim_message(&smep, cx).as_deref(),
            Some("E37: No write since last change (add ! to override)")
        );
        // (The test platform types no `!` for Shift+1: the line is set.)
        cx.simulate_keystrokes(":");
        let input = vim_prompt_input(&smep, cx).expect("the command line is open");
        type_text(&input, "q!", cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(count(cx), 1);
        assert_eq!(
            std::fs::read_to_string(&second).unwrap(),
            "second",
            "discarded"
        );

        // `:wq` writes, then closes; here it is the last tab, so the window.
        draw(cx);
        cx.simulate_keystrokes("x : w q enter");
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "rst");
        assert!(cx.windows().is_empty(), "the last tab closed the window");
    }

    // ---- Themes that dress the window, and the effects ----

    fn markdown(text: &str) -> Document {
        Document {
            path: None,
            text: text.to_string(),
            format: PreviewFormat::Markdown,
            origin: None,
        }
    }

    fn hex(colour: gpui_kit::Hsla) -> String {
        crate::theme::hex(colour)
    }

    /// Draw, deliver what waits for the next frame (tests have no frame
    /// loop), and draw what that changed.
    fn frame(cx: &mut VisualTestContext) {
        draw(cx);
        cx.update(|window, cx| window.simulate_next_frame(cx));
        draw(cx);
    }

    fn shown(selector: &'static str, cx: &mut VisualTestContext) -> bool {
        frame(cx);
        cx.debug_bounds(selector).is_some()
    }

    fn set_effect(smep: &Entity<Smep>, effect: Effect, on: bool, cx: &mut VisualTestContext) {
        cx.update(|_, cx| smep.update(cx, |this, cx| this.set_effect(effect, on, cx)));
    }

    fn set_theme(smep: &Entity<Smep>, theme: PreviewTheme, cx: &mut VisualTestContext) {
        cx.update(|_, cx| smep.update(cx, |this, cx| this.set_preview_theme(theme, cx)));
    }

    fn gradient_accent(cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| {
            let primary = &cx.theme().tokens.primary;
            primary.background != gpui_kit::Background::from(primary.color)
        })
    }

    /// A long document with three headings, read.
    const SECTIONS: &str = "# One\n\npara\n\n## Two\n\npara\n\n## Three\n\npara\n";

    fn long_sections() -> String {
        let filler = "Some text in a paragraph.\n\n".repeat(30);
        format!("# One\n\n{filler}## Two\n\n{filler}## Three\n\n{filler}")
    }

    #[gpui_kit::test]
    fn a_new_theme_dresses_the_window_and_an_old_one_keeps_paper(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(
            cx,
            markdown(SECTIONS),
            Settings {
                effects: Effects {
                    crossfade: false,
                    ..Effects::default()
                },
                ..Settings::default()
            },
        );
        draw(cx);
        let paper = cx.update(|_, cx| hex(cx.theme().background));
        assert!(!gradient_accent(cx), "Paper's accent is one colour");

        for theme in [
            PreviewTheme::Aurora,
            PreviewTheme::MistGlass,
            PreviewTheme::Ink,
        ] {
            set_theme(&smep, theme, cx);
            let palette = theme.palette().unwrap();
            let (background, foreground, dark) = cx.update(|_, cx| {
                let t = cx.theme();
                (hex(t.background), hex(t.foreground), t.mode.is_dark())
            });
            assert_eq!(background, hex(palette.background), "{theme:?}");
            assert_eq!(foreground, hex(palette.foreground), "{theme:?}");
            assert_eq!(dark, palette.dark, "{theme:?}");
            // Ink is the one new theme without a second accent.
            assert_eq!(gradient_accent(cx), palette.accent2.is_some(), "{theme:?}");
        }
        // An old theme: Paper's window again, its own page.
        set_theme(&smep, PreviewTheme::Sepia, cx);
        assert_eq!(cx.update(|_, cx| hex(cx.theme().background)), paper);
        assert!(!gradient_accent(cx));

        // Without the accents' effect the new theme's accent is one colour.
        set_theme(&smep, PreviewTheme::NeonDusk, cx);
        assert!(gradient_accent(cx));
        set_effect(&smep, Effect::Accents, false, cx);
        assert!(!gradient_accent(cx));
        let palette = cx.update(|_, cx| smep.read(cx).palette(cx));
        assert_eq!((palette.accent2, palette.glow), (None, false));
    }

    #[gpui_kit::test]
    fn a_theme_fades_in_and_ends_on_the_theme(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(cx, markdown(SECTIONS), Settings::default());
        draw(cx);
        let paper = cx.update(|_, cx| hex(cx.theme().background));
        set_theme(&smep, PreviewTheme::Phosphor, cx);
        let target = hex(PreviewTheme::Phosphor.palette().unwrap().background);
        // At first the colours are still the last theme's.
        assert_eq!(cx.update(|_, cx| hex(cx.theme().background)), paper);
        cx.executor().advance_clock(motion::FADE / 2);
        cx.run_until_parked();
        let half = cx.update(|_, cx| hex(cx.theme().background));
        assert!(half != paper && half != target, "half way: {half}");
        assert!(cx.read(|cx| smep.read(cx).fade.is_some()));
        cx.executor().advance_clock(motion::FADE);
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| hex(cx.theme().background)), target);
        assert!(cx.read(|cx| smep.read(cx).fade.is_none()));
        assert!(gradient_accent(cx), "the full dress at the end");

        // Re-dressing for something else ends a fade at once.
        set_theme(&smep, PreviewTheme::Blueprint, cx);
        assert!(cx.read(|cx| smep.read(cx).fade.is_some()));
        set_effect(&smep, Effect::Translucent, true, cx);
        assert!(cx.read(|cx| smep.read(cx).fade.is_none()));
        let backdrop_dark = cx.read(|cx| smep.read(cx).system_dark);
        let glass = motion::on_backdrop(PreviewTheme::Blueprint.palette().unwrap(), backdrop_dark);
        let background = cx.update(|_, cx| cx.theme().background);
        assert_eq!(hex(background.opacity(1.)), hex(glass.background));
        assert!(
            (background.a - glass.glass).abs() < 0.01,
            "{}",
            background.a
        );

        // Reduced motion: the theme at once, no fade.
        cx.update(|_, cx| cx.set_reduce_motion(true));
        set_theme(&smep, PreviewTheme::Aurora, cx);
        assert!(cx.read(|cx| smep.read(cx).fade.is_none()));
        // Crossfade off: the same.
        cx.update(|_, cx| cx.set_reduce_motion(false));
        set_effect(&smep, Effect::Crossfade, false, cx);
        set_theme(&smep, PreviewTheme::Ink, cx);
        assert!(cx.read(|cx| smep.read(cx).fade.is_none()));
    }

    #[gpui_kit::test]
    fn translucency_turns_the_window_to_glass_and_back(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(cx, markdown(SECTIONS), Settings::default());
        draw(cx);
        let opaque = gpui_kit::WindowBackgroundAppearance::Opaque;
        assert_eq!(cx.read(|cx| smep.read(cx).backdrop), opaque);
        set_effect(&smep, Effect::Translucent, true, cx);
        draw(cx);
        assert_eq!(cx.read(|cx| smep.read(cx).backdrop), super::BLUR);
        assert!(cx.update(|_, cx| cx.theme().background.a) < 1.);
        set_effect(&smep, Effect::Translucent, false, cx);
        draw(cx);
        assert_eq!(cx.read(|cx| smep.read(cx).backdrop), opaque);
        assert_eq!(cx.update(|_, cx| cx.theme().background.a), 1.);
    }

    #[gpui_kit::test]
    fn the_cursor_glows_and_its_line_is_lit(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "one\ntwo\nthree");
        draw(cx);
        assert!(shown("caret-glow", cx));
        assert!(shown("line-band", cx));
        let band = cx.debug_bounds("line-band").unwrap();
        let glow = cx.debug_bounds("caret-glow").unwrap();
        assert!(band.size.width > glow.size.width * 10., "the whole line");
        set_effect(&smep, Effect::CaretGlow, false, cx);
        assert!(!shown("caret-glow", cx));
        assert!(shown("line-band", cx));
        set_effect(&smep, Effect::LineGlide, false, cx);
        assert!(!shown("line-band", cx));
        // One back on after the cursor moved while the other stayed on: on
        // the new line at once, not sliding in from the old one.
        for (effect, selector, old) in [
            (Effect::CaretGlow, "caret-glow", glow),
            (Effect::LineGlide, "line-band", band),
        ] {
            set_effect(&smep, Effect::CaretGlow, true, cx);
            set_effect(&smep, Effect::LineGlide, true, cx);
            // Back to the first line (keys every platform reads alike).
            cx.simulate_keystrokes("up up");
            cx.executor().advance_clock(motion::LINE_GLIDE);
            assert_eq!(
                shown(selector, cx).then(|| cx.debug_bounds(selector).unwrap()),
                Some(old)
            );
            set_effect(&smep, effect, false, cx);
            frame(cx);
            cx.simulate_keystrokes("down down");
            frame(cx);
            set_effect(&smep, effect, true, cx);
            assert!(shown(selector, cx), "{selector}");
            let now = cx.debug_bounds(selector).unwrap();
            assert!(now.top() > old.top(), "{selector} on the new line");
            cx.executor().advance_clock(motion::LINE_GLIDE);
            frame(cx);
            assert_eq!(
                cx.debug_bounds(selector).unwrap(),
                now,
                "{selector} already there"
            );
        }
        set_effect(&smep, Effect::LineGlide, false, cx);
        set_effect(&smep, Effect::CaretGlow, false, cx);
        // Reading: no cursor, nothing drawn for it.
        set_effect(&smep, Effect::CaretGlow, true, cx);
        cx.update(|window, cx| smep.update(cx, |this, cx| this.set_editing(false, window, cx)));
        assert!(!shown("caret-glow", cx));
    }

    #[gpui_kit::test]
    fn typing_drops_ink_that_dries(cx: &mut TestAppContext) {
        let (smep, cx) = open(cx, "");
        draw(cx);
        cx.simulate_input("ab");
        assert!(shown("ink-drop", cx));
        let drops = cx.read(|cx| smep.read(cx).ink.len());
        assert!((1..=motion::INK_DROPS).contains(&drops), "{drops}");
        // Another tab: the ink stays with the page it was dropped on.
        cx.simulate_keystrokes(&primary("t"));
        assert!(!shown("ink-drop", cx), "gone with its tab");
        cx.simulate_keystrokes(&primary("w"));
        cx.simulate_input("ab");
        assert!(shown("ink-drop", cx));
        cx.executor().advance_clock(motion::INK);
        assert!(!shown("ink-drop", cx), "dried");
        // Many keys: never more than the cap at once.
        cx.simulate_input(&"x".repeat(motion::INK_DROPS * 2));
        draw(cx);
        assert!(cx.read(|cx| smep.read(cx).ink.len()) <= motion::INK_DROPS);
        // Off, or reduced motion: none.
        cx.executor().advance_clock(motion::INK);
        set_effect(&smep, Effect::Ink, false, cx);
        cx.simulate_input("c");
        assert!(!shown("ink-drop", cx));
        set_effect(&smep, Effect::Ink, true, cx);
        cx.update(|_, cx| cx.set_reduce_motion(true));
        cx.simulate_input("d");
        assert!(!shown("ink-drop", cx));
        assert_eq!(
            value(&editor(&smep, cx), cx).len(),
            "ab".len() * 2 + motion::INK_DROPS * 2 + "cd".len()
        );
    }

    #[gpui_kit::test]
    fn a_jump_flashes_the_heading_then_fades(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(cx, markdown(&long_sections()), Settings::default());
        draw(cx);
        cx.update(|window, cx| smep.update(cx, |this, cx| this.jump_to_heading(2, window, cx)));
        draw(cx);
        assert!(shown("jump-flash", cx));
        let flash = cx.debug_bounds("jump-flash").unwrap();
        let block = cx.read(|cx| {
            let tab = smep.read(cx).tab();
            let list = tab.preview.read(cx).list_state();
            list.bounds_for_item(tab.headings[2].block).unwrap()
        });
        assert_eq!(flash.top(), block.top(), "over the heading");
        cx.executor().advance_clock(motion::FLASH);
        assert!(!shown("jump-flash", cx));
        set_effect(&smep, Effect::JumpFlash, false, cx);
        cx.update(|window, cx| smep.update(cx, |this, cx| this.jump_to_heading(0, window, cx)));
        assert!(!shown("jump-flash", cx));
    }

    #[gpui_kit::test]
    fn the_outline_marks_the_section_and_a_bar_shows_the_way_through(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(cx, markdown(&long_sections()), Settings::default());
        draw(cx);
        assert!(shown("outline-marker", cx));
        assert!(shown("progress-bar", cx));
        let start = cx.debug_bounds("progress-bar").unwrap().size.width;
        let marker = cx.debug_bounds("outline-marker").unwrap();
        cx.update(|window, cx| smep.update(cx, |this, cx| this.jump_to_heading(2, window, cx)));
        // The marker glides down to the third row, the bar grows.
        frame(cx);
        cx.executor().advance_clock(motion::MARKER_GLIDE);
        frame(cx);
        let moved = cx.debug_bounds("outline-marker").unwrap();
        assert!(moved.top() > marker.top(), "{moved:?} below {marker:?}");
        let later = cx.debug_bounds("progress-bar").unwrap().size.width;
        assert!(later > start, "{later:?} > {start:?}");
        set_effect(&smep, Effect::OutlineFollow, false, cx);
        assert!(!shown("outline-marker", cx));
        assert!(!shown("progress-bar", cx));
        // Back on after a jump elsewhere: the marker is on the section at
        // once, not sliding in from where it was.
        cx.update(|window, cx| smep.update(cx, |this, cx| this.jump_to_heading(0, window, cx)));
        frame(cx);
        set_effect(&smep, Effect::OutlineFollow, true, cx);
        frame(cx);
        frame(cx);
        assert_eq!(cx.debug_bounds("outline-marker").unwrap(), marker);
    }

    #[gpui_kit::test]
    fn a_heading_under_the_pointer_shows_its_anchor(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(cx, markdown(&long_sections()), Settings::default());
        draw(cx);
        let block = cx.read(|cx| {
            let tab = smep.read(cx).tab();
            let list = tab.preview.read(cx).list_state();
            list.bounds_for_item(tab.headings[0].block).unwrap()
        });
        cx.simulate_mouse_move(block.center(), None, Default::default());
        assert!(shown("heading-anchor", cx));
        let anchor = cx.debug_bounds("heading-anchor").unwrap();
        assert!(anchor.right() <= block.left(), "left of the text");
        assert_eq!(anchor.top(), block.top());
        // A click on it goes to the heading.
        cx.simulate_click(anchor.center(), Default::default());
        draw(cx);
        assert_eq!(cx.read(|cx| smep.read(cx).current_heading(cx)), Some(0));
        // Off the headings, or the effect off: none.
        set_effect(&smep, Effect::HeadingAnchors, false, cx);
        cx.simulate_mouse_move(block.center(), None, Default::default());
        assert!(!shown("heading-anchor", cx));
    }

    /// Where the first heading's block is painted.
    fn first_block_top(smep: &Entity<Smep>, cx: &mut VisualTestContext) -> gpui_kit::Pixels {
        cx.read(|cx| {
            let tab = smep.read(cx).tab();
            let list = tab.preview.read(cx).list_state();
            list.bounds_for_item(tab.headings[0].block).unwrap().top()
        })
    }

    #[gpui_kit::test]
    fn a_page_rises_into_place_when_shown(cx: &mut TestAppContext) {
        for on in [true, false] {
            let (smep, cx) = open_reading(
                cx,
                markdown(SECTIONS),
                Settings {
                    effects: Effects {
                        page_entrance: on,
                        ..Effects::default()
                    },
                    ..Settings::default()
                },
            );
            draw(cx);
            let first = first_block_top(&smep, cx);
            cx.executor().advance_clock(motion::PAGE_IN);
            frame(cx);
            let settled = first_block_top(&smep, cx);
            let risen = first - settled;
            if on {
                assert!(
                    (risen - motion::PAGE_RISE).abs() < gpui_kit::px(1.),
                    "risen {risen:?}"
                );
            } else {
                assert_eq!(risen, gpui_kit::px(0.));
            }
        }
    }

    #[gpui_kit::test]
    fn the_active_tab_is_edged_in_the_themes_gradient(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(
            cx,
            markdown(SECTIONS),
            Settings {
                preview_theme: PreviewTheme::Aurora,
                ..Settings::default()
            },
        );
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| {
                this.add_documents(vec![markdown("# Second")], window, cx)
            })
        });
        let gradients = |cx: &mut VisualTestContext| {
            frame(cx);
            cx.update(|window, _| {
                window
                    .painted_quads()
                    .iter()
                    .filter(|quad| quad.background.as_solid().is_none())
                    .map(|quad| (quad.bounds.origin.y.0, quad.bounds.size.height.0))
                    .collect::<Vec<_>>()
            })
        };
        // Scene bounds are in scaled pixels.
        let scale = cx.update(|window, _| window.scale_factor());
        let with = gradients(cx);
        set_effect(&smep, Effect::Accents, false, cx);
        let without = gradients(cx);
        // The gradients the accents add that are lines (the seal and the
        // swatch take it too).
        let mut edges: Vec<_> = with
            .iter()
            .filter(|q| !without.contains(q) && q.1 / scale <= 2.)
            .collect();
        edges.dedup();
        assert_eq!(edges.len(), 1, "{with:?} / {without:?}");
        let top = edges[0].0 / scale;
        // Along the top of the active tab, in the tab row under the bar.
        assert!(
            top >= f32::from(super::TITLE_BAR) && top < f32::from(super::TITLE_BAR) + 38.,
            "the active tab's top edge: {top}"
        );
    }

    #[gpui_kit::test]
    fn the_effects_take_degenerate_documents(cx: &mut TestAppContext) {
        let many: String = (0..600).map(|i| format!("## H{i}\n\ntext\n\n")).collect();
        let html = Document {
            path: None,
            text: "<h1>Title</h1><p>text</p>".to_string(),
            format: PreviewFormat::Html,
            origin: None,
        };
        let documents = vec![
            markdown(""),
            markdown("plain text, no heading"),
            markdown("# only"),
            html,
            markdown(&many),
        ];
        let count = documents.len();
        let (smep, cx) = open_reading(cx, markdown(""), Settings::default());
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| this.add_documents(documents, window, cx))
        });
        for ix in 1..=count {
            cx.update(|window, cx| smep.update(cx, |this, cx| this.activate(ix, window, cx)));
            frame(cx);
            let headings = cx.read(|cx| smep.read(cx).tab().headings.len());
            if headings > 0 {
                let last = headings - 1;
                cx.update(|window, cx| {
                    smep.update(cx, |this, cx| this.jump_to_heading(last, window, cx))
                });
            }
            cx.simulate_mouse_move(point(px(600.), px(200.)), None, Default::default());
            cx.executor().advance_clock(motion::FLASH);
            frame(cx);
            let fits = headings < 2;
            if fits {
                assert!(
                    cx.debug_bounds("progress-bar").is_none(),
                    "#{ix}: it all fits"
                );
            }
            cx.update(|window, cx| smep.update(cx, |this, cx| this.set_editing(true, window, cx)));
            cx.simulate_input("x");
            frame(cx);
            cx.update(|window, cx| smep.update(cx, |this, cx| this.set_editing(false, window, cx)));
        }
    }

    #[gpui_kit::test]
    fn every_effect_off_draws_nothing_extra(cx: &mut TestAppContext) {
        let (smep, cx) = open_with(
            cx,
            markdown(&long_sections()),
            Settings {
                effects: Effects::NONE,
                ..Settings::default()
            },
        );
        draw(cx);
        cx.simulate_input("x");
        cx.update(|window, cx| smep.update(cx, |this, cx| this.jump_to_heading(1, window, cx)));
        for selector in [
            "caret-glow",
            "line-band",
            "ink-drop",
            "jump-flash",
            "outline-marker",
            "progress-bar",
            "heading-anchor",
        ] {
            assert!(!shown(selector, cx), "{selector}");
        }
    }

    #[test]
    fn titles_show_the_name_and_a_dirty_marker() {
        assert_eq!(Smep::title_for(None, false), "Untitled — smep");
        assert_eq!(
            Smep::title_for(Some(Path::new("/x/a.md")), true),
            "● a.md — smep"
        );
    }

    // The title bar and smep's own menus.

    fn center_of(selector: &'static str, cx: &mut VisualTestContext) -> (f32, f32) {
        draw(cx);
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is drawn"));
        (f32::from(bounds.center().x), f32::from(bounds.center().y))
    }

    fn press(selector: &'static str, cx: &mut VisualTestContext) {
        let (x, y) = center_of(selector, cx);
        mouse_down(cx, MouseButton::Left, x, y);
        draw(cx);
    }

    fn point_at(selector: &'static str, cx: &mut VisualTestContext) {
        let (x, y) = center_of(selector, cx);
        cx.simulate_mouse_move(point(px(x), px(y)), None, Default::default());
        draw(cx);
    }

    fn keys(keys: &str, cx: &mut VisualTestContext) {
        cx.simulate_keystrokes(keys);
        draw(cx);
    }

    fn open_kind(smep: &Entity<Smep>, cx: &VisualTestContext) -> Option<super::MenuKind> {
        cx.read(|cx| smep.read(cx).open_kind())
    }

    /// The entry selected in the innermost menu open.
    fn selected(smep: &Entity<Smep>, cx: &VisualTestContext) -> Option<String> {
        cx.read(|cx| {
            let mut menu = smep.read(cx).menu.as_ref()?.menu.clone();
            while let Some(sub) = menu.read(cx).submenu().cloned() {
                menu = sub;
            }
            menu.read(cx)
                .selected_label()
                .map(|label| label.to_string())
        })
    }

    #[gpui_kit::test]
    fn the_title_bar_is_taller_and_draws_its_own_window_controls(cx: &mut TestAppContext) {
        let (_smep, cx) = open_reading(cx, markdown("# T"), Settings::default());
        draw(cx);
        // The bar's content, over the hairline along its foot.
        let bar = cx
            .debug_bounds("title-bar")
            .expect("the title bar is drawn");
        assert_eq!(bar.top(), px(0.));
        assert_eq!(bar.bottom() + px(1.), super::TITLE_BAR);
        let close = cx.debug_bounds("window-close");
        if cfg!(target_os = "windows") {
            let close = close.expect("Windows' controls are drawn");
            assert_eq!(close.size.width, super::WINDOW_CONTROL);
            assert_eq!(close.size.height, bar.size.height, "the bar's full height");
        }
    }

    #[gpui_kit::test]
    fn the_menu_bar_opens_switches_and_closes_from_its_buttons(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(cx, markdown("# T"), Settings::default());
        // The pointer alone opens nothing.
        point_at("menu-edit", cx);
        assert_eq!(open_kind(&smep, cx), None);

        press("menu-file", cx);
        assert_eq!(open_kind(&smep, cx), Some(super::MenuKind::File));
        // Under its button, clear of the bar.
        let button = cx.debug_bounds("menu-file").unwrap();
        let at = cx.read(|cx| smep.read(cx).menu.as_ref().unwrap().position);
        assert_eq!(at, point(button.left(), super::TITLE_BAR));

        point_at("menu-edit", cx);
        assert_eq!(
            open_kind(&smep, cx),
            Some(super::MenuKind::Edit),
            "the pointer switches"
        );
        press("menu-edit", cx);
        assert_eq!(open_kind(&smep, cx), None, "a second press closes");

        // A press anywhere else closes it (and goes on to what is there).
        press("menu-view", cx);
        assert_eq!(open_kind(&smep, cx), Some(super::MenuKind::View));
        mouse_down(cx, MouseButton::Left, 700., 500.);
        assert_eq!(open_kind(&smep, cx), None);

        // Escape closes it too, the focus back on the page being read.
        press("menu-file", cx);
        let held = cx.update(|window, cx| smep.read(cx).reading_focus.is_focused(window));
        assert!(!held, "the menu has the keys while open");
        keys("escape", cx);
        assert_eq!(open_kind(&smep, cx), None);
        let focused = cx.update(|window, cx| smep.read(cx).reading_focus.is_focused(window));
        assert!(focused);
    }

    #[gpui_kit::test]
    fn the_arrows_go_along_the_menu_bar(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(cx, markdown("# T"), Settings::default());
        press("menu-file", cx);
        assert_eq!(
            selected(&smep, cx),
            None,
            "a menu opened by the pointer selects nothing"
        );
        keys("right", cx);
        assert_eq!(open_kind(&smep, cx), Some(super::MenuKind::Edit));
        assert_eq!(selected(&smep, cx).as_deref(), Some("Undo"));
        keys("left left", cx);
        assert_eq!(
            open_kind(&smep, cx),
            Some(super::MenuKind::View),
            "round past File"
        );
        assert_eq!(selected(&smep, cx).as_deref(), Some("Read"));
        keys("escape", cx);
        assert_eq!(open_kind(&smep, cx), None);

        // With the bar turned off from View, View stays where it is.
        press("menu-view", cx);
        keys("up up", cx);
        assert_eq!(selected(&smep, cx).as_deref(), Some("Menu Bar"));
        keys("enter", cx);
        assert!(!cx.read(|cx| smep.read(cx).menu_bar_shown()));
        keys("left", cx);
        assert_eq!(open_kind(&smep, cx), Some(super::MenuKind::View));
    }

    #[gpui_kit::test]
    fn a_switch_keeps_its_menu_open_and_a_command_closes_it(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(cx, markdown("# T"), Settings::default());
        press("menu-edit", cx);
        // Up from nothing: the last entry, Vim Mode.
        keys("up", cx);
        assert_eq!(selected(&smep, cx).as_deref(), Some("Vim Mode"));
        keys("enter", cx);
        assert!(cx.read(|cx| smep.read(cx).vim_enabled()));
        assert_eq!(open_kind(&smep, cx), Some(super::MenuKind::Edit));
        keys("space", cx);
        assert!(!cx.read(|cx| smep.read(cx).vim_enabled()), "and back");
        keys("escape", cx);

        // New Tab goes to the window as its key would, and the menu closes.
        press("menu-file", cx);
        keys("down enter", cx);
        assert_eq!(cx.read(|cx| smep.read(cx).tabs.len()), 2);
        assert_eq!(open_kind(&smep, cx), None);
    }

    #[gpui_kit::test]
    fn an_editing_command_closes_its_menu_and_lands_in_the_editor(cx: &mut TestAppContext) {
        let (smep, cx) = open_with(cx, markdown("# T"), Settings::default());
        let editor = editor(&smep, cx);
        type_text(&editor, "# T\nmore", cx);
        press("menu-edit", cx);
        // Undo: nothing about it closes menus but the menu itself.
        keys("down enter", cx);
        assert_eq!(open_kind(&smep, cx), None);
        assert_eq!(value(&editor, cx), "# T");
        let focused = cx.update(|window, cx| editor.read(cx).focus_handle(cx).is_focused(window));
        assert!(focused, "the focus back in the editor");
    }

    #[gpui_kit::test]
    fn the_view_menus_segments_set_the_mode_layout_and_width(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(cx, markdown("# T"), Settings::default());
        press("menu-view", cx);
        keys("down", cx);
        assert_eq!(selected(&smep, cx).as_deref(), Some("Read"));
        keys("right enter", cx);
        assert!(cx.read(|cx| smep.read(cx).is_editing()), "Write");
        assert_eq!(
            open_kind(&smep, cx),
            Some(super::MenuKind::View),
            "still open"
        );

        // Down keeps the column: Write is over Split.
        keys("down", cx);
        assert_eq!(selected(&smep, cx).as_deref(), Some("Split"));
        keys("left enter", cx);
        assert_eq!(cx.read(|cx| smep.read(cx).layout()), ViewMode::Source);

        keys("down right right enter", cx);
        assert_eq!(cx.read(|cx| smep.read(cx).text_width()), TextWidth::Wide);
        assert_eq!(open_kind(&smep, cx), Some(super::MenuKind::View));

        // Up to the mode again: Rendered over Wide, Write over Rendered.
        keys("up up", cx);
        assert_eq!(selected(&smep, cx).as_deref(), Some("Write"));
        keys("left enter", cx);
        assert!(!cx.read(|cx| smep.read(cx).is_editing()), "Read");
        assert_eq!(
            open_kind(&smep, cx),
            Some(super::MenuKind::View),
            "still open"
        );
        keys("escape", cx);
        let focused = cx.update(|window, cx| smep.read(cx).reading_focus.is_focused(window));
        assert!(focused, "the focus on the page being read");
    }

    #[gpui_kit::test]
    fn the_theme_submenu_opens_beside_and_closes_alone(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(cx, markdown("# T"), Settings::default());
        press("menu-view", cx);
        // Read, Source, Narrow, Outline, Theme.
        keys("down down down down down", cx);
        assert_eq!(selected(&smep, cx).as_deref(), Some("Theme"));
        keys("right", cx);
        assert_eq!(selected(&smep, cx).as_deref(), Some("System (Book)"));
        keys("right enter", cx);
        assert_eq!(
            cx.read(|cx| smep.read(cx).preview_theme()),
            PreviewTheme::Book
        );
        keys("escape", cx);
        assert_eq!(
            open_kind(&smep, cx),
            Some(super::MenuKind::View),
            "only the submenu closed"
        );
        assert_eq!(selected(&smep, cx).as_deref(), Some("Theme"));
        keys("escape", cx);
        assert_eq!(open_kind(&smep, cx), None);
    }

    #[gpui_kit::test]
    fn the_swatch_opens_and_closes_the_theme_picker(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(cx, markdown("# T"), Settings::default());
        press("theme-swatch", cx);
        assert_eq!(open_kind(&smep, cx), Some(super::MenuKind::Themes));
        // Its right edge under the swatch's.
        let swatch = cx.debug_bounds("theme-swatch").unwrap();
        let drawn = cx.read(|cx| smep.read(cx).menu.as_ref().unwrap().menu.read(cx).drawn());
        // Right edges together (to the pixel `anchored` rounds to).
        assert!(
            (drawn.right() - swatch.right()).abs() <= px(1.),
            "{drawn:?} {swatch:?}"
        );
        assert!(
            drawn.left() < swatch.left(),
            "it opens leftward, into the window"
        );
        press("theme-swatch", cx);
        assert_eq!(open_kind(&smep, cx), None);
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let (x, y) = center_of(selector, cx);
        cx.simulate_click(point(px(x), px(y)), Default::default());
        draw(cx);
    }

    #[gpui_kit::test]
    fn the_chromes_buttons_do_what_they_show(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(cx, markdown("# T"), Settings::default());
        click("mode-write", cx);
        assert!(cx.read(|cx| smep.read(cx).is_editing()));
        click("mode-read", cx);
        assert!(!cx.read(|cx| smep.read(cx).is_editing()));

        let shown = cx.read(|cx| smep.read(cx).outline_shown());
        click("outline-toggle", cx);
        assert_eq!(cx.read(|cx| smep.read(cx).outline_shown()), !shown);

        // The dot beside the name while the document has unsaved changes.
        assert!(cx.debug_bounds("dirty-dot").is_none());
        type_text(&editor(&smep, cx), "# T\nmore", cx);
        draw(cx);
        assert!(cx.debug_bounds("dirty-dot").is_some());

        // Tabs: + adds one, the × of one closes it.
        cx.update(|window, cx| {
            smep.update(cx, |this, cx| {
                this.add_documents(vec![markdown("# B")], window, cx)
            })
        });
        click("new-tab", cx);
        assert_eq!(cx.read(|cx| smep.read(cx).tabs.len()), 3);
        click("close-tab-2", cx);
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| smep.read(cx).tabs.len()), 2);
    }

    #[gpui_kit::test]
    fn many_tabs_scroll_and_keep_the_one_shown_and_plus_in_view(cx: &mut TestAppContext) {
        let (smep, cx) = open_reading(cx, markdown("# T"), Settings::default());
        let more = (0..40).map(|i| markdown(&format!("# Tab {i}"))).collect();
        cx.update(|window, cx| smep.update(cx, |this, cx| this.add_documents(more, window, cx)));
        cx.update(|window, cx| smep.update(cx, |this, cx| this.activate(40, window, cx)));
        frame(cx);
        frame(cx);
        let width = cx.update(|window, _| window.viewport_size().width);
        let strip = cx.debug_bounds("tab-strip").expect("the tabs are drawn");
        let plus = cx.debug_bounds("new-tab").expect("+ is drawn");
        assert!(
            plus.right() <= width,
            "+ inside the window: {plus:?} of {width:?}"
        );
        assert!(strip.right() <= plus.left());
        // The tabs shrink to make room, to a readable width and no further;
        // then the strip scrolls.
        for name in ["tab-0", "tab-20", "tab-40"] {
            let tab = cx.debug_bounds(name).unwrap();
            let off = (tab.size.width - super::TAB_MIN).abs();
            assert!(off < px(1.), "{name}: {tab:?}, not {:?}", super::TAB_MIN);
        }
        // The last tab's × is shown with it, inside the strip.
        let close = cx
            .debug_bounds("close-tab-40")
            .expect("the tab shown is drawn");
        assert!(
            close.left() >= strip.left() && close.right() <= strip.right(),
            "{close:?} in {strip:?}"
        );
        // Back to the first: it scrolls back into view.
        cx.update(|window, cx| smep.update(cx, |this, cx| this.activate(0, window, cx)));
        frame(cx);
        frame(cx);
        let close = cx.debug_bounds("close-tab-0").unwrap();
        assert!(close.left() >= strip.left(), "{close:?} in {strip:?}");
    }

    #[gpui_kit::test]
    fn a_long_name_in_a_narrow_window_shortens_and_overlaps_nothing(cx: &mut TestAppContext) {
        let folder = "a-folder-with-a-rather-long-name-that-goes-on-and-on";
        let name = "the-notes-from-the-very-long-meeting-about-the-redesign-of-the-window.md";
        let document = Document {
            path: Some(std::env::temp_dir().join(folder).join(name)),
            ..markdown("# T")
        };
        let (_smep, cx) = open_reading(cx, document, Settings::default());
        for width in [1200., 720., f32::from(super::MIN_WINDOW.width)] {
            cx.simulate_resize(gpui_kit::size(px(width), px(500.)));
            frame(cx);
            let bar = cx.debug_bounds("title-bar").unwrap();
            assert!(
                bar.right() <= px(width),
                "{width}: the bar {bar:?} in the window"
            );
            if cfg!(target_os = "windows") {
                let close = cx.debug_bounds("window-close").unwrap();
                assert_eq!(
                    close.right(),
                    px(width),
                    "{width}: close at the window's edge"
                );
            }
            let title = cx.debug_bounds("title").unwrap();
            let outline = cx.debug_bounds("outline-toggle").unwrap();
            let swatch = cx.debug_bounds("theme-swatch").unwrap();
            let view = cx.debug_bounds("menu-view").unwrap();
            assert!(
                swatch.right() <= bar.right(),
                "{width}: swatch {swatch:?} in {bar:?}"
            );
            assert!(
                view.right() <= title.left(),
                "{width}: {view:?} before {title:?}"
            );
            assert!(
                title.right() <= outline.left(),
                "{width}: {title:?} before {outline:?}"
            );
            assert!(
                title.size.width >= px(40.),
                "{width}: some of the name shows"
            );
            let folder = cx.debug_bounds("title-folder").unwrap();
            let name = cx.debug_bounds("title-name").unwrap();
            assert!(
                name.size.width > folder.size.width * 2.,
                "{width}: the folder gives way first: {folder:?} {name:?}"
            );
            for part in ["title-folder", "title-name"] {
                let part = cx.debug_bounds(part).unwrap();
                assert!(
                    part.left() >= title.left() && part.right() <= title.right(),
                    "{width}: {part:?} in {title:?}"
                );
            }
        }
    }
}
