//! Actions, their default key bindings, and the native (macOS) menu bar.

use gpui_kit::component::input::{
    Copy, Cut, MoveToEnd, MoveToStart, Paste, Redo, Replace, Search, SelectAll, SelectToEnd,
    SelectToStart, Undo,
};
use gpui_kit::{App, KeyBinding, Menu, MenuItem};

gpui_kit::actions!(
    smep,
    [
        Open,
        Import,
        Save,
        SaveAs,
        ExportPdf,
        ExportHtml,
        MakeDefault,
        Quit,
        ToggleMenuBar,
        ToggleFullscreen,
        ToggleEditing,
        ViewSource,
        ViewSplit,
        ViewRendered,
        ToggleOutline,
        ToggleVim,
        NewTab,
        CloseTab,
        NextTab,
        PreviousTab,
        TextNarrow,
        TextMedium,
        TextWide,
        TextFull
    ]
);

/// The key context of the root view; bindings below apply inside it.
pub const CONTEXT: &str = "Smep";

const MAC: bool = cfg!(target_os = "macos");

/// `keys` after `cmd` on macOS, after `ctrl` elsewhere (gpui binds only
/// `'static` key text).
macro_rules! primary {
    ($keys:literal) => {
        if MAC {
            concat!("cmd-", $keys)
        } else {
            concat!("ctrl-", $keys)
        }
    };
}

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(primary!("o"), Open, Some(CONTEXT)),
        KeyBinding::new(primary!("shift-o"), Import, Some(CONTEXT)),
        KeyBinding::new(primary!("s"), Save, Some(CONTEXT)),
        KeyBinding::new(primary!("shift-s"), SaveAs, Some(CONTEXT)),
        KeyBinding::new(primary!("shift-e"), ExportPdf, Some(CONTEXT)),
        KeyBinding::new(primary!("shift-m"), ToggleMenuBar, Some(CONTEXT)),
        KeyBinding::new(primary!("e"), ToggleEditing, Some(CONTEXT)),
        KeyBinding::new(primary!("1"), ViewSource, Some(CONTEXT)),
        KeyBinding::new(primary!("2"), ViewSplit, Some(CONTEXT)),
        KeyBinding::new(primary!("3"), ViewRendered, Some(CONTEXT)),
        KeyBinding::new(primary!("shift-l"), ToggleOutline, Some(CONTEXT)),
        KeyBinding::new(primary!("t"), NewTab, Some(CONTEXT)),
        KeyBinding::new(primary!("w"), CloseTab, Some(CONTEXT)),
        KeyBinding::new("ctrl-tab", NextTab, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, Some(CONTEXT)),
    ]);

    if MAC {
        cx.bind_keys([
            KeyBinding::new("ctrl-cmd-f", ToggleFullscreen, Some(CONTEXT)),
            KeyBinding::new("cmd-q", Quit, Some(CONTEXT)),
            KeyBinding::new("cmd-shift-]", NextTab, Some(CONTEXT)),
            KeyBinding::new("cmd-shift-[", PreviousTab, Some(CONTEXT)),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("f11", ToggleFullscreen, Some(CONTEXT)),
            KeyBinding::new("ctrl-pagedown", NextTab, Some(CONTEXT)),
            KeyBinding::new("ctrl-pageup", PreviousTab, Some(CONTEXT)),
            // The editor binds Home/End to the line only. Document start/end
            // are Ctrl+Home/End here (macOS has Cmd+Up/Down built in).
            // These fire from the focused editor, which handles the actions.
            KeyBinding::new("ctrl-home", MoveToStart, Some(CONTEXT)),
            KeyBinding::new("ctrl-end", MoveToEnd, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-home", SelectToStart, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-end", SelectToEnd, Some(CONTEXT)),
        ]);
    }
}

/// The application menu bar. macOS shows it at the top of the screen; the
/// other platforms ignore it and use the menu bar drawn in the window.
pub fn native_menus() -> Vec<Menu> {
    vec![
        Menu {
            name: "smep".into(),
            items: vec![MenuItem::action("Quit smep", Quit)],
            disabled: false,
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("New Tab", NewTab),
                MenuItem::action("Open…", Open),
                MenuItem::action("Import as Markdown…", Import),
                MenuItem::action("Save", Save),
                MenuItem::action("Save As…", SaveAs),
                MenuItem::separator(),
                MenuItem::action("Export as PDF…", ExportPdf),
                MenuItem::action("Export as HTML…", ExportHtml),
                MenuItem::separator(),
                MenuItem::action("Open Markdown Files with smep", MakeDefault),
                MenuItem::separator(),
                MenuItem::action("Close Tab", CloseTab),
            ],
            disabled: false,
        },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::action("Undo", Undo),
                MenuItem::action("Redo", Redo),
                MenuItem::separator(),
                MenuItem::action("Cut", Cut),
                MenuItem::action("Copy", Copy),
                MenuItem::action("Paste", Paste),
                MenuItem::action("Select All", SelectAll),
                MenuItem::separator(),
                MenuItem::action("Find", Search),
                MenuItem::action("Replace", Replace),
                MenuItem::separator(),
                MenuItem::action("Vim Mode", ToggleVim),
            ],
            disabled: false,
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Write / Read", ToggleEditing),
                MenuItem::separator(),
                MenuItem::action("Source", ViewSource),
                MenuItem::action("Split", ViewSplit),
                MenuItem::action("Rendered", ViewRendered),
                MenuItem::separator(),
                MenuItem::action("Outline", ToggleOutline),
                MenuItem::submenu(Menu {
                    name: "Text Width".into(),
                    items: vec![
                        MenuItem::action("Narrow", TextNarrow),
                        MenuItem::action("Medium", TextMedium),
                        MenuItem::action("Wide", TextWide),
                        MenuItem::action("Full Width", TextFull),
                    ],
                    disabled: false,
                }),
                MenuItem::action("Next Tab", NextTab),
                MenuItem::action("Previous Tab", PreviousTab),
                MenuItem::action("Toggle Menu Bar", ToggleMenuBar),
                MenuItem::action("Toggle Full Screen", ToggleFullscreen),
            ],
            disabled: false,
        },
    ]
}
