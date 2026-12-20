//! How smep looks.
//!
//! The application itself (editor, title bar, menus) is drawn in Paper:
//! ink on paper, light or dark with the system, the look of dfine-blog's
//! "墨色编辑部" (warm white or near-black paper, grey inks, one accent,
//! cinnabar). They are gpui-kit theme configs in `assets/themes/paper.json`,
//! installed by [`install`]. Six themes (Aurora, Neon Dusk, Phosphor, Mist
//! Glass, Ink, Blueprint) dress the whole window instead: their window is
//! generated from the palette and [`Chrome`] ([`PreviewTheme::chrome_config`])
//! and put on by [`apply_chrome`].
//!
//! The rendered Markdown can wear a look of its own, a [`PreviewTheme`];
//! by default it follows the application's light or dark in Book. A theme
//! is colours set in one of two designs ([`Design`]):
//!
//! - **Book**, a printed book's page: a serif bundled with smep
//!   (Newsreader; CJK text in the system's Song face) a size up, leading
//!   for a reader, a narrower column, quiet headings without marks, code on
//!   a flat tint, quotes behind a hairline.
//! - **Blog**, the blog's article page: its heading scale (a fading rule
//!   under h2, a cinnabar square before h3 and h4), its paragraph gap, code
//!   on a board (a thick frame on light paper, a thin one with a cinnabar
//!   top edge on dark, the language in a cinnabar tab), tables ruled across
//!   with a heavier line under the header, quotes on a wash.
//!
//! The same design dresses the window ([`Palette::page`],
//! [`Palette::text_view_style`]), the exported HTML page and the PDF
//! (`export::stylesheet`, `export::preamble`); the window draws what its
//! renderer has a hook for.

use std::borrow::Cow;
use std::rc::Rc;

use gpui_kit::App;
use gpui_kit::base::text::TextViewStyle;
use gpui_kit::component::{Theme, ThemeConfig, ThemeMode, ThemeRegistry};
use gpui_kit::{
    BoxShadow, FontFallbacks, FontWeight, HighlightStyle, Hsla, Pixels, Rgba, StyleRefinement,
    Styled, hsla, px, relative, rems, rgb,
};
use serde::{Deserialize, Serialize};

use crate::settings::TextWidth;

/// The serif Book is set in, bundled: Newsreader (Production Type, SIL Open
/// Font License, `assets/fonts/Newsreader-OFL.txt`), its static weights cut
/// from the variable font at an optical size of 18.
pub const BOOK_FONT: &str = "Newsreader";

/// The Newsreader faces, for the window ([`install`]) and the PDF.
pub const BOOK_FONTS: [&[u8]; 5] = [
    include_bytes!("../assets/fonts/Newsreader-Regular.ttf"),
    include_bytes!("../assets/fonts/Newsreader-Italic.ttf"),
    include_bytes!("../assets/fonts/Newsreader-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Newsreader-Bold.ttf"),
    include_bytes!("../assets/fonts/Newsreader-BoldItalic.ttf"),
];

/// Where Book finds the glyphs Newsreader lacks (CJK above all): the Song
/// faces of each platform, best first. A name not installed is skipped; past
/// the list the system's own fallback takes over.
pub const BOOK_FALLBACKS: &[&str] = &[
    "Noto Serif SC",
    "Noto Serif CJK SC",
    "Source Han Serif SC",
    "Source Han Serif CN",
    "Songti SC",
    "STSong",
    "SimSun",
];

/// The two application themes, in gpui-kit's JSON theme format.
pub const PAPER_THEMES: &str = include_str!("../assets/themes/paper.json");

/// The theme names in [`PAPER_THEMES`].
pub const PAPER_LIGHT: &str = "Paper";
pub const PAPER_DARK: &str = "Paper Dark";

/// Make Paper the application's light theme and Paper Dark its dark one,
/// and give the text system Book's serif. Call once after `gpui_kit::init`;
/// the window then dresses itself with [`apply_chrome`]: Paper as the
/// system asks, or the window of a theme that has its own.
pub fn install(cx: &mut App) {
    cx.text_system()
        .add_fonts(BOOK_FONTS.iter().map(|&font| Cow::Borrowed(font)).collect())
        .expect("the bundled fonts load");
    let registry = ThemeRegistry::global_mut(cx);
    registry
        .load_themes_from_str(PAPER_THEMES)
        .expect("the bundled theme file is valid");
    let light = registry.themes()[PAPER_LIGHT].clone();
    let dark = registry.themes()[PAPER_DARK].clone();
    let mode = {
        let theme = Theme::global_mut(cx);
        theme.light_theme = light;
        theme.dark_theme = dark;
        theme.mode
    };
    Theme::change(mode, None, cx);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreviewTheme {
    /// Follow the application: Book, light or dark with the system.
    #[default]
    System,
    /// Book's light page, whatever the system says.
    Book,
    /// Book's dark page, whatever the system says.
    BookDark,
    /// Paper's light look, whatever the system says.
    Paper,
    /// Paper's dark look, whatever the system says.
    PaperDark,
    Github,
    Newsprint,
    Night,
    Sepia,
    SolarizedLight,
    SolarizedDark,
    // The themes below dress the whole window, not only the page.
    /// Teal and violet light over a night sky.
    Aurora,
    /// Pink neon and amber over a violet dusk.
    NeonDusk,
    /// A green phosphor terminal, set in monospace.
    Phosphor,
    /// Frosted glass in a morning mist, blue and cyan.
    MistGlass,
    /// Ink on rice paper, a book's page with a cinnabar seal.
    Ink,
    /// White and sky blue on a drafting blue.
    Blueprint,
}

/// Every theme, in menu order.
pub const ALL: [PreviewTheme; 17] = [
    PreviewTheme::System,
    PreviewTheme::Book,
    PreviewTheme::BookDark,
    PreviewTheme::Paper,
    PreviewTheme::PaperDark,
    PreviewTheme::Github,
    PreviewTheme::Newsprint,
    PreviewTheme::Night,
    PreviewTheme::Sepia,
    PreviewTheme::SolarizedLight,
    PreviewTheme::SolarizedDark,
    PreviewTheme::Aurora,
    PreviewTheme::NeonDusk,
    PreviewTheme::Phosphor,
    PreviewTheme::MistGlass,
    PreviewTheme::Ink,
    PreviewTheme::Blueprint,
];

/// The colours and type of one theme, named after the blog's tokens where
/// they differ from the obvious.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// The theme's name, for the comment at the top of a stylesheet.
    pub name: &'static str,
    /// The paper.
    pub background: Hsla,
    /// The ink.
    pub foreground: Hsla,
    /// Soft ink: quotes, the smallest headings.
    pub muted: Hsla,
    /// Faint ink: list markers, the rule under a table's header, the
    /// section break.
    pub faint: Hsla,
    /// The accent: links, the marks before h3 and h4, the code tab.
    pub link: Hsla,
    /// A shade under the paper: the quote's wash.
    pub wash: Hsla,
    /// Inline code's background.
    pub code_background: Hsla,
    /// The code board's surface.
    pub code_surface: Hsla,
    /// The code board's frame.
    pub code_frame: Hsla,
    /// The band along the top of a code board (the surface itself on dark
    /// paper, where the band melts into the board).
    pub code_rail: Hsla,
    /// Hairlines: table rows, the quote's edge, the rule under h2.
    pub border: Hsla,
    /// The body's face in the Blog design; Book is always its serif.
    pub face: Face,
    pub dark: bool,
    /// A second accent the first runs into, where the window draws a
    /// gradient (the progress bar, the outline's marker, the active tab's
    /// underline); `None` for a theme with one accent.
    pub accent2: Option<Hsla>,
    /// Whether the accents glow: a soft light around the code board, the
    /// progress bar and the cursor.
    pub glow: bool,
    /// How much of the paper stays when the window is translucent; the rest
    /// shows the desktop through the system's blur.
    pub glass: f32,
    pub design: Design,
}

/// The face of running text in the Blog design.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    Sans,
    /// Georgia (DejaVu Serif on Linux).
    Serif,
    /// The platform's monospace, a terminal's page.
    Mono,
}

/// A translucent window keeps this much of a light or dark paper, for the
/// themes that set no amount of their own.
const GLASS_LIGHT: f32 = 0.86;
const GLASS_DARK: f32 = 0.8;

/// The monospace face of [`Face::Mono`], one each platform has.
const MONO_FONT: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(target_os = "windows") {
    "Consolas"
} else {
    "DejaVu Sans Mono"
};

/// The type a theme is set in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Design {
    /// A printed book's page: Newsreader with the system's Song face for
    /// CJK, a size up, a narrower column, quiet headings, flat code.
    Book,
    /// dfine-blog's article page: the application's sans at its size, a
    /// rule under h2, code on a framed board.
    Blog,
}

/// Book's body, as a factor of the application's text size: 18 px at 16.
pub const BOOK_SCALE: f32 = 1.125;

/// Book's leading: a reader's page for Chinese as for Latin (Latin alone
/// would take 1.6; CJK text, with no ascenders to space it, wants more).
pub const BOOK_LEADING: f32 = 1.78;

/// Book's heading scale, as a factor of its body size: h1 to h6. Closer
/// steps than the blog's, as a book sets them.
const BOOK_HEADING_SCALE: [f32; 6] = [1.75, 1.32, 1.1, 1.0, 0.92, 0.92];

/// Book's gap between paragraphs, in rems: about one line of its body.
const BOOK_PARAGRAPH_GAP: f32 = 1.1;

/// Book's column widths in ems of its body, narrow to wide: medium is 38
/// CJK characters or about 80 Latin letters a line, a book's measure.
pub const BOOK_MEASURE: [f32; 3] = [32., 38., 50.];

/// The blog's heading scale, as a factor of the body size: h1 to h6.
const HEADING_SCALE: [f32; 6] = [1.62, 1.46, 1.2, 1.02, 0.92, 0.92];

/// The blog's gap between paragraphs, in rems of the body size.
const PARAGRAPH_GAP: f32 = 0.95;

/// Code in blocks, as a factor of the body size.
pub const CODE_SCALE: f32 = 0.85;

/// Code's line height in blocks.
pub const CODE_LEADING: f32 = 1.7;

/// The room between h2's text and the rule under it, in rems.
pub const HEADING_RULE_GAP: f32 = 0.5;

/// The code board's frame, in pixels at 16 px of body text: thick on light
/// paper (a whiteboard's aluminium edge), a hairline on dark.
pub const CODE_FRAME_LIGHT: f32 = 5.;
pub const CODE_FRAME_DARK: f32 = 1.;

/// The cinnabar top edge of a code board on dark paper, in pixels.
pub const CODE_TOP_EDGE: f32 = 2.;

/// The leading of running text: the blog's 1.85, a reader's loose page
/// rather than a dense screen.
pub const READING_LEADING: f32 = 1.85;

/// The least paper either side of the text in the page being read.
pub const PAGE_MARGIN: Pixels = px(48.);

impl PreviewTheme {
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System (Book)",
            Self::Book => "Book",
            Self::BookDark => "Book Dark",
            Self::Paper => "Paper",
            Self::PaperDark => "Paper Dark",
            Self::Github => "GitHub",
            Self::Newsprint => "Newsprint",
            Self::Night => "Night",
            Self::Sepia => "Sepia",
            Self::SolarizedLight => "Solarized Light",
            Self::SolarizedDark => "Solarized Dark",
            Self::Aurora => "Aurora",
            Self::NeonDusk => "Neon Dusk",
            Self::Phosphor => "Phosphor",
            Self::MistGlass => "Mist Glass",
            Self::Ink => "Ink",
            Self::Blueprint => "Blueprint",
        }
    }

    /// The name on the command line and in `settings.toml`.
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Book => "book",
            Self::BookDark => "book-dark",
            Self::Paper => "paper",
            Self::PaperDark => "paper-dark",
            Self::Github => "github",
            Self::Newsprint => "newsprint",
            Self::Night => "night",
            Self::Sepia => "sepia",
            Self::SolarizedLight => "solarized-light",
            Self::SolarizedDark => "solarized-dark",
            Self::Aurora => "aurora",
            Self::NeonDusk => "neon-dusk",
            Self::Phosphor => "phosphor",
            Self::MistGlass => "mist-glass",
            Self::Ink => "ink",
            Self::Blueprint => "blueprint",
        }
    }

    /// The theme called `name` (see [`Self::name`]).
    pub fn parse(name: &str) -> Option<Self> {
        ALL.into_iter().find(|theme| theme.name() == name)
    }

    /// The light theme of the same family: a dark theme's light counterpart,
    /// a light theme itself. A PDF is printed, and print is ink on paper.
    pub fn light(self) -> Self {
        match self {
            Self::System | Self::BookDark => Self::Book,
            Self::PaperDark => Self::Paper,
            Self::Night => Self::Github,
            Self::SolarizedDark => Self::SolarizedLight,
            // The night themes print on the morning's frosted glass, the
            // one light theme of their kind (cool, sans, two accents).
            Self::Aurora | Self::NeonDusk | Self::Phosphor | Self::Blueprint => Self::MistGlass,
            other => other,
        }
    }

    /// The colours the window takes for a theme that dresses it all, past
    /// the page's palette; `None` for a theme that dresses only the page
    /// (the window stays in Paper).
    pub fn chrome(self) -> Option<Chrome> {
        let hex = |value: u32| -> Hsla { rgb(value).into() };
        let (heading, emphasis, code, link, mark, caret) = match self {
            Self::Aurora => (0x7dd3fc, 0xf0abfc, 0xfcd34d, 0x5eead4, 0x5b6b8c, 0x5eead4),
            Self::NeonDusk => (0xff79c6, 0xffd166, 0x7af0ff, 0xff4fa3, 0x7a5a95, 0xffb347),
            Self::Phosphor => (0x39ff88, 0xd4ff7a, 0x00d1ff, 0x7affc1, 0x2f6b45, 0x39ff88),
            Self::MistGlass => (0x3046d6, 0xb0388c, 0x0f7d8c, 0x4f6bff, 0xa3abc0, 0x4f6bff),
            Self::Ink => (0x26241f, 0x7a4a2a, 0x8a5a2b, 0xb5402a, 0xb5402a, 0xb5402a),
            Self::Blueprint => (0xffffff, 0xffd27a, 0x9fe3ff, 0x7cc4ff, 0x6f9fd4, 0xffffff),
            _ => return None,
        };
        Some(Chrome {
            heading: hex(heading),
            emphasis: hex(emphasis),
            code: hex(code),
            link: hex(link),
            mark: hex(mark),
            caret: hex(caret),
        })
    }

    /// The application theme of a theme that dresses the whole window,
    /// made from its palette and [`Self::chrome`] in gpui-kit's theme
    /// format (the keys of `assets/themes/paper.json`).
    pub fn chrome_config(self) -> Option<ThemeConfig> {
        let chrome = self.chrome()?;
        let palette = self.palette()?;
        let value = chrome_json(self.label(), &palette, &chrome);
        Some(serde_json::from_value(value).expect("a generated theme is valid"))
    }

    /// The fixed palette, or `None` for the theme that follows the app.
    pub fn palette(self) -> Option<Palette> {
        let hex = |value: u32| -> Hsla { rgb(value).into() };
        let name = self.label();
        Some(match self {
            Self::System => return None,
            // A book's page on the application's paper: a softer ink than
            // the blog's (serif strokes carry more weight), cinnabar, code
            // and quotes on one flat tint.
            Self::Book => Palette {
                name,
                background: hex(0xf8f7f3),
                foreground: hex(0x26241f),
                muted: hex(0x57534b),
                faint: hex(0x8a867d),
                link: hex(0xc3423f),
                wash: hex(0xf1eee8),
                code_background: hex(0xefece5),
                code_surface: hex(0xf1eee8),
                code_frame: hex(0xf1eee8),
                code_rail: hex(0xf1eee8),
                border: hex(0xe4e1da),
                face: Face::Serif,
                dark: false,
                accent2: None,
                glow: false,
                glass: GLASS_LIGHT,
                design: Design::Book,
            },
            // A book's page in a warm dark, lighter than the window around
            // it, the way a lamp-lit page is: warm ink, the dark paper's
            // brighter cinnabar.
            Self::BookDark => Palette {
                name,
                background: hex(0x1e1c19),
                foreground: hex(0xe3ddd2),
                muted: hex(0xb3ab9e),
                faint: hex(0x8c8579),
                link: hex(0xdd625e),
                wash: hex(0x26231f),
                code_background: hex(0x2a2722),
                code_surface: hex(0x26231f),
                code_frame: hex(0x26231f),
                code_rail: hex(0x26231f),
                border: hex(0x36322b),
                face: Face::Serif,
                dark: true,
                accent2: None,
                glow: false,
                glass: GLASS_DARK,
                design: Design::Book,
            },
            // The blog's light paper (src/styles/tokens.css): ink #1a1a18
            // on #f8f7f3, cinnabar, code on a whiteboard in an aluminium
            // frame under a grey band.
            Self::Paper => Palette {
                name,
                background: hex(0xf8f7f3),
                foreground: hex(0x1a1a18),
                muted: hex(0x5d5b55),
                faint: hex(0x97948c),
                link: hex(0xc3423f),
                wash: hex(0xf1efeb),
                code_background: hex(0xf4f2ee),
                code_surface: hex(0xfdfdfb),
                code_frame: hex(0xcfccc4),
                code_rail: hex(0xeceae4),
                border: hex(0xe4e1da),
                face: Face::Sans,
                dark: false,
                accent2: None,
                glow: false,
                glass: GLASS_LIGHT,
                design: Design::Blog,
            },
            // The blog's dark paper: ink #c1bfba on #121212, a brighter
            // cinnabar so links clear AA, the code board's band melted into
            // the board.
            Self::PaperDark => Palette {
                name,
                background: hex(0x121212),
                foreground: hex(0xc1bfba),
                muted: hex(0xa5a29a),
                faint: hex(0x87837b),
                link: hex(0xdd625e),
                wash: hex(0x171716),
                code_background: hex(0x191918),
                code_surface: hex(0x171716),
                code_frame: hex(0x2b2a28),
                code_rail: hex(0x171716),
                border: hex(0x2b2a28),
                face: Face::Sans,
                dark: true,
                accent2: None,
                glow: false,
                glass: GLASS_DARK,
                design: Design::Blog,
            },
            Self::Github => Palette {
                name,
                background: hex(0xffffff),
                foreground: hex(0x1f2328),
                muted: hex(0x59636e),
                faint: hex(0x818b98),
                link: hex(0x0969da),
                wash: hex(0xf6f8fa),
                code_background: hex(0xf6f8fa),
                code_surface: hex(0xf6f8fa),
                code_frame: hex(0xd1d9e0),
                code_rail: hex(0xeaeef2),
                border: hex(0xd1d9e0),
                face: Face::Sans,
                dark: false,
                accent2: None,
                glow: false,
                glass: GLASS_LIGHT,
                design: Design::Blog,
            },
            Self::Newsprint => Palette {
                name,
                background: hex(0xf3f2ee),
                foreground: hex(0x1f0909),
                muted: hex(0x6a6560),
                faint: hex(0x9a958f),
                link: hex(0x8b3a10),
                wash: hex(0xebeae5),
                code_background: hex(0xe7e6e1),
                code_surface: hex(0xf9f8f5),
                code_frame: hex(0xc9c8c3),
                code_rail: hex(0xe7e6e1),
                border: hex(0xc9c8c3),
                face: Face::Serif,
                dark: false,
                accent2: None,
                glow: false,
                glass: GLASS_LIGHT,
                design: Design::Blog,
            },
            Self::Night => Palette {
                name,
                background: hex(0x363b40),
                foreground: hex(0xd9d9d9),
                muted: hex(0x9aa0a6),
                faint: hex(0x7d848b),
                link: hex(0x7fb2f0),
                wash: hex(0x30353a),
                code_background: hex(0x2b2f33),
                code_surface: hex(0x2e3236),
                code_frame: hex(0x4b5259),
                code_rail: hex(0x2e3236),
                border: hex(0x4b5259),
                face: Face::Sans,
                dark: true,
                accent2: None,
                glow: false,
                glass: GLASS_DARK,
                design: Design::Blog,
            },
            Self::Sepia => Palette {
                name,
                background: hex(0xf4ecd8),
                foreground: hex(0x5b4636),
                muted: hex(0x8b7355),
                faint: hex(0xa8916f),
                link: hex(0x9c5a1e),
                wash: hex(0xede3cb),
                code_background: hex(0xeadfc3),
                code_surface: hex(0xfaf4e6),
                code_frame: hex(0xd0bf98),
                code_rail: hex(0xeadfc3),
                border: hex(0xd9c9a3),
                face: Face::Serif,
                dark: false,
                accent2: None,
                glow: false,
                glass: GLASS_LIGHT,
                design: Design::Blog,
            },
            Self::SolarizedLight => Palette {
                name,
                background: hex(0xfdf6e3),
                foreground: hex(0x586e75),
                muted: hex(0x93a1a1),
                faint: hex(0xa3aea9),
                link: hex(0x268bd2),
                wash: hex(0xf5eedb),
                code_background: hex(0xeee8d5),
                code_surface: hex(0xfffbf0),
                code_frame: hex(0xd6cfb8),
                code_rail: hex(0xeee8d5),
                border: hex(0xd6cfb8),
                face: Face::Sans,
                dark: false,
                accent2: None,
                glow: false,
                glass: GLASS_LIGHT,
                design: Design::Blog,
            },
            Self::SolarizedDark => Palette {
                name,
                background: hex(0x002b36),
                foreground: hex(0x93a1a1),
                muted: hex(0x657b83),
                faint: hex(0x586e75),
                link: hex(0x268bd2),
                wash: hex(0x03313d),
                code_background: hex(0x073642),
                code_surface: hex(0x01303b),
                code_frame: hex(0x0f4a5a),
                code_rail: hex(0x01303b),
                border: hex(0x0f4a5a),
                face: Face::Sans,
                dark: true,
                accent2: None,
                glow: false,
                glass: GLASS_DARK,
                design: Design::Blog,
            },
            // The themes that dress the whole window: the demo's colours
            // (smep-demos/theme-motion.html), the translucent ones there
            // laid over their paper here.
            Self::Aurora => Palette {
                name,
                background: hex(0x0b1020),
                foreground: hex(0xdfe6f5),
                muted: hex(0x8a96b3),
                faint: hex(0x4d5878),
                link: hex(0x5eead4),
                wash: hex(0x111831),
                code_background: hex(0x161d36),
                code_surface: hex(0x070c1d),
                code_frame: hex(0x202637),
                code_rail: hex(0x070c1d),
                border: hex(0x202637),
                face: Face::Sans,
                dark: true,
                accent2: Some(hex(0xa78bfa)),
                glow: true,
                glass: 0.6,
                design: Design::Blog,
            },
            Self::NeonDusk => Palette {
                name,
                background: hex(0x170c24),
                foreground: hex(0xf6e9ff),
                muted: hex(0xb39cc9),
                faint: hex(0x6e5686),
                link: hex(0xff4fa3),
                wash: hex(0x1e1130),
                code_background: hex(0x26163b),
                code_surface: hex(0x10081a),
                code_frame: hex(0x3e1e40),
                code_rail: hex(0x10081a),
                border: hex(0x3e1e40),
                face: Face::Sans,
                dark: true,
                accent2: Some(hex(0xffb347)),
                glow: true,
                glass: 0.64,
                design: Design::Blog,
            },
            Self::Phosphor => Palette {
                name,
                background: hex(0x050a07),
                foreground: hex(0xb8f7c8),
                muted: hex(0x6fa27e),
                faint: hex(0x2f5a3c),
                link: hex(0x39ff88),
                wash: hex(0x08120c),
                code_background: hex(0x0c1c12),
                code_surface: hex(0x020503),
                code_frame: hex(0x0d311c),
                code_rail: hex(0x020503),
                border: hex(0x0d311c),
                face: Face::Mono,
                dark: true,
                accent2: Some(hex(0x00d1ff)),
                glow: true,
                glass: 0.8,
                design: Design::Blog,
            },
            Self::MistGlass => Palette {
                name,
                background: hex(0xf4f6fb),
                foreground: hex(0x1d2433),
                muted: hex(0x556079),
                faint: hex(0x9aa3b8),
                link: hex(0x4f6bff),
                wash: hex(0xeaeef7),
                code_background: hex(0xe6eaf5),
                code_surface: hex(0xfbfcfe),
                code_frame: hex(0xd3d8e6),
                code_rail: hex(0xe6eaf5),
                border: hex(0xdfe2eb),
                face: Face::Sans,
                dark: false,
                accent2: Some(hex(0x00b3c7)),
                glow: true,
                glass: 0.52,
                design: Design::Blog,
            },
            // A book's page in ink: Book's type, the cinnabar of a seal
            // running into the ink.
            Self::Ink => Palette {
                name,
                background: hex(0xf6f3ea),
                foreground: hex(0x26241f),
                muted: hex(0x6b665b),
                faint: hex(0xa59f91),
                link: hex(0xb5402a),
                wash: hex(0xefebe0),
                code_background: hex(0xebe6da),
                code_surface: hex(0xefebe0),
                code_frame: hex(0xefebe0),
                code_rail: hex(0xefebe0),
                border: hex(0xdddad2),
                face: Face::Serif,
                dark: false,
                accent2: Some(hex(0x26241f)),
                glow: false,
                glass: 0.88,
                design: Design::Book,
            },
            Self::Blueprint => Palette {
                name,
                background: hex(0x0c2747),
                foreground: hex(0xe6f1ff),
                muted: hex(0x9cc0e8),
                faint: hex(0x4f7aa8),
                link: hex(0x7cc4ff),
                wash: hex(0x0f2d52),
                code_background: hex(0x12345c),
                code_surface: hex(0x081e38),
                code_frame: hex(0x2d4a70),
                code_rail: hex(0x081e38),
                border: hex(0x2d4a70),
                face: Face::Sans,
                dark: true,
                accent2: Some(hex(0xffffff)),
                glow: true,
                glass: 0.78,
                design: Design::Blog,
            },
        })
    }

    /// The palette to draw with: the fixed one, or the application's own
    /// colours for the theme that follows it.
    pub fn resolve(self, theme: &Theme) -> Palette {
        self.palette().unwrap_or_else(|| Palette::from_app(theme))
    }

    /// The palette a PDF is printed with: the light theme of this family's
    /// colours (print is ink on paper), in this theme's type (Phosphor
    /// prints in Mist Glass's colours, still monospace).
    pub fn print_palette(self) -> Palette {
        let ink = self
            .light()
            .palette()
            .expect("the light theme of a family is a fixed one");
        match self.palette() {
            Some(own) => Palette {
                face: own.face,
                design: own.design,
                ..ink
            },
            None => ink,
        }
    }
}

impl Palette {
    /// The palette of the preview that follows the application: Book or
    /// Book Dark with the mode (Book's light paper is the application's).
    pub fn from_app(theme: &Theme) -> Self {
        let book = if theme.mode.is_dark() {
            PreviewTheme::BookDark
        } else {
            PreviewTheme::Book
        };
        book.palette().expect("Book has a fixed palette")
    }

    /// The body's size for an application text size of `base`.
    pub fn body_size(&self, base: Pixels) -> Pixels {
        match self.design {
            Design::Book => base * BOOK_SCALE,
            Design::Blog => base,
        }
    }

    /// The leading of running text.
    pub fn leading(&self) -> f32 {
        match self.design {
            Design::Book => BOOK_LEADING,
            Design::Blog => READING_LEADING,
        }
    }

    /// The column of text `width` stands for, at a root size of `rem`, or
    /// `None` for the whole pane. Blog measures in rems; Book in ems of its
    /// (larger) body, to a narrower measure.
    pub fn measure(&self, width: TextWidth, rem: Pixels) -> Option<Pixels> {
        match self.design {
            Design::Blog => Some(rem * width.rems()?),
            Design::Book => {
                let step = match width {
                    TextWidth::Narrow => 0,
                    TextWidth::Medium => 1,
                    TextWidth::Wide => 2,
                    TextWidth::Full => return None,
                };
                Some(self.body_size(rem) * BOOK_MEASURE[step])
            }
        }
    }

    /// `page` dressed as this palette's paper for an application text size
    /// of `base`: the paper, the ink, the body's face, size and leading.
    pub fn page<E: Styled>(&self, page: E, base: Pixels) -> E {
        let mut page = page
            .bg(self.background)
            .text_color(self.foreground)
            .text_size(self.body_size(base))
            .line_height(relative(self.leading()));
        if let Some(family) = self.font_family() {
            page = page.font_family(family);
        }
        if self.design == Design::Book {
            page.text_style().font_fallbacks = Some(FontFallbacks::from_fonts(
                BOOK_FALLBACKS.iter().map(|&font| font.into()).collect(),
            ));
        }
        page
    }

    /// The accent, washed out: the code tab's ground, the mark under bold
    /// text on a page.
    pub fn accent_soft(&self) -> Hsla {
        let mut soft = self.link;
        soft.a = if self.dark { 0.15 } else { 0.13 };
        soft
    }

    /// The rich-text style for this palette, for text of `body` size: the
    /// colours, and the design on top of them.
    pub fn text_view_style(&self, body: Pixels) -> TextViewStyle {
        let mut selection = self.link;
        selection.a = 0.3;
        let palette = *self;
        let scale = f32::from(body) / 16.;
        TextViewStyle::default()
            .with_foreground(self.foreground)
            .with_muted_foreground(self.muted)
            .with_link(self.link)
            .with_selection(selection)
            // The code board's surface: the renderer also paints the code
            // tab's corner (`rendered::code_block_actions`) with it.
            .with_code_background(self.code_surface)
            .with_border(self.border)
            .with_inline_code(HighlightStyle {
                background_color: Some(self.code_background),
                color: Some(self.foreground),
                ..Default::default()
            })
            .with_paragraph_gap(rems(match self.design {
                Design::Book => BOOK_PARAGRAPH_GAP,
                Design::Blog => PARAGRAPH_GAP,
            }))
            .with_heading(move |level| palette.heading_style(body, level))
            .with_code_block(self.code_board(body))
            // A table is ruled across, never framed or divided into
            // columns, on the paper (the renderer's default surface is its
            // own theme's, which does not follow a fixed preview theme).
            .with_table(StyleRefinement::default().bg(self.background).border_0())
            // No column lines: the renderer draws them in the cell's border
            // colour (on the slack beside each cell), so that colour is none.
            .with_table_cell(
                StyleRefinement::default()
                    .border_r_0()
                    .border_color(gpui_kit::transparent_black())
                    .px(body * 0.9)
                    .py(body * 0.42),
            )
            // The header row is set heavier over a heavier rule, unfilled.
            .with_table_head(
                StyleRefinement::default()
                    .bg(gpui_kit::transparent_black())
                    .border_b(px(2. * scale))
                    .border_color(self.faint)
                    .text_color(self.foreground)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .with_dark(self.dark)
    }

    /// A fenced code block, with room along its top for the language and
    /// the Copy button. In Book a flat tint with rounded corners. In Blog
    /// the board: on light paper a whiteboard, a thick frame with a faint
    /// shadow and a slightly sunken surface; on dark paper a hairline frame
    /// whose top edge is a line of the accent.
    pub fn code_board(&self, body: Pixels) -> StyleRefinement {
        let scale = f32::from(body) / 16.;
        let tint = StyleRefinement::default()
            .bg(self.code_surface)
            .text_size(body * self.design.code_scale())
            .line_height(relative(CODE_LEADING));
        if self.design == Design::Book {
            return tint
                .pt(body * 1.9)
                .pb(body * 0.95)
                .px(body * 1.1)
                .rounded(px(8. * scale));
        }
        let board = tint
            .border_color(self.code_frame)
            .pt(body * 2.4)
            .pb(body)
            .px(body * 1.2);
        // A theme whose accents glow lights the board from below.
        let glow = self.glow_color().map(|light| {
            BoxShadow::new(px(0.), px(8. * scale), light)
                .blur_radius(px(30. * scale))
                .spread_radius(px(-12. * scale))
        });
        if self.dark {
            let frame = px(CODE_FRAME_DARK * scale);
            let mut shadows =
                vec![BoxShadow::new(px(0.), px(CODE_TOP_EDGE * scale), self.link).inset()];
            shadows.extend(glow);
            board
                .border_t(px(0.))
                .border_r(frame)
                .border_b(frame)
                .border_l(frame)
                .rounded(px(10. * scale))
                .shadow(shadows)
        } else {
            let mut shadows = vec![
                BoxShadow::new(px(0.), px(0.), hsla(0., 0., 0., 0.08)).spread_radius(px(1.)),
                BoxShadow::new(px(0.), px(2. * scale), hsla(60. / 360., 0.04, 0.1, 0.06))
                    .blur_radius(px(8. * scale)),
                BoxShadow::new(px(0.), px(2. * scale), hsla(0., 0., 0., 0.07))
                    .blur_radius(px(6. * scale))
                    .inset(),
            ];
            shadows.extend(glow);
            board
                .border(px(CODE_FRAME_LIGHT * scale))
                .rounded(px(12. * scale))
                .shadow(shadows)
        }
    }

    /// A heading of `level` for text of `body` size: its size on the
    /// design's scale, its weight, its colour (h5 and h6 in the soft ink).
    /// In Book its lines set close; in Blog a hairline runs under h2.
    pub fn heading_style(&self, body: Pixels, level: u8) -> StyleRefinement {
        let size = body * self.design.heading_scale(level);
        let style = StyleRefinement::default()
            .text_size(size)
            .font_weight(self.design.heading_weight(level))
            .text_color(if level >= 5 {
                self.muted
            } else {
                self.foreground
            });
        if self.design == Design::Book {
            return style.line_height(relative(BOOK_HEADING_LEADING));
        }
        if level != 2 {
            return style;
        }
        // The rule sits under the text, and the gap the renderer gives a
        // heading (0.35 of its size) moves below the rule.
        style
            .pb(body * HEADING_RULE_GAP)
            .border_b(px(f32::from(body) / 16.))
            .border_color(self.border)
            .mb(size * 0.35)
    }

    /// The body font family, or `None` to keep the application's.
    pub fn font_family(&self) -> Option<&'static str> {
        if self.design == Design::Book {
            return Some(BOOK_FONT);
        }
        match self.face {
            Face::Sans => None,
            Face::Serif => Some(if cfg!(target_os = "linux") {
                "DejaVu Serif"
            } else {
                "Georgia"
            }),
            Face::Mono => Some(MONO_FONT),
        }
    }

    /// The second accent, or the accent itself in a theme with one.
    pub fn accent_end(&self) -> Hsla {
        self.accent2.unwrap_or(self.link)
    }

    /// The light the accents glow with, or `None` in a theme whose accents
    /// do not glow.
    pub fn glow_color(&self) -> Option<Hsla> {
        self.glow
            .then(|| self.link.opacity(if self.dark { 0.55 } else { 0.4 }))
    }

    /// The palette `amount` of the way from `self` to `to`: every colour
    /// mixed, the rest (type, design, flags) `to`'s.
    pub fn mix(&self, to: &Palette, amount: f32) -> Palette {
        let m = |from: Hsla, to: Hsla| mix(from, to, amount);
        Palette {
            background: m(self.background, to.background),
            foreground: m(self.foreground, to.foreground),
            muted: m(self.muted, to.muted),
            faint: m(self.faint, to.faint),
            link: m(self.link, to.link),
            wash: m(self.wash, to.wash),
            code_background: m(self.code_background, to.code_background),
            code_surface: m(self.code_surface, to.code_surface),
            code_frame: m(self.code_frame, to.code_frame),
            code_rail: m(self.code_rail, to.code_rail),
            border: m(self.border, to.border),
            accent2: to.accent2.map(|end| m(self.accent_end(), end)),
            ..*to
        }
    }
}

/// `amount` of the way from `from` to `to` (0 to 1), mixed in RGB: a mix
/// in HSL would swing through the hues between.
pub fn mix(from: Hsla, to: Hsla, amount: f32) -> Hsla {
    let (a, b) = (Rgba::from(from), Rgba::from(to));
    let t = amount.clamp(0., 1.);
    let lerp = |x: f32, y: f32| x + (y - x) * t;
    Rgba {
        r: lerp(a.r, b.r),
        g: lerp(a.g, b.g),
        b: lerp(a.b, b.b),
        a: lerp(a.a, b.a),
    }
    .into()
}

/// What a theme that dresses the whole window adds to its palette: the
/// colours of the Markdown the editor highlights, and the cursor's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chrome {
    pub heading: Hsla,
    pub emphasis: Hsla,
    /// Code, inline and fenced.
    pub code: Hsla,
    /// A link's text.
    pub link: Hsla,
    /// Markup's marks: a thematic break, list and quote markers.
    pub mark: Hsla,
    pub caret: Hsla,
}

/// A colour as gpui-kit's theme files write it: `#rrggbbaa`.
fn css(colour: Hsla) -> String {
    let alpha = (Rgba::from(colour).a.clamp(0., 1.) * 255.).round() as u8;
    format!("{}{alpha:02x}", hex(colour))
}

/// The title bar's colour of a whole-window theme: a step off the paper.
fn bar_colour(palette: &Palette) -> Hsla {
    if palette.dark {
        mix(palette.background, palette.foreground, 0.04)
    } else {
        palette.wash
    }
}

/// How a theme shows in the theme picker: its window's bar over its paper,
/// its ink, its accent (two where it runs one into another), its type.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Swatch {
    pub bar: Hsla,
    pub paper: Hsla,
    pub ink: Hsla,
    pub accent: Hsla,
    pub accent2: Option<Hsla>,
    pub font: Option<&'static str>,
}

impl PreviewTheme {
    /// The swatch, `system_dark` the system's appearance (which the themes
    /// that dress only the page leave the window, and System the page, to).
    pub fn swatch(self, system_dark: bool) -> Swatch {
        let follow = |light: Self, dark: Self| if system_dark { dark } else { light };
        let palette = self
            .palette()
            .or_else(|| follow(Self::Book, Self::BookDark).palette())
            .expect("Book has a palette");
        let bar = match self.chrome() {
            Some(_) => bar_colour(&palette),
            None => {
                follow(Self::Paper, Self::PaperDark)
                    .palette()
                    .expect("Paper has a palette")
                    .wash
            }
        };
        Swatch {
            bar,
            paper: palette.background,
            ink: palette.foreground,
            accent: palette.link,
            accent2: palette.accent2,
            font: palette.font_family(),
        }
    }
}

/// The application theme of a whole-window theme, in the shape of
/// `assets/themes/paper.json`: the window's colours derived from the
/// palette (bars a step off the paper, the accent for the primary
/// colour, selection and focus), the editor's from `chrome`.
fn chrome_json(name: &str, palette: &Palette, chrome: &Chrome) -> serde_json::Value {
    let c = |colour: Hsla| css(colour);
    let tint = |colour: Hsla, alpha: f32| css(colour.opacity(alpha));
    let (bg, fg, accent) = (palette.background, palette.foreground, palette.link);
    let (wash, border, muted, faint) = (palette.wash, palette.border, palette.muted, palette.faint);
    let bar = bar_colour(palette);
    let popover = if palette.dark {
        mix(bg, fg, 0.07)
    } else {
        gpui_kit::white()
    };
    // The states and the base colours: Paper's on light paper, brighter
    // ones that read on dark.
    let [red, green, blue, yellow, magenta, cyan] = if palette.dark {
        [0xf87171, 0x34d399, 0x60a5fa, 0xfbbf24, 0xf472b6, 0x22d3ee]
    } else {
        [0xc3423f, 0x046641, 0x035fa0, 0x815501, 0xb50165, 0x036470]
    }
    .map(|value| c(rgb(value).into()));
    let on_state = c(if palette.dark { bg } else { gpui_kit::white() });
    let style = |colour: Hsla| serde_json::json!({ "color": c(colour) });
    let colors: serde_json::Map<String, serde_json::Value> = [
        ("background", c(bg)),
        ("foreground", c(fg)),
        ("muted.background", c(wash)),
        ("muted.foreground", c(muted)),
        ("accent.background", c(wash)),
        ("accent.foreground", c(fg)),
        ("border", c(border)),
        ("input.border", c(border)),
        ("ring", tint(accent, 0.5)),
        ("drag.border", c(accent)),
        ("drop_target.background", tint(accent, 0.14)),
        ("caret", c(chrome.caret)),
        ("selection.background", c(accent)),
        ("title_bar.background", c(bar)),
        ("title_bar.border", c(border)),
        ("status_bar.background", c(bar)),
        ("status_bar.border", c(border)),
        ("window.border", c(border)),
        ("popover.background", c(popover)),
        ("popover.foreground", c(fg)),
        ("primary.background", c(accent)),
        ("primary.active.background", c(mix(accent, bg, 0.2))),
        ("primary.hover.background", c(mix(accent, fg, 0.15))),
        ("primary.foreground", c(bg)),
        ("secondary.background", c(wash)),
        ("secondary.active.background", c(border)),
        ("secondary.hover.background", c(mix(wash, border, 0.5))),
        ("secondary.foreground", c(fg)),
        ("link", c(accent)),
        ("link.active", c(mix(accent, fg, 0.2))),
        ("link.hover", c(mix(accent, fg, 0.2))),
        ("list.background", c(bg)),
        ("list.active.background", tint(accent, 0.15)),
        ("list.active.border", c(accent)),
        ("list.even.background", c(wash)),
        ("list.head.background", c(bar)),
        ("list.hover.background", c(wash)),
        ("scrollbar.background", tint(bg, 0.)),
        ("scrollbar.thumb.background", tint(faint, 0.6)),
        ("scrollbar.thumb.hover.background", c(faint)),
        ("skeleton.background", c(wash)),
        ("switch.background", c(border)),
        ("danger.background", red.clone()),
        ("danger.foreground", on_state.clone()),
        ("success.background", green.clone()),
        ("success.foreground", on_state.clone()),
        ("warning.background", yellow.clone()),
        ("warning.foreground", on_state.clone()),
        ("info.background", cyan.clone()),
        ("info.foreground", on_state),
        (
            "overlay",
            if palette.dark {
                "#00000066".to_string()
            } else {
                tint(fg, 0.1)
            },
        ),
        ("base.red", red.clone()),
        ("base.red.light", red),
        ("base.green", green.clone()),
        ("base.green.light", green),
        ("base.blue", blue.clone()),
        ("base.blue.light", blue),
        ("base.yellow", yellow.clone()),
        ("base.yellow.light", yellow),
        ("base.magenta", magenta.clone()),
        ("base.magenta.light", magenta),
        ("base.cyan", cyan.clone()),
        ("base.cyan.light", cyan),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value.into()))
    .collect();
    serde_json::json!({
        "name": name,
        "mode": if palette.dark { "dark" } else { "light" },
        "colors": colors,
        "highlight": {
            "editor.foreground": c(fg),
            "editor.background": c(bg),
            "editor.active_line.background": c(wash),
            "editor.line_number": c(faint),
            "editor.active_line_number": c(fg),
            "editor.invisible": tint(faint, 0.4),
            "syntax": {
                "title": { "color": c(chrome.heading), "font_weight": 600 },
                "emphasis": { "color": c(chrome.emphasis), "font_style": "italic" },
                "emphasis.strong": { "font_weight": 700 },
                "string": style(chrome.code),
                "text.literal": style(chrome.code),
                "text.code.span": style(chrome.code),
                "link_text": style(chrome.link),
                "link_uri": { "color": c(muted), "font_style": "italic" },
                "comment": style(faint),
                "punctuation": style(chrome.mark),
                "keyword": style(palette.accent_end()),
                "function": style(accent),
                "type": style(chrome.code),
                "number": style(chrome.emphasis),
                "constant": style(chrome.emphasis),
                "boolean": style(chrome.emphasis),
                "property": style(fg),
                "variable": style(fg),
                "tag": style(accent),
                "attribute": style(chrome.emphasis)
            }
        }
    })
}

/// Dress the application for `preview`: in the window of a theme that has
/// one ([`PreviewTheme::chrome_config`]), else in Paper, dark when
/// `system_dark` (the system's appearance) says so.
pub fn apply_chrome(preview: PreviewTheme, system_dark: bool, cx: &mut App) {
    let (light, dark, mode) = match preview.chrome_config() {
        Some(config) => {
            let mode = config.mode;
            let config = Rc::new(config);
            (config.clone(), config, mode)
        }
        None => {
            let themes = ThemeRegistry::global(cx).themes();
            let mode = if system_dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
            (
                themes[PAPER_LIGHT].clone(),
                themes[PAPER_DARK].clone(),
                mode,
            )
        }
    };
    {
        let theme = Theme::global_mut(cx);
        theme.light_theme = light;
        theme.dark_theme = dark;
    }
    Theme::change(mode, None, cx);
}

/// Book's headings set their lines close: a heading that wraps stays one
/// block, not two lines a body's leading apart.
const BOOK_HEADING_LEADING: f32 = 1.3;

impl Design {
    /// The size of a heading of `level` as a factor of the body size.
    pub fn heading_scale(self, level: u8) -> f32 {
        let scale = match self {
            Self::Book => BOOK_HEADING_SCALE,
            Self::Blog => HEADING_SCALE,
        };
        scale[usize::from(level.clamp(1, 6)) - 1]
    }

    /// The weight of a heading of `level`: Book's are all semibold (a
    /// serif's bold shouts); the blog's bold to h3, semibold below.
    pub fn heading_weight(self, level: u8) -> FontWeight {
        if self == Self::Blog && level <= 3 {
            FontWeight::BOLD
        } else {
            FontWeight::SEMIBOLD
        }
    }

    /// Code in blocks, as a factor of the body size: smaller in Book, whose
    /// body is a size up.
    pub fn code_scale(self) -> f32 {
        match self {
            Self::Book => BOOK_CODE_SCALE,
            Self::Blog => CODE_SCALE,
        }
    }
}

/// Book's code in blocks, as a factor of its body: 14.4 px at 18.
pub const BOOK_CODE_SCALE: f32 = 0.8;

/// A colour as CSS and Typst write it: `#rrggbb`.
pub fn hex(colour: Hsla) -> String {
    let rgba = Rgba::from(colour);
    let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(rgba.r),
        channel(rgba.g),
        channel(rgba.b)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_system_lacks_a_palette() {
        for theme in ALL {
            assert_eq!(
                theme.palette().is_none(),
                theme == PreviewTheme::System,
                "{theme:?}"
            );
        }
    }

    #[test]
    fn dark_palettes_have_dark_backgrounds() {
        for theme in ALL {
            let Some(palette) = theme.palette() else {
                continue;
            };
            assert_eq!(palette.background.l < 0.5, palette.dark, "{theme:?}");
            assert!(
                (palette.foreground.l - palette.background.l).abs() > 0.4,
                "{theme:?} text must contrast with its background"
            );
        }
    }

    #[test]
    fn names_round_trip_through_kebab_case() {
        for theme in ALL {
            let text = toml::to_string(&Holder { theme }).unwrap();
            let back: Holder = toml::from_str(&text).unwrap();
            assert_eq!(back.theme, theme, "{text}");
        }
        let text = toml::to_string(&Holder {
            theme: PreviewTheme::SolarizedDark,
        })
        .unwrap();
        assert_eq!(text.trim(), r#"theme = "solarized-dark""#);
    }

    #[derive(Serialize, Deserialize)]
    struct Holder {
        theme: PreviewTheme,
    }

    #[test]
    fn book_is_a_books_page() {
        let books: Vec<_> = ALL
            .into_iter()
            .filter_map(PreviewTheme::palette)
            .filter(|palette| palette.design == Design::Book)
            .collect();
        let names: Vec<_> = books.iter().map(|palette| palette.name).collect();
        assert_eq!(names, ["Book", "Book Dark", "Ink"]);
        for palette in books {
            let name = palette.name;
            // Newsreader, CJK from the Song faces, a size up, a reader's
            // leading, a book's measure in ems of that body.
            assert_eq!(palette.font_family(), Some(BOOK_FONT), "{name}");
            assert_eq!(palette.body_size(px(16.)), px(18.));
            assert_eq!(palette.leading(), BOOK_LEADING);
            assert_eq!(
                palette.measure(TextWidth::Medium, px(16.)),
                Some(px(18. * 38.))
            );
            assert_eq!(
                palette.measure(TextWidth::Narrow, px(16.)),
                Some(px(18. * 32.))
            );
            assert_eq!(
                palette.measure(TextWidth::Wide, px(16.)),
                Some(px(18. * 50.))
            );
            assert_eq!(palette.measure(TextWidth::Full, px(16.)), None);
            let mut page = palette.page(gpui_kit::div(), px(16.));
            let text = page.text_style().clone();
            assert_eq!(text.font_size, Some(px(18.).into()), "{name}");
            assert_eq!(text.font_family, Some(BOOK_FONT.into()));
            assert_eq!(
                text.font_fallbacks
                    .as_ref()
                    .map(FontFallbacks::fallback_list),
                Some(
                    &BOOK_FALLBACKS
                        .iter()
                        .map(|&f| f.to_string())
                        .collect::<Vec<_>>()[..]
                )
            );
            assert_eq!(text.line_height, Some(relative(BOOK_LEADING)));

            let style = palette.text_view_style(px(18.));
            assert_eq!(style.paragraph_gap(), rems(BOOK_PARAGRAPH_GAP));
            let heading = |level| style.heading(level);
            assert_eq!(heading(1).text.font_size, Some((px(18.) * 1.75).into()));
            assert_eq!(heading(2).text.font_size, Some((px(18.) * 1.32).into()));
            assert_eq!(heading(6).text.font_size, Some((px(18.) * 0.92).into()));
            for level in 1..=6 {
                // Semibold throughout, close lines, no rule, no mark.
                assert_eq!(heading(level).text.font_weight, Some(FontWeight::SEMIBOLD));
                assert_eq!(
                    heading(level).text.line_height,
                    Some(relative(BOOK_HEADING_LEADING))
                );
                assert_eq!(heading(level).border_widths.bottom, None, "{name} h{level}");
            }
            assert_eq!(heading(5).text.color, Some(palette.muted));
            // Code on a flat tint: no frame, no shadow, a smaller size.
            let board = style.code_block();
            assert_eq!(
                board.background,
                Some(gpui_kit::Fill::Color(palette.code_surface.into()))
            );
            assert_eq!(board.border_widths.top, None, "{name}: no frame");
            assert_eq!(board.border_widths.left, None);
            assert!(board.box_shadow.is_none(), "{name}: no shadow");
            assert_eq!(board.text.font_size, Some((px(18.) * 0.8).into()));
            assert_eq!(board.corner_radii.top_left, Some(px(9.).into()));
        }
        // A Blog palette keeps the application's face, size and measure.
        let paper = PreviewTheme::Paper.palette().unwrap();
        assert_eq!(paper.font_family(), None);
        assert_eq!(paper.body_size(px(16.)), px(16.));
        assert_eq!(paper.leading(), READING_LEADING);
        assert_eq!(
            paper.measure(TextWidth::Medium, px(16.)),
            Some(px(16. * 56.))
        );
        let mut page = paper.page(gpui_kit::div(), px(16.));
        assert_eq!(page.text_style().font_fallbacks, None);
        assert_eq!(page.text_style().font_family, None);
    }

    /// The bundled faces are the five a page needs, one each: what a text
    /// system matches them by is the family name and the OS/2 table's
    /// weight and italic bit. (The test platform's text system resolves any
    /// name, so the files themselves are read here.)
    #[test]
    fn the_bundled_faces_are_newsreaders_five() {
        fn find<'a>(font: &'a [u8], tag: &[u8; 4]) -> Option<&'a [u8]> {
            let u16_at = |at: usize| usize::from(u16::from_be_bytes([font[at], font[at + 1]]));
            let u32_at =
                |at: usize| u32::from_be_bytes(font[at..at + 4].try_into().unwrap()) as usize;
            (0..u16_at(4))
                .map(|ix| 12 + 16 * ix)
                .find(|&record| &font[record..record + 4] == tag)
                .map(|record| &font[u32_at(record + 8)..][..u32_at(record + 12)])
        }
        fn table<'a>(font: &'a [u8], tag: &[u8; 4]) -> &'a [u8] {
            find(font, tag).expect("the table is there")
        }
        // The family as Windows names it (name ID 16, UTF-16BE).
        fn family(font: &[u8]) -> String {
            let name = table(font, b"name");
            let u16_at = |at: usize| usize::from(u16::from_be_bytes([name[at], name[at + 1]]));
            let strings = u16_at(4);
            (0..u16_at(2))
                .map(|ix| 6 + 12 * ix)
                .find(|&record| u16_at(record) == 3 && u16_at(record + 6) == 16)
                .map(|record| {
                    let text = &name[strings + u16_at(record + 10)..][..u16_at(record + 8)];
                    let units: Vec<u16> = text
                        .chunks(2)
                        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                        .collect();
                    String::from_utf16(&units).unwrap()
                })
                .expect("a typographic family name")
        }
        let faces: Vec<(u16, bool)> = BOOK_FONTS
            .iter()
            .map(|font| {
                assert_eq!(family(font), BOOK_FONT);
                let os2 = table(font, b"OS/2");
                let weight = u16::from_be_bytes([os2[4], os2[5]]);
                let italic = os2[63] & 1 == 1;
                (weight, italic)
            })
            .collect();
        assert_eq!(
            faces,
            [
                (400, false),
                (400, true),
                (600, false),
                (700, false),
                (700, true)
            ]
        );
        assert!(
            BOOK_FONTS.iter().all(|font| find(font, b"fvar").is_none()),
            "static faces, not the variable font"
        );
    }

    #[test]
    fn the_blog_type_is_one_design_whatever_the_colours() {
        for theme in ALL {
            let Some(palette) = theme
                .palette()
                .filter(|palette| palette.design == Design::Blog)
            else {
                continue;
            };
            let style = palette.text_view_style(px(16.));
            assert_eq!(style.paragraph_gap(), rems(0.95), "{theme:?}");
            let heading = |level| style.heading(level);
            assert_eq!(
                heading(1).text.font_size,
                Some((px(16.) * 1.62).into()),
                "{theme:?}"
            );
            assert_eq!(heading(2).text.font_size, Some((px(16.) * 1.46).into()));
            assert_eq!(heading(3).text.font_size, Some((px(16.) * 1.2).into()));
            assert_eq!(heading(6).text.font_size, Some((px(16.) * 0.92).into()));
            assert_eq!(
                heading(9).text.font_size,
                Some((px(16.) * 0.92).into()),
                "out of range"
            );
            assert_eq!(heading(1).text.font_weight, Some(FontWeight::BOLD));
            assert_eq!(heading(3).text.font_weight, Some(FontWeight::BOLD));
            assert_eq!(heading(4).text.font_weight, Some(FontWeight::SEMIBOLD));
            // A hairline under h2 only, the gap below moved under it.
            assert_eq!(heading(1).border_widths.bottom, None);
            assert_eq!(heading(2).border_widths.bottom, Some(px(1.).into()));
            assert_eq!(heading(2).border_color, Some(palette.border));
            assert_eq!(heading(2).padding.bottom, Some((px(16.) * 0.5).into()));
            assert_eq!(
                heading(2).margin.bottom,
                Some((px(16.) * 1.46 * 0.35).into())
            );
            assert_eq!(heading(3).border_widths.bottom, None);
            assert_eq!(heading(3).margin.bottom, None);
            assert_eq!(heading(4).text.color, Some(palette.foreground));
            assert_eq!(heading(5).text.color, Some(palette.muted));
            assert_eq!(heading(6).text.color, Some(palette.muted));

            // Code on a board: the surface, the frame's colour, a smaller
            // size, the room for the tab along the top.
            let board = style.code_block();
            assert_eq!(
                board.background,
                Some(gpui_kit::Fill::Color(palette.code_surface.into()))
            );
            assert_eq!(style.code_background(), palette.code_surface);
            assert_eq!(board.border_color, Some(palette.code_frame));
            assert_eq!(board.text.font_size, Some((px(16.) * 0.85).into()));
            assert_eq!(board.padding.top, Some((px(16.) * 2.4).into()));
            // A theme whose accents glow lights the board from below: one
            // shadow more, the last, outside the board, in the accent.
            let shadows = board.box_shadow.as_ref().unwrap();
            let glows = usize::from(palette.glow);
            if let Some(glow) = shadows.last().filter(|_| palette.glow) {
                assert!(!glow.inset, "{theme:?}");
                assert_eq!(Some(glow.color), palette.glow_color());
                assert!(glow.blur_radius > px(0.));
            }
            if palette.dark {
                // A hairline frame, its top edge a line of the accent.
                assert_eq!(board.border_widths.left, Some(px(1.).into()));
                assert_eq!(board.border_widths.top, Some(px(0.).into()));
                assert_eq!(shadows.len(), 1 + glows, "{theme:?}");
                assert!(shadows[0].inset);
                assert_eq!(shadows[0].offset.y, px(2.));
                assert_eq!(shadows[0].color, palette.link, "{theme:?}");
            } else {
                // A whiteboard's thick frame.
                assert_eq!(board.border_widths.top, Some(px(5.).into()));
                assert_eq!(board.corner_radii.top_left, Some(px(12.).into()));
                assert_eq!(shadows.len(), 3 + glows, "{theme:?}");
            }
            assert_eq!(
                style.inline_code().background_color,
                Some(palette.code_background)
            );

            assert_eq!(style.table_cell().border_widths.right, Some(px(0.).into()));
            assert_eq!(
                style.table_cell().border_color,
                Some(gpui_kit::transparent_black()),
                "{theme:?}: no column lines"
            );
            assert_eq!(
                style.table().background,
                Some(gpui_kit::Fill::Color(palette.background.into())),
                "{theme:?}: the table surface is the paper"
            );
            assert_eq!(style.table().border_widths.top, Some(px(0.).into()));
            assert_eq!(
                style.table_head().background,
                Some(gpui_kit::Fill::Color(gpui_kit::transparent_black().into())),
                "{theme:?}: the header row is not filled"
            );
            assert_eq!(style.table_head().border_widths.bottom, Some(px(2.).into()));
            assert_eq!(style.table_head().border_color, Some(palette.faint));
            assert_eq!(style.table_head().text.color, Some(palette.foreground));
            assert_eq!(style.foreground(), palette.foreground);
            assert_eq!(style.link(), palette.link);
            assert_eq!(style.is_dark(), palette.dark);
        }
        // A bigger body scales the headings, the rule and the frame with it.
        let style = PreviewTheme::Paper
            .palette()
            .unwrap()
            .text_view_style(px(32.));
        assert_eq!(
            style.heading(1).text.font_size,
            Some((px(32.) * 1.62).into())
        );
        assert_eq!(style.heading(2).border_widths.bottom, Some(px(2.).into()));
        assert_eq!(style.code_block().border_widths.top, Some(px(10.).into()));
    }

    #[test]
    fn names_parse_and_every_family_prints_light() {
        for theme in ALL {
            assert_eq!(PreviewTheme::parse(theme.name()), Some(theme));
            assert!(!theme.print_palette().dark, "{theme:?} prints on paper");
            if theme.palette().is_some_and(|palette| !palette.dark) {
                assert_eq!(theme.light(), theme, "a light theme is its own print");
            }
        }
        assert_eq!(PreviewTheme::parse("Paper"), None, "names are kebab-case");
        assert_eq!(PreviewTheme::System.light(), PreviewTheme::Book);
        assert_eq!(PreviewTheme::BookDark.light(), PreviewTheme::Book);
        assert_eq!(PreviewTheme::PaperDark.light(), PreviewTheme::Paper);
        assert_eq!(PreviewTheme::Night.light(), PreviewTheme::Github);
        assert_eq!(
            PreviewTheme::SolarizedDark.light(),
            PreviewTheme::SolarizedLight
        );
    }

    #[test]
    fn colours_write_as_the_hex_they_were_read_from() {
        for theme in ALL {
            let Some(palette) = theme.palette() else {
                continue;
            };
            // Faint ink is fainter than soft ink, and soft ink than the ink.
            let distance = |colour: Hsla| (colour.l - palette.background.l).abs();
            assert!(
                distance(palette.faint) < distance(palette.muted)
                    && distance(palette.muted) < distance(palette.foreground),
                "{theme:?}"
            );
            for colour in [
                palette.background,
                palette.foreground,
                palette.muted,
                palette.faint,
                palette.link,
                palette.wash,
                palette.code_background,
                palette.code_surface,
                palette.code_frame,
                palette.code_rail,
                palette.border,
            ] {
                let text = super::hex(colour);
                assert_eq!(text.len(), 7, "{theme:?}: {text}");
                let value = u32::from_str_radix(&text[1..], 16).unwrap();
                assert_eq!(super::hex(hex(value)), text, "{theme:?}: round trip");
            }
        }
        assert_eq!(super::hex(hex(0xf8f7f3)), "#f8f7f3");
        assert_eq!(super::hex(hex(0x121212)), "#121212");
        assert_eq!(super::hex(hex(0xc3423f)), "#c3423f");
    }

    #[test]
    fn the_bundled_theme_file_parses_with_both_looks() {
        let set: gpui_kit::component::ThemeSet = serde_json::from_str(PAPER_THEMES).unwrap();
        let names: Vec<&str> = set.themes.iter().map(|t| t.name.as_ref()).collect();
        assert_eq!(names, [PAPER_LIGHT, PAPER_DARK]);
        assert!(!set.themes[0].mode.is_dark());
        assert!(set.themes[1].mode.is_dark());
        for theme in &set.themes {
            assert!(theme.highlight.is_some(), "{}: syntax colours", theme.name);
            assert_eq!(theme.colors.background.as_deref().map(str::len), Some(7));
        }

        // A misspelt key is silently ignored by the config's deserializer
        // (gpui-kit's own sample theme has a few). Every key written in the
        // file must come back out of the parsed colours, or it did nothing.
        let raw: serde_json::Value = serde_json::from_str(PAPER_THEMES).unwrap();
        for (raw_theme, theme) in raw["themes"].as_array().unwrap().iter().zip(&set.themes) {
            let parsed = serde_json::to_value(&theme.colors).unwrap();
            let parsed = parsed.as_object().unwrap();
            for key in raw_theme["colors"].as_object().unwrap().keys() {
                assert!(
                    parsed.get(key).is_some_and(|v| !v.is_null()),
                    "{}: colour key {key:?} is not one the theme schema knows",
                    theme.name
                );
            }
        }
    }

    #[test]
    fn the_new_themes_dress_every_part_paper_dresses() {
        let raw: serde_json::Value = serde_json::from_str(PAPER_THEMES).unwrap();
        let paper_keys: Vec<&String> = raw["themes"][0]["colors"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        let dressed: Vec<_> = ALL.into_iter().filter(|t| t.chrome().is_some()).collect();
        assert_eq!(
            dressed,
            [
                PreviewTheme::Aurora,
                PreviewTheme::NeonDusk,
                PreviewTheme::Phosphor,
                PreviewTheme::MistGlass,
                PreviewTheme::Ink,
                PreviewTheme::Blueprint
            ]
        );
        for theme in dressed {
            let palette = theme.palette().unwrap();
            let chrome = theme.chrome().unwrap();
            let json = chrome_json(theme.label(), &palette, &chrome);
            let written = json["colors"].as_object().unwrap();
            let config = theme.chrome_config().unwrap();
            assert_eq!(config.name.as_ref(), theme.label());
            assert_eq!(config.mode.is_dark(), palette.dark, "{theme:?}");
            let parsed = serde_json::to_value(&config.colors).unwrap();
            for key in &paper_keys {
                assert!(
                    written.contains_key(*key),
                    "{theme:?} leaves {key} to the default"
                );
            }
            for key in written.keys() {
                assert!(
                    parsed.get(key).is_some_and(|v| !v.is_null()),
                    "{theme:?}: {key:?} is not a key of the theme schema"
                );
            }
            assert_eq!(
                config.colors.background.as_deref(),
                Some(css(palette.background).as_str()),
                "{theme:?}"
            );
            assert!(config.highlight.is_some(), "{theme:?}: syntax colours");
        }
        // The old themes have no window of their own: Paper's.
        assert!(PreviewTheme::Sepia.chrome_config().is_none());
        assert!(PreviewTheme::System.chrome_config().is_none());
    }

    #[gpui_kit::test]
    fn paper_is_the_application_theme_and_book_its_preview(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::{ActiveTheme as _, ThemeMode};
        cx.update(|cx| {
            gpui_kit::init(cx);
            install(cx);
            Theme::change(ThemeMode::Light, None, cx);
            assert_eq!(cx.theme().background, hex(0xf8f7f3));
            assert_eq!(cx.theme().foreground, hex(0x1a1a18));
            assert_eq!(cx.theme().title_bar, hex(0xf1efeb));
            assert_eq!(cx.theme().caret, hex(0xc3423f), "the cursor is cinnabar");
            let heading = cx.theme().highlight_theme.style("title").unwrap();
            assert_eq!(heading.color, Some(hex(0xc3423f)));
            // The preview that follows the application is Book, on the
            // application's own light paper.
            assert_eq!(
                Palette::from_app(cx.theme()),
                PreviewTheme::Book.palette().unwrap()
            );
            assert_eq!(
                PreviewTheme::System.resolve(cx.theme()),
                PreviewTheme::Book.palette().unwrap()
            );
            assert_eq!(
                Palette::from_app(cx.theme()).background,
                cx.theme().background
            );

            Theme::change(ThemeMode::Dark, None, cx);
            assert_eq!(cx.theme().background, hex(0x121212));
            assert_eq!(cx.theme().foreground, hex(0xc1bfba));
            assert_eq!(cx.theme().title_bar, hex(0x171716));
            let heading = cx.theme().highlight_theme.style("title").unwrap();
            assert_eq!(heading.color, Some(hex(0xdd625e)));
            assert_eq!(
                PreviewTheme::System.resolve(cx.theme()),
                PreviewTheme::BookDark.palette().unwrap()
            );
        });
    }

    fn hex(value: u32) -> Hsla {
        rgb(value).into()
    }
}
