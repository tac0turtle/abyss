//! The theme: a [`Colourway`] and the roles views paint with
//! (`docs/brand/brand.md`, `docs/plans/colourways.md`).
//!
//! Both colourways, **Ultramarine** and **Sky**, are flat (`flat.rs`): one
//! surface, a colored fill for the user's own messages, and an accent.
//!
//! Views paint with the theme's roles, never with derivations of their own,
//! and the tests check every pair the roles paint, for every colourway.

pub(crate) mod colourway;
mod flat;

use std::path::{Path, PathBuf};

use gpui::{App, AppContext, BorrowAppContext, Global, Rgba, Task, Window, WindowAppearance};

pub(crate) use self::colourway::Colourway;

/// Messages, times and states.
pub(crate) const BODY_FONT: &str = "Avenir Next";
/// People: chat titles, sender names, the wordmark.
pub(crate) const NAME_FONT: &str = "Charter";
/// Code and preformatted text.
pub(crate) const MONO_FONT: &str = "Menlo";

/// The one corner radius, for messages, fields and buttons.
pub(crate) const RADIUS: f32 = 12.;
/// Opacity of quiet text (times, previews, hints) over its surface.
const QUIET: f32 = 0.74;
/// Opacity of a hairline drawn in the text color.
const LINE: f32 = 0.24;
/// Opacity of the wash behind inline code, in the text's own color.
pub(crate) const CODE_WASH: f32 = 0.1;
/// Opacity of the wash behind a group message's sender name.
pub(crate) const HEADER_WASH: f32 = 0.06;
/// Opacity of the disc behind an avatar's initials or a topic's glyph.
pub(crate) const DISC: f32 = 0.14;
/// Opacity of the wash under a hovered tab.
pub(crate) const TAB_HOVER: f32 = 0.06;
/// Opacity of the wash under a hovered menu entry.
pub(crate) const MENU_HOVER: f32 = 0.08;
/// Opacity of an input's placeholder: a hint, so it needs 3:1, not 4.5:1.
pub(crate) const PLACEHOLDER: f32 = 0.5;
/// Opacity of the wash behind selected text in an input.
pub(crate) const SELECTION: f32 = 0.2;

/// Tones of the mark, outermost first.
pub(crate) const MARK_STEPS: usize = 6;

/// Night or day: which of a colourway's two themes is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Night,
    Day,
}

impl Mode {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 2] = [Self::Night, Self::Day];

    /// The mode the system appearance asks for.
    pub(crate) fn of(window: &Window) -> Self {
        #[cfg(all(test, feature = "snapshots"))]
        if let Some(mode) = forced::get() {
            return mode;
        }
        match window.appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::Night,
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::Day,
        }
    }
}

/// The snapshot tests' override of [`Mode::of`]: GPUI's headless windows are
/// always light, so the tests pin the mode for their thread. Compiled only
/// into `--features snapshots` test builds.
#[cfg(all(test, feature = "snapshots"))]
pub(crate) mod forced {
    use std::cell::Cell;

    use super::Mode;

    thread_local! {
        static MODE: Cell<Option<Mode>> = const { Cell::new(None) };
    }

    /// Pins the mode on this thread; `None` follows the window again.
    pub(crate) fn set(mode: Option<Mode>) {
        MODE.set(mode);
    }

    pub(super) fn get() -> Option<Mode> {
        MODE.get()
    }
}

/// An OKLCH lightness and chroma; the hue is given separately.
#[derive(Clone, Copy, Debug)]
struct Tone {
    lightness: f32,
    chroma: f32,
}

const fn tone(lightness: f32, chroma: f32) -> Tone {
    Tone { lightness, chroma }
}

/// The mark and everything public use these six tones, surface to floor.
const MARK: [Tone; MARK_STEPS] = [
    tone(0.93, 0.015),
    tone(0.74, 0.035),
    tone(0.56, 0.050),
    tone(0.40, 0.050),
    tone(0.27, 0.045),
    tone(0.17, 0.032),
];

/// The colors of one colourway in one mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Theme {
    increased_contrast: bool,
    /// The one surface everything sits on.
    pub(crate) surface: Rgba,
    /// Text on the surface.
    pub(crate) text: Rgba,
    /// The fill of an incoming message and of input fields; `on_incoming`
    /// reads on it.
    pub(crate) incoming: Rgba,
    /// Text on an `incoming` fill.
    pub(crate) on_incoming: Rgba,
    /// The fill of the user's own messages.
    pub(crate) own: Rgba,
    /// Text on an `own` fill.
    pub(crate) on_own: Rgba,
    /// The fill of buttons, badges, the selected row's rule, the floating
    /// controls and the tab rail's rule.
    pub(crate) accent: Rgba,
    /// Text on an `accent` fill.
    pub(crate) on_accent: Rgba,
    /// The mark's tones, outermost first.
    pub(crate) mark: [Rgba; MARK_STEPS],
    /// Text and background of a hidden spoiler (the same, opaque color), on
    /// an incoming message and on the user's own.
    spoilers: [Rgba; 2],
    /// The opacity of quiet text inside an incoming message and inside the
    /// user's own.
    quiet: [f32; 2],
}

/// Which side of the conversation a message bubble is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Incoming,
    Outgoing,
}

impl Side {
    fn index(self) -> usize {
        match self {
            Self::Incoming => 0,
            Self::Outgoing => 1,
        }
    }
}

impl Theme {
    /// The theme `colourway` paints in `mode`.
    pub(crate) fn new(mode: Mode, colourway: Colourway) -> Self {
        flat::theme(colourway, mode)
    }

    /// A variant of this colourway with opaque rules and quiet text. It
    /// keeps the colourway's own inks and fills.
    pub(crate) fn increased_contrast(mut self) -> Self {
        self.increased_contrast = true;
        self.quiet = [1.; 2];
        self
    }

    pub(crate) fn has_increased_contrast(&self) -> bool {
        self.increased_contrast
    }

    pub(crate) fn quiet_opacity(&self) -> f32 {
        if self.increased_contrast { 1. } else { QUIET }
    }

    pub(crate) fn quiet(&self, ink: Rgba) -> Rgba {
        faded(ink, self.quiet_opacity())
    }

    pub(crate) fn line(&self, ink: Rgba) -> Rgba {
        self.rule(ink, LINE)
    }

    pub(crate) fn rule(&self, ink: Rgba, opacity: f32) -> Rgba {
        faded(ink, if self.increased_contrast { 1. } else { opacity })
    }

    /// The fill of a message bubble on `side`.
    pub(crate) fn bubble(&self, side: Side) -> Rgba {
        match side {
            Side::Incoming => self.incoming,
            Side::Outgoing => self.own,
        }
    }

    /// The text color inside a message bubble on `side`.
    pub(crate) fn bubble_ink(&self, side: Side) -> Rgba {
        match side {
            Side::Incoming => self.on_incoming,
            Side::Outgoing => self.on_own,
        }
    }

    /// The opacity of quiet text (times, states, quotes) inside a message
    /// bubble on `side`.
    pub(crate) fn quiet_in(&self, side: Side) -> f32 {
        self.quiet.get(side.index()).copied().unwrap_or(QUIET)
    }

    /// A hidden spoiler's color inside a message bubble on `side`.
    pub(crate) fn spoiler(&self, side: Side) -> Rgba {
        self.spoilers.get(side.index()).copied().unwrap_or_default()
    }

    /// An unread badge's fill and text. The unread dot is the fill alone.
    pub(crate) fn badge(&self) -> (Rgba, Rgba) {
        (self.accent, self.on_accent)
    }
}

/// The colourway and the two themes built from it; an app global.
pub(crate) struct Themes {
    colourway: Colourway,
    night: Theme,
    day: Theme,
    /// Where the colourway is kept; `None` keeps it for this run only.
    store: Option<PathBuf>,
    /// The save in flight. Each save waits for the one before, so the last
    /// choice made is the last one written.
    saving: Option<Task<()>>,
}

impl Global for Themes {}

impl Themes {
    /// Themes for `colourway`, saved to `store` when it changes.
    pub(crate) fn new(colourway: Colourway, store: Option<PathBuf>) -> Self {
        Self {
            colourway,
            night: Theme::new(Mode::Night, colourway),
            day: Theme::new(Mode::Day, colourway),
            store,
            saving: None,
        }
    }

    /// Installs the saved colourway, or the default. Call once at startup.
    /// Nothing is written here.
    pub(crate) fn init(cx: &mut App) {
        if let Some(app_dir) = crate::storage::app_dir() {
            Self::init_in(&app_dir, cx);
        } else {
            tracing::warn!("the home directory is unknown; the colourway lasts this run");
            cx.set_global(Self::new(Colourway::DEFAULT, None));
        }
    }

    /// [`Themes::init`] with the app's directory at `app_dir`.
    pub(crate) fn init_in(app_dir: &Path, cx: &mut App) {
        let path = colourway::path_in(app_dir);
        let colourway = colourway::load(&path).colourway();
        cx.set_global(Self::new(colourway, Some(path)));
    }

    /// The theme for the window's current system appearance. Views that can
    /// render before [`Themes::init`] (tests) get the default.
    pub(crate) fn of(window: &Window, cx: &App) -> Theme {
        let mode = Mode::of(window);
        let theme = cx
            .try_global::<Self>()
            .map_or_else(|| Theme::new(mode, Colourway::DEFAULT), |t| t.theme(mode));
        if super::display::DisplayPreferences::of(cx).increase_contrast {
            theme.increased_contrast()
        } else {
            theme
        }
    }

    /// The colourway showing, or the default before [`Themes::init`].
    pub(crate) fn colourway(cx: &App) -> Colourway {
        cx.try_global::<Self>()
            .map_or(Colourway::DEFAULT, |t| t.colourway)
    }

    fn theme(&self, mode: Mode) -> Theme {
        match mode {
            Mode::Night => self.night,
            Mode::Day => self.day,
        }
    }

    /// Switches the colourway, repaints every window and saves it.
    pub(crate) fn set_colourway(colourway: Colourway, cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::new(Colourway::DEFAULT, None));
        }
        let changed = cx.update_global::<Self, _>(|themes, cx| {
            if themes.colourway == colourway {
                return false;
            }
            themes.colourway = colourway;
            themes.night = Theme::new(Mode::Night, colourway);
            themes.day = Theme::new(Mode::Day, colourway);
            themes.save(cx);
            true
        });
        if changed {
            cx.refresh_windows();
        }
    }

    fn save(&mut self, cx: &App) {
        let Some(path) = self.store.clone() else {
            return;
        };
        let colourway = self.colourway;
        let before = self.saving.take();
        self.saving = Some(cx.background_spawn(async move {
            if let Some(before) = before {
                before.await;
            }
            if let Err(error) = colourway::save(&path, colourway) {
                // The path holds the user's name; the kind is enough.
                tracing::warn!(kind = ?error.kind(), "couldn't save the colourway");
            }
        }));
    }
}

/// `color` with its opacity scaled by `factor`.
pub(crate) fn faded(color: Rgba, factor: f32) -> Rgba {
    Rgba {
        a: color.a * factor,
        ..color
    }
}

/// OKLCH to sRGB (Björn Ottosson's Oklab matrices), clamped to the gamut.
fn oklch(tone: Tone, hue_degrees: f32) -> Rgba {
    let (sin, cos) = hue_degrees.to_radians().sin_cos();
    let chroma = tone.chroma;
    let (green_red, blue_yellow) = (chroma * cos, chroma * sin);
    let light = tone.lightness;
    let long = (light + 0.396_337_78 * green_red + 0.215_803_76 * blue_yellow).powi(3);
    let medium = (light - 0.105_561_346 * green_red - 0.063_854_17 * blue_yellow).powi(3);
    let short = (light - 0.089_484_18 * green_red - 1.291_485_5 * blue_yellow).powi(3);
    Rgba {
        r: encode(4.076_741_7 * long - 3.307_711_6 * medium + 0.230_969_94 * short),
        g: encode(-1.268_438 * long + 2.609_757_4 * medium - 0.341_319_38 * short),
        b: encode(-0.004_196_086_4 * long - 0.703_418_6 * medium + 1.707_614_7 * short),
        a: 1.,
    }
}

/// Linear light to an sRGB component.
fn encode(linear: f32) -> f32 {
    let linear = linear.clamp(0., 1.);
    if linear <= 0.003_130_8 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1. / 2.4) - 0.055
    }
}

#[cfg(test)]
mod persist_tests;
#[cfg(test)]
mod tests;
