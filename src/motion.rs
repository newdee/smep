//! Motion and light: the effects the window adds to its themes, each one a
//! switch in `settings.toml`, and the small machinery they share — easing,
//! a mark that glides from one place to the next, one theme's colours
//! fading into another's, and the overlays that draw them.
//!
//! An effect that moves something honours reduced motion: under the
//! system's setting (gpui-base reads it into `App::reduce_motion`) it shows
//! where it would end, at once, or not at all where the motion is the point.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::{Theme, ThemeColor, ThemeToken};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Bounds, BoxShadow, ElementId, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Point, Rgba, Styled, anchored, deferred, div, linear_color_stop,
    linear_gradient, point, px, size,
};
use serde::{Deserialize, Serialize};

use crate::theme::{Palette, mix};

/// The effects, in menu order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// A theme change fades the window's colours into the new theme's.
    Crossfade,
    /// The window shows the desktop through the system's blur (Mica on
    /// Windows 11, the vibrancy blur on macOS, the compositor's on Linux).
    Translucent,
    /// Two-colour accents (the active tab's underline, the progress bar,
    /// the outline's marker) and their glow, in a theme that has them.
    Accents,
    /// A soft light around the cursor, gliding after it.
    CaretGlow,
    /// The cursor's line lit, the light sliding along as the cursor moves.
    LineGlide,
    /// A drop of ink spreads from the cursor at each edit.
    Ink,
    /// The outline's marker slides to the section being read, and a bar
    /// along the top shows how far through the document that is.
    OutlineFollow,
    /// A heading jumped to from the outline lights up once.
    JumpFlash,
    /// A page shown (a tab opened, a document loaded) rises into place.
    PageEntrance,
    /// A § beside the heading under the pointer goes to that heading.
    HeadingAnchors,
}

impl Effect {
    pub const ALL: [Self; 10] = [
        Self::Crossfade,
        Self::Translucent,
        Self::Accents,
        Self::CaretGlow,
        Self::LineGlide,
        Self::Ink,
        Self::OutlineFollow,
        Self::JumpFlash,
        Self::PageEntrance,
        Self::HeadingAnchors,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Crossfade => "Fade Between Themes",
            Self::Translucent => "Translucent Window",
            Self::Accents => "Gradient Accents and Glow",
            Self::CaretGlow => "Glowing Cursor",
            Self::LineGlide => "Sliding Line Highlight",
            Self::Ink => "Ink Drops While Typing",
            Self::OutlineFollow => "Outline Follows, Progress Bar",
            Self::JumpFlash => "Flash After a Jump",
            Self::PageEntrance => "Pages Rise Into Place",
            Self::HeadingAnchors => "§ Beside Headings",
        }
    }
}

/// Which effects are on: all but the translucent window, whose look
/// depends on the desktop behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    pub crossfade: bool,
    pub translucent: bool,
    pub accents: bool,
    pub caret_glow: bool,
    pub line_glide: bool,
    pub ink: bool,
    pub outline_follow: bool,
    pub jump_flash: bool,
    pub page_entrance: bool,
    pub heading_anchors: bool,
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            crossfade: true,
            translucent: false,
            accents: true,
            caret_glow: true,
            line_glide: true,
            ink: true,
            outline_follow: true,
            jump_flash: true,
            page_entrance: true,
            heading_anchors: true,
        }
    }
}

impl Effects {
    /// Every effect off: the window as it was before them.
    #[cfg(test)]
    pub const NONE: Self = Self {
        crossfade: false,
        translucent: false,
        accents: false,
        caret_glow: false,
        line_glide: false,
        ink: false,
        outline_follow: false,
        jump_flash: false,
        page_entrance: false,
        heading_anchors: false,
    };

    fn slot(&mut self, effect: Effect) -> &mut bool {
        match effect {
            Effect::Crossfade => &mut self.crossfade,
            Effect::Translucent => &mut self.translucent,
            Effect::Accents => &mut self.accents,
            Effect::CaretGlow => &mut self.caret_glow,
            Effect::LineGlide => &mut self.line_glide,
            Effect::Ink => &mut self.ink,
            Effect::OutlineFollow => &mut self.outline_follow,
            Effect::JumpFlash => &mut self.jump_flash,
            Effect::PageEntrance => &mut self.page_entrance,
            Effect::HeadingAnchors => &mut self.heading_anchors,
        }
    }

    pub fn get(&self, effect: Effect) -> bool {
        let mut copy = *self;
        *copy.slot(effect)
    }

    pub fn set(&mut self, effect: Effect, on: bool) {
        *self.slot(effect) = on;
    }

    /// The palette the window draws `palette` in under these effects:
    /// without accents, one accent and no glow.
    pub fn palette(&self, palette: Palette) -> Palette {
        if self.accents {
            return palette;
        }
        Palette {
            accent2: None,
            glow: false,
            ..palette
        }
    }
}

/// How long a theme change takes to fade in.
pub const FADE: Duration = Duration::from_millis(600);
/// How long the cursor's glow takes to reach a new place.
pub const CARET_GLIDE: Duration = Duration::from_millis(140);
/// How long the line highlight takes to slide to another line.
pub const LINE_GLIDE: Duration = Duration::from_millis(160);
/// How long the outline's marker takes to slide to another section.
pub const MARKER_GLIDE: Duration = Duration::from_millis(380);
/// How long a drop of ink takes to spread and fade.
pub const INK: Duration = Duration::from_millis(520);
/// How long a heading jumped to stays lit.
pub const FLASH: Duration = Duration::from_millis(1100);
/// How long a page takes to rise into place.
pub const PAGE_IN: Duration = Duration::from_millis(450);
/// How far below its place a page starts rising.
pub const PAGE_RISE: Pixels = px(14.);
/// How long a heading's § takes to fade in.
pub const ANCHOR_IN: Duration = Duration::from_millis(200);
/// At most this many drops of ink spread at once.
pub const INK_DROPS: usize = 8;

/// Fast at the start, settling at the end (a cubic ease-out).
pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    1. - (1. - t).powi(3)
}

/// How far through `duration` the time `now` is, from `started`: 0 to 1.
pub fn progress(started: Instant, duration: Duration, now: Instant) -> f32 {
    if duration.is_zero() {
        return 1.;
    }
    let elapsed = now.saturating_duration_since(started);
    (elapsed.as_secs_f32() / duration.as_secs_f32()).min(1.)
}

/// Names what a [`Glide`] marks: the input (by entity) and the place in it
/// (an offset, a line, a heading).
pub type GlideKey = (u64, usize);

/// A mark that glides to where it is sent: the cursor's glow, the line
/// highlight, the outline's marker. Sent to a new place (another key), it
/// glides there from wherever it is. Its place moving under it (the text
/// scrolled or laid out anew, the same key) carries it along at once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glide {
    key: GlideKey,
    from: Bounds<Pixels>,
    to: Bounds<Pixels>,
    started: Instant,
    duration: Duration,
}

impl Glide {
    /// A mark at rest at `at`.
    pub fn new(key: GlideKey, at: Bounds<Pixels>, duration: Duration, now: Instant) -> Self {
        Self {
            key,
            from: at,
            to: at,
            started: now,
            duration,
        }
    }

    /// Send the mark to `to`, which marks `key`; `still` (reduced motion)
    /// puts it there at once.
    pub fn aim(&mut self, key: GlideKey, to: Bounds<Pixels>, still: bool, now: Instant) {
        if key == self.key {
            // The same place, moved: shift the whole glide with it.
            let shift = to.origin - self.to.origin;
            self.from = Bounds::new(self.from.origin + shift, self.from.size);
            self.to = to;
            if still {
                self.from = to;
            }
            return;
        }
        self.from = if still { to } else { self.at(now) };
        self.to = to;
        self.key = key;
        self.started = now;
    }

    /// Where the mark is at `now`.
    pub fn at(&self, now: Instant) -> Bounds<Pixels> {
        let t = ease_out(progress(self.started, self.duration, now));
        let lerp = |a: Pixels, b: Pixels| a + (b - a) * t;
        Bounds::new(
            point(
                lerp(self.from.origin.x, self.to.origin.x),
                lerp(self.from.origin.y, self.to.origin.y),
            ),
            size(
                lerp(self.from.size.width, self.to.size.width),
                lerp(self.from.size.height, self.to.size.height),
            ),
        )
    }

    /// Whether the mark is still on its way at `now`.
    pub fn moving(&self, now: Instant) -> bool {
        self.from != self.to && progress(self.started, self.duration, now) < 1.
    }
}

/// Send the mark in `slot` to `to` (making it there if there is none) and
/// say where it is now.
pub fn glide(
    slot: &mut Option<Glide>,
    key: GlideKey,
    to: Bounds<Pixels>,
    duration: Duration,
    still: bool,
    now: Instant,
) -> Glide {
    let glide = slot.get_or_insert_with(|| Glide::new(key, to, duration, now));
    glide.aim(key, to, still, now);
    *glide
}

/// The window's colours on their way from one theme to the next: the
/// application theme's and the page's, mixed by how far the fade is.
pub struct ThemeFade {
    from: serde_json::Map<String, serde_json::Value>,
    to: serde_json::Map<String, serde_json::Value>,
    from_palette: Palette,
    started: Instant,
}

impl ThemeFade {
    pub fn new(from: &ThemeColor, to: &ThemeColor, from_palette: Palette, now: Instant) -> Self {
        let map = |colors: &ThemeColor| match serde_json::to_value(colors) {
            Ok(serde_json::Value::Object(map)) => map,
            _ => unreachable!("theme colours serialize as a map"),
        };
        Self {
            from: map(from),
            to: map(to),
            from_palette,
            started: now,
        }
    }

    /// How far the fade is at `now`, eased; `None` once it is over.
    pub fn amount(&self, now: Instant) -> Option<f32> {
        let t = progress(self.started, FADE, now);
        (t < 1.).then(|| ease_out(t))
    }

    /// The application's colours `amount` of the way: each colour mixed,
    /// anything else the new theme's.
    pub fn colors(&self, amount: f32) -> ThemeColor {
        let mixed: serde_json::Map<_, _> = self
            .to
            .iter()
            .map(|(key, to)| {
                let from = self.from.get(key);
                let value = match (from.and_then(parse_css), parse_css(to)) {
                    (Some(from), Some(to)) => {
                        serde_json::Value::String(write_css(mix(from, to, amount)))
                    }
                    _ => to.clone(),
                };
                (key.clone(), value)
            })
            .collect();
        serde_json::from_value(serde_json::Value::Object(mixed))
            .expect("mixed theme colours are theme colours")
    }

    /// The page's palette `amount` of the way to `to`.
    pub fn palette(&self, to: &Palette, amount: f32) -> Palette {
        self.from_palette.mix(to, amount)
    }
}

/// A colour as the theme colours serialize it, `#rrggbbaa`.
fn parse_css(value: &serde_json::Value) -> Option<Hsla> {
    let text = value.as_str()?.strip_prefix('#')?;
    if text.len() != 8 {
        return None;
    }
    let channel = |ix: usize| {
        u8::from_str_radix(&text[ix..ix + 2], 16)
            .ok()
            .map(|byte| f32::from(byte) / 255.)
    };
    Some(
        Rgba {
            r: channel(0)?,
            g: channel(2)?,
            b: channel(4)?,
            a: channel(6)?,
        }
        .into(),
    )
}

fn write_css(colour: Hsla) -> String {
    let rgba = Rgba::from(colour);
    let byte = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        byte(rgba.r),
        byte(rgba.g),
        byte(rgba.b),
        byte(rgba.a)
    )
}

/// How much a translucent window's bars keep of the ink: a faint film.
const FILM: f32 = 0.035;

/// Dress the application theme, just applied, for the effects: the
/// accents' gradient on the primary colour (the active tab's underline),
/// and the see-through window (the paper `palette.glass` opaque, the bars
/// a film over it, the editor clear). Leaves the theme alone when neither
/// is on.
pub fn dress(palette: &Palette, effects: &Effects, cx: &mut App) {
    let gradient = palette.accent2.filter(|_| effects.accents);
    if gradient.is_none() && !effects.translucent {
        return;
    }
    Theme::update(cx, |theme| {
        if let Some(end) = gradient {
            let start = theme.colors.primary;
            theme.tokens.primary = ThemeToken::new(
                start,
                linear_gradient(
                    90.,
                    linear_color_stop(start, 0.),
                    linear_color_stop(end, 1.),
                ),
            );
        }
        if effects.translucent {
            let film = theme.colors.foreground.opacity(FILM);
            theme.colors.background = theme.colors.background.opacity(palette.glass);
            theme.colors.title_bar = film;
            theme.colors.tab_bar = film;
            let mut highlight = (*theme.highlight_theme).clone();
            highlight.style.editor_background = Some(gpui_kit::transparent_black());
            theme.highlight_theme = Arc::new(highlight);
        }
    });
}

/// The least glass opacity over a backdrop of the other brightness.
pub const GLASS_AGAINST: f32 = 0.88;

/// The palette over the system's backdrop. The blur behind a translucent
/// window (Mica, vibrancy) is tinted by the system's light or dark mode,
/// not by the theme: a light theme's paper thinly over a dark backdrop goes
/// grey (and a dark one over a light backdrop milky), so there the glass
/// thickens to [`GLASS_AGAINST`].
pub fn on_backdrop(palette: Palette, backdrop_dark: bool) -> Palette {
    if palette.dark == backdrop_dark {
        return palette;
    }
    Palette {
        glass: palette.glass.max(GLASS_AGAINST),
        ..palette
    }
}

/// The page's palette in a translucent window: no paper of its own where
/// it is the window's (the window's glass shows through), else its paper
/// as see-through as the window's.
pub fn page_on_glass(palette: Palette, window_paper: Hsla) -> Palette {
    let same = |a: Hsla, b: Hsla| {
        let (a, b) = (Rgba::from(a), Rgba::from(b));
        (a.r - b.r).abs() < 0.01 && (a.g - b.g).abs() < 0.01 && (a.b - b.b).abs() < 0.01
    };
    let background = if same(palette.background, window_paper) {
        gpui_kit::transparent_black()
    } else {
        palette.background.opacity(palette.glass)
    };
    Palette {
        background,
        ..palette
    }
}

/// The accent, or the accent running into the second one, as a fill.
pub fn accent_fill(palette: &Palette, alpha: f32) -> gpui_kit::Background {
    match palette.accent2 {
        Some(end) => linear_gradient(
            90.,
            linear_color_stop(palette.link.opacity(alpha), 0.),
            linear_color_stop(end.opacity(alpha), 1.),
        ),
        None => palette.link.opacity(alpha).into(),
    }
}

/// An overlay at `origin` in the window, above the content.
fn overlay(origin: Point<Pixels>, child: impl IntoElement) -> AnyElement {
    deferred(anchored().position(origin).child(child))
        .with_priority(1)
        .into_any_element()
}

/// The cursor's glow: a soft light the cursor's size, at `bounds`.
pub fn caret_glow(bounds: Bounds<Pixels>, caret: Hsla, bright: bool) -> AnyElement {
    let width = px(2.);
    let light = caret.opacity(if bright { 0.6 } else { 0.35 });
    overlay(
        bounds.origin,
        div()
            .debug_selector(|| "caret-glow".into())
            .w(width)
            .h(bounds.size.height)
            .rounded(px(1.))
            .shadow(vec![
                BoxShadow::new(px(0.), px(0.), light)
                    .blur_radius(px(if bright { 10. } else { 7. }))
                    .spread_radius(px(1.)),
            ]),
    )
}

/// The cursor's line lit: a band across the input at `bounds`, an edge of
/// the accent at its start.
pub fn line_band(bounds: Bounds<Pixels>, accent: Hsla) -> AnyElement {
    overlay(
        bounds.origin,
        div()
            .debug_selector(|| "line-band".into())
            .w(bounds.size.width)
            .h(bounds.size.height)
            .bg(accent.opacity(0.06))
            .border_l(px(2.))
            .border_color(accent.opacity(0.55)),
    )
}

/// The room a drop of ink spreads in: it is drawn centred in a square this
/// wide, so the square stays put while the drop grows.
const INK_SPREAD: Pixels = px(32.);

/// One drop of ink at the cursor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InkDrop {
    pub id: u64,
    /// The centre, in the window.
    pub at: Point<Pixels>,
    pub started: Instant,
}

/// A drop of ink spreading from `drop.at` and fading.
pub fn ink_drop(drop: &InkDrop, accent: Hsla) -> AnyElement {
    use gpui_kit::{Animation, AnimationExt as _};
    let half = INK_SPREAD / 2.;
    overlay(
        point(drop.at.x - half, drop.at.y - half),
        div()
            .size(INK_SPREAD)
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .debug_selector(|| "ink-drop".into())
                    .rounded_full()
                    .border_1()
                    .border_color(accent)
                    .bg(accent.opacity(0.25))
                    .with_animation(
                        ElementId::NamedInteger("ink".into(), drop.id),
                        Animation::new(INK).with_easing(ease_out),
                        move |this, t| {
                            this.size(px(4.) + (INK_SPREAD - px(4.)) * t)
                                .opacity(0.7 * (1. - t))
                        },
                    ),
            ),
    )
}

/// A heading jumped to, lit at `bounds` and fading out. `id` tells one
/// jump from the next, so each lights up anew.
pub fn flash(bounds: Bounds<Pixels>, accent: Hsla, id: u64) -> AnyElement {
    use gpui_kit::{Animation, AnimationExt as _};
    let room = px(6.);
    overlay(
        point(bounds.origin.x - room, bounds.origin.y),
        div()
            .debug_selector(|| "jump-flash".into())
            .w(bounds.size.width + room * 2.)
            .h(bounds.size.height)
            .rounded(px(6.))
            .bg(accent.opacity(0.22))
            .with_animation(
                ElementId::NamedInteger("jump-flash".into(), id),
                Animation::new(FLASH).with_easing(ease_out),
                |this, t| this.opacity(1. - t),
            ),
    )
}

/// The outline's marker at `bounds`: the accent along its start, a wash
/// of it (into the second accent) fading across.
pub fn marker(bounds: Bounds<Pixels>, palette: &Palette) -> AnyElement {
    let start = palette.link.opacity(0.2);
    let wash = match palette.accent2 {
        Some(end) => linear_gradient(
            90.,
            linear_color_stop(start, 0.),
            linear_color_stop(end.opacity(0.), 1.),
        ),
        None => linear_gradient(
            90.,
            linear_color_stop(start, 0.),
            linear_color_stop(palette.link.opacity(0.), 1.),
        ),
    };
    overlay(
        bounds.origin,
        div()
            .debug_selector(|| "outline-marker".into())
            .w(bounds.size.width)
            .h(bounds.size.height)
            .rounded(px(6.))
            .bg(wash)
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(4.))
                    .bottom(px(4.))
                    .w(px(2.))
                    .rounded(px(1.))
                    .bg(palette.link),
            ),
    )
}

/// How far through the document the reader is, as a bar `fraction` of the
/// width along the top of the pane it sits in.
pub fn progress_bar(fraction: f32, palette: &Palette) -> AnyElement {
    div()
        .debug_selector(|| "progress-bar".into())
        .absolute()
        .top_0()
        .left_0()
        .h(px(2.))
        .w(gpui_kit::relative(fraction.clamp(0., 1.)))
        .bg(accent_fill(palette, 1.))
        .when_some(palette.glow_color(), |this, light| {
            this.shadow(vec![
                BoxShadow::new(px(0.), px(0.), light).blur_radius(px(10.)),
            ])
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{self, PreviewTheme};

    fn at(x: f32, y: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(2.), px(20.)))
    }

    #[test]
    fn a_glide_eases_to_a_new_place_and_follows_a_moved_one() {
        let start = Instant::now();
        let mut glide = Glide::new((1, 0), at(0., 0.), CARET_GLIDE, start);
        assert!(!glide.moving(start));

        // Sent somewhere new: on its way, past halfway at half time (eased
        // out), there at the end.
        glide.aim((1, 5), at(100., 0.), false, start);
        assert!(glide.moving(start));
        assert_eq!(glide.at(start), at(0., 0.));
        let half = glide.at(start + CARET_GLIDE / 2).origin.x;
        assert!(half > px(50.) && half < px(100.), "{half:?}");
        assert_eq!(glide.at(start + CARET_GLIDE), at(100., 0.));
        assert!(!glide.moving(start + CARET_GLIDE));

        // Its place scrolled under it mid-glide: the whole glide moves.
        let mid = start + CARET_GLIDE / 2;
        let before = glide.at(mid);
        glide.aim((1, 5), at(100., -40.), false, mid);
        assert_eq!(glide.at(mid).origin.y, before.origin.y - px(40.));
        assert_eq!(glide.at(start + CARET_GLIDE), at(100., -40.));

        // Reduced motion: there at once, new place or not.
        glide.aim((1, 9), at(7., 7.), true, mid);
        assert_eq!(glide.at(mid), at(7., 7.));
        assert!(!glide.moving(mid));
    }

    #[test]
    fn a_fade_mixes_every_theme_colour_and_ends() {
        let from = ThemeColor::light();
        let to = ThemeColor::dark();
        let palette = PreviewTheme::Paper.palette().unwrap();
        let start = Instant::now();
        let fade = ThemeFade::new(&from, &to, palette, start);
        // The ends are the two themes, to a byte per channel.
        let close = |a: Hsla, b: Hsla| {
            let (a, b) = (Rgba::from(a), Rgba::from(b));
            (a.r - b.r).abs() <= 1. / 255. + f32::EPSILON
                && (a.g - b.g).abs() <= 1. / 255. + f32::EPSILON
                && (a.b - b.b).abs() <= 1. / 255. + f32::EPSILON
                && (a.a - b.a).abs() <= 1. / 255. + f32::EPSILON
        };
        assert!(close(fade.colors(0.).background, from.background));
        assert!(close(fade.colors(1.).background, to.background));
        assert!(close(fade.colors(1.).foreground, to.foreground));
        let half = fade.colors(0.5).background;
        assert!(close(half, mix(from.background, to.background, 0.5)));
        assert!(fade.amount(start).is_some());
        assert!(fade.amount(start + FADE).is_none(), "over at the end");

        // The page's palette: the last theme's colours at the start, the
        // new one's at the end (to the hex), the new one's type throughout.
        let night = PreviewTheme::Night.palette().unwrap();
        let hex = theme::hex;
        let (start, end) = (fade.palette(&night, 0.), fade.palette(&night, 1.));
        assert_eq!(hex(start.background), hex(palette.background));
        assert_eq!(hex(end.background), hex(night.background));
        assert_eq!(hex(end.link), hex(night.link));
        assert_eq!(start.design, night.design);
        assert_eq!(start.face, night.face);
    }

    #[test]
    fn effects_round_trip_and_default_on_but_the_glass() {
        let effects = Effects::default();
        for effect in Effect::ALL {
            assert_eq!(
                effects.get(effect),
                effect != Effect::Translucent,
                "{effect:?}"
            );
            let mut flipped = effects;
            flipped.set(effect, !effects.get(effect));
            assert_ne!(flipped, effects);
            assert_eq!(flipped.get(effect), !effects.get(effect));
            assert!(!Effects::NONE.get(effect));
        }
        // An older settings file has none of these keys; a newer one may
        // name only some.
        let partial: Effects = toml::from_str("ink = false").unwrap();
        assert_eq!(
            partial,
            Effects {
                ink: false,
                ..Effects::default()
            }
        );
    }

    #[test]
    fn without_accents_a_palette_has_one_accent_and_no_glow() {
        let aurora = PreviewTheme::Aurora.palette().unwrap();
        assert!(aurora.accent2.is_some() && aurora.glow);
        let plain = Effects {
            accents: false,
            ..Effects::default()
        }
        .palette(aurora);
        assert_eq!(plain.accent2, None);
        assert!(!plain.glow);
        assert_eq!(plain.link, aurora.link);
        assert_eq!(Effects::default().palette(aurora), aurora);
    }

    #[test]
    fn a_page_on_glass_is_clear_where_it_is_the_windows_paper() {
        let aurora = PreviewTheme::Aurora.palette().unwrap();
        let clear = page_on_glass(aurora, aurora.background.opacity(aurora.glass));
        assert_eq!(clear.background.a, 0.);
        // A page of its own colour on Paper's window keeps its colour,
        // as see-through as the window.
        let night = PreviewTheme::Night.palette().unwrap();
        let paper = PreviewTheme::Paper.palette().unwrap().background;
        let tinted = page_on_glass(night, paper);
        assert_eq!(tinted.background, night.background.opacity(night.glass));
        assert_eq!(tinted.foreground, night.foreground);
    }

    #[test]
    fn glass_thickens_over_a_backdrop_of_the_other_brightness() {
        for theme in theme::ALL {
            let Some(palette) = theme.palette() else {
                continue;
            };
            // Over its own brightness: as the theme has it.
            assert_eq!(on_backdrop(palette, palette.dark), palette, "{theme:?}");
            let against = on_backdrop(palette, !palette.dark);
            assert_eq!(against.glass, palette.glass.max(GLASS_AGAINST), "{theme:?}");
            assert_eq!(
                Palette {
                    glass: palette.glass,
                    ..against
                },
                palette
            );
        }
        let mist = PreviewTheme::MistGlass.palette().unwrap();
        assert!(mist.glass < GLASS_AGAINST, "the case that went grey");
    }

    #[test]
    fn css_colours_read_back() {
        for value in ["#00000000", "#ffffffff", "#5eead480", "#c3423f22"] {
            let colour = parse_css(&serde_json::Value::String(value.into())).unwrap();
            assert_eq!(write_css(colour), value);
        }
        assert_eq!(parse_css(&serde_json::json!("#fff")), None);
        assert_eq!(parse_css(&serde_json::json!(3)), None);
    }
}
