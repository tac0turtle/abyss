//! Every pair the theme roles paint, for every colourway in both modes
//! (colourways plan, section 6).

use gpui::rgb;

use super::*;

/// WCAG AA for body text.
const AA: f32 = 4.5;
/// WCAG AA for marks that aren't text (rules, badges, control edges), and
/// for hints (placeholders).
const NON_TEXT: f32 = 3.;

fn luminance(color: Rgba) -> f32 {
    let linear = |c: f32| {
        if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

fn contrast(a: Rgba, b: Rgba) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `top` painted over an opaque `under`.
fn over(top: Rgba, under: Rgba) -> Rgba {
    let mix = |t: f32, u: f32| t * top.a + u * (1. - top.a);
    Rgba {
        r: mix(top.r, under.r),
        g: mix(top.g, under.g),
        b: mix(top.b, under.b),
        a: 1.,
    }
}

/// Text in `ink` at `opacity` on an opaque `ground`.
fn text(ink: Rgba, opacity: f32, ground: Rgba) -> f32 {
    contrast(over(faded(ink, opacity), ground), ground)
}

fn close(a: Rgba, b: Rgba) -> bool {
    let near = |x: f32, y: f32| (x - y).abs() <= 1.5 / 255.;
    near(a.r, b.r) && near(a.g, b.g) && near(a.b, b.b)
}

fn sides() -> [Side; 2] {
    [Side::Incoming, Side::Outgoing]
}

/// Every theme a user can see: each colourway in both modes.
fn every_theme() -> Vec<(String, Mode, Theme)> {
    Mode::ALL
        .into_iter()
        .flat_map(|mode| {
            Colourway::ALL.map(|c| (format!("{c:?} {mode:?}"), mode, Theme::new(mode, c)))
        })
        .collect()
}

/// One measured pair: what it is, its contrast, and the least it needs.
struct Pair {
    what: String,
    ratio: f32,
    floor: f32,
}

fn pair(what: impl Into<String>, ratio: f32, floor: f32) -> Pair {
    Pair {
        what: what.into(),
        ratio,
        floor,
    }
}

/// The weakest bubble against the surface beneath it, per mode (measured in
/// colourways task 1), which every colourway's bubbles must clear.
fn separation_floor(mode: Mode) -> f32 {
    match mode {
        Mode::Day => 1.068,
        Mode::Night => 1.175,
    }
}

/// What sits on the surface: text, the row mark, badges, discs and a
/// floating control's edge.
fn on_surface(t: &Theme, out: &mut Vec<Pair>) {
    let s = t.surface;
    let ink = t.text;
    let (fill, badge_ink) = t.badge();
    out.extend([
        pair("text", text(ink, 1., s), AA),
        pair("quiet text", text(ink, t.quiet_opacity(), s), AA),
        pair("row focus ring", contrast(ink, s), NON_TEXT),
        pair("row mark", contrast(t.accent, s), NON_TEXT),
        pair("badge text", contrast(badge_ink, fill), AA),
        pair("badge fill", contrast(fill, s), NON_TEXT),
        pair("disc", text(ink, 1., over(faded(ink, DISC), s)), AA),
        pair("floating over the surface", edge(t, s), NON_TEXT),
    ]);
}

/// A floating control's edge over `ground`: its fill or its ring.
fn edge(t: &Theme, ground: Rgba) -> f32 {
    contrast(t.accent, ground).max(contrast(t.on_accent, ground))
}

/// What sits in a bubble on `side` over the surface.
fn in_bubble(t: &Theme, mode: Mode, side: Side, out: &mut Vec<Pair>) {
    let s = t.surface;
    let g = over(t.bubble(side), s);
    let ink = t.bubble_ink(side);
    let at = format!("{side:?}");
    out.extend([
        pair(format!("text {at}"), text(ink, 1., g), AA),
        pair(format!("quiet {at}"), text(ink, t.quiet_in(side), g), AA),
        pair(
            format!("code {at}"),
            text(ink, 1., over(faded(ink, CODE_WASH), g)),
            AA,
        ),
        pair(
            format!("header {at}"),
            text(ink, 1., over(faded(ink, HEADER_WASH), g)),
            AA,
        ),
        pair(
            format!("spoiler {at}"),
            // An opaque block, so nothing under it shows through.
            if t.spoiler(side).a < 1. {
                0.
            } else {
                contrast(t.spoiler(side), g)
            },
            NON_TEXT,
        ),
        pair(
            format!("bubble {at}"),
            contrast(g, s),
            separation_floor(mode),
        ),
        pair(format!("floating over {at}"), edge(t, g), NON_TEXT),
    ]);
}

/// The chrome on the newest surface: buttons, tabs, menus and inputs.
fn chrome(t: &Theme, out: &mut Vec<Pair>) {
    let n = t.surface;
    let tab = over(faded(t.text, TAB_HOVER), n);
    let menu = over(faded(t.text, MENU_HOVER), n);
    let field = over(t.incoming, n);
    let input = t.on_incoming;
    out.extend([
        pair("button text", contrast(t.on_accent, t.accent), AA),
        pair("button", contrast(t.accent, n), NON_TEXT),
        pair(
            "primary focus ring",
            contrast(t.on_accent, t.accent),
            NON_TEXT,
        ),
        pair("secondary focus ring", contrast(t.text, n), NON_TEXT),
        pair("field focus ring", contrast(input, field), NON_TEXT),
        pair("hovered tab", text(t.text, 1., tab), AA),
        pair(
            "hovered quiet tab",
            text(t.text, t.quiet_opacity(), tab),
            AA,
        ),
        pair("rail rule", contrast(t.accent, n), NON_TEXT),
        pair("hovered rail rule", contrast(t.accent, tab), NON_TEXT),
        pair("hovered menu entry", text(t.text, 1., menu), AA),
        pair("hovered menu focus ring", contrast(t.text, menu), NON_TEXT),
        pair("hovered tab focus ring", contrast(t.text, tab), NON_TEXT),
        pair(
            "focused pill text and fill",
            contrast(t.accent, t.on_accent),
            AA,
        ),
        pair("input text", text(input, 1., field), AA),
        pair(
            "input placeholder",
            text(input, PLACEHOLDER, field),
            NON_TEXT,
        ),
        pair("input counter", text(input, t.quiet_opacity(), field), AA),
        pair(
            "selected input text",
            text(input, 1., over(faded(input, SELECTION), field)),
            AA,
        ),
    ]);
}

fn increased_contrast_rules(t: &Theme, out: &mut Vec<Pair>) {
    let n = t.surface;
    let field = over(t.incoming, n);
    out.extend([
        pair(
            "settings and menu outline",
            contrast(over(t.line(t.text), n), n),
            NON_TEXT,
        ),
        pair(
            "rail outline",
            contrast(over(t.rule(t.text, 0.08), n), n),
            NON_TEXT,
        ),
        pair(
            "archive outline",
            contrast(over(t.rule(t.text, 0.4), n), n),
            NON_TEXT,
        ),
        pair(
            "input outline",
            contrast(over(t.line(t.on_incoming), field), field),
            NON_TEXT,
        ),
    ]);
    let ground = t.surface;
    out.push(pair(
        "unread rule",
        contrast(over(t.line(t.text), ground), ground),
        NON_TEXT,
    ));
    for side in sides() {
        let bubble = over(t.bubble(side), ground);
        let ink = t.bubble_ink(side);
        let header = over(faded(ink, HEADER_WASH), bubble);
        out.push(pair(
            "media outline",
            contrast(over(t.line(ink), bubble), bubble),
            NON_TEXT,
        ));
        out.push(pair(
            "sender outline",
            contrast(over(t.line(ink), header), header),
            NON_TEXT,
        ));
    }
}

fn every_pair(t: &Theme, mode: Mode) -> Vec<Pair> {
    let mut out = Vec::new();
    on_surface(t, &mut out);
    for side in sides() {
        in_bubble(t, mode, side, &mut out);
    }
    chrome(t, &mut out);
    if t.has_increased_contrast() {
        increased_contrast_rules(t, &mut out);
    }
    out
}

/// The property every colourway relies on: nothing on offer makes text
/// unreadable or a mark invisible.
#[test]
fn every_pair_reads_in_every_theme_on_offer() {
    let mut failures = Vec::new();
    for (name, mode, theme) in every_theme() {
        for variant in [theme, theme.increased_contrast()] {
            for p in every_pair(&variant, mode) {
                if p.ratio < p.floor {
                    let increased = variant.has_increased_contrast();
                    failures.push(format!(
                        "{name} (increase contrast {increased}): {} {:.3} < {}",
                        p.what, p.ratio, p.floor
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn badges_take_the_accent_and_the_mark_keeps_the_public_ramp() {
    for (name, _, theme) in every_theme() {
        assert_eq!(theme.badge(), (theme.accent, theme.on_accent), "{name}");
        // Surface to floor: hue 215.
        assert!(close(theme.mark[0], rgb(0xdd_ebee)), "{name}");
        assert!(close(theme.mark[5], rgb(0x00_1318)), "{name}");
    }
}
