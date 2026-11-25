//! Settings: the colourway (`docs/brand/brand.md`,
//! `docs/plans/colourways.md`), notifications and secret storage.
//! The app behind the panel is the preview; a choice applies and saves as it
//! is made.

pub(super) mod notifications;

use gpui::{
    AnyElement, App, Context, Div, FontWeight, KeyDownEvent, MouseButton, Rgba, Role, SharedString,
    Stateful, Window, div, prelude::*, px,
};

use super::view::button;
use super::{DismissOverlay, Root};
use crate::ui::theme::{self, Colourway, Mode, Theme, Themes};
use crate::ui::{a11y, a11y::FocusDirection, copy};

const PANEL_WIDTH: f32 = 580.;
const COLOURWAY_SWATCH_WIDTH: f32 = 120.;
const COLOURWAY_SWATCH_HEIGHT: f32 = 44.;
/// How much of the app shows through behind the panel.
const VEIL: f32 = 0.6;

/// The panel over the whole window. `showing` is the mode on screen now.
pub(super) fn panel(
    theme: &Theme,
    showing: Mode,
    root: &Root,
    window: &Window,
    cx: &mut Context<'_, Root>,
) -> AnyElement {
    let focus = &root.appearance_focus;
    let card = settings_card(theme, showing, root, cx);
    focus.group.enter_after_draw(window, cx);
    div()
        .id("settings-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .bg(theme::faded(theme.surface, VEIL))
        .flex()
        .justify_center()
        .items_center()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|root, _, window, cx| root.toggle_appearance(window, cx)),
        )
        .child(card)
        .into_any_element()
}

fn settings_card(
    theme: &Theme,
    showing: Mode,
    root: &Root,
    cx: &mut Context<'_, Root>,
) -> Stateful<Div> {
    let colourway = Themes::colourway(cx);
    let focus = &root.appearance_focus;
    let scroll = focus.scroll.clone();
    let notifications = notifications::Options::of(root);
    focus
        .group
        .frame(a11y::labelled(
            div(),
            "settings-panel",
            Role::Dialog,
            copy::SETTINGS,
        ))
        .a11y_synthetic_children(|builder| builder.parent_node().set_modal())
        .key_context("Overlay")
        .on_action(
            cx.listener(|root, _: &DismissOverlay, window, cx| root.toggle_appearance(window, cx)),
        )
        .w(px(PANEL_WIDTH))
        .max_h_full()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .on_action(move |action: &a11y::RevealFocus, window, _| action.scroll_page(&scroll, window))
        .flex()
        .flex_col()
        .gap_4()
        .p_6()
        .rounded(px(theme::RADIUS))
        .border_1()
        .border_color(theme.line(theme.text))
        .bg(theme.surface)
        .debug_selector(|| "settings-panel".to_owned())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            a11y::heading("settings-title", copy::SETTINGS, 1)
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(
            a11y::heading("appearance-title", copy::APPEARANCE, 2).font_weight(FontWeight::MEDIUM),
        )
        .child(note("colourway-note", copy::COLOURWAY_NOTE, theme))
        .child(colourway_row(colourway, showing, theme))
        .child(notifications::section(notifications, theme, cx))
        .child(storage_section(theme, cx))
        .child(footer(theme, cx))
        .child(focus.group.end())
}

fn colourway_name(colourway: Colourway) -> &'static str {
    match colourway {
        Colourway::Ultramarine => copy::ULTRAMARINE,
        Colourway::Sky => copy::SKY,
    }
}

pub(super) fn colourway_id(colourway: Colourway) -> &'static str {
    match colourway {
        Colourway::Ultramarine => "colourway-ultramarine",
        Colourway::Sky => "colourway-sky",
    }
}

/// The colourways on offer, each shown as its own-message fill on its
/// surface in the mode showing. The chosen one is marked by a ring in the
/// text color and a heavier label, never by color alone.
fn colourway_row(chosen: Colourway, showing: Mode, theme: &Theme) -> Radios {
    let swatches = Colourway::ALL.map(|colourway| {
        let looks = Theme::new(showing, colourway);
        let selected = colourway == chosen;
        let outline = if selected || theme.has_increased_contrast() {
            looks.text
        } else {
            theme.line(theme.text)
        };
        let sample = colourway_sample(&looks, outline);
        let weight = if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        };
        let id = colourway_id(colourway);
        let label = colourway_name(colourway);
        let control = a11y::radio(id, label, a11y::toggled(selected))
            .debug_selector(move || id.to_owned())
            .flex()
            .flex_col()
            .gap_1()
            .child(sample)
            .child(div().text_xs().font_weight(weight).child(label));
        radio_action(control, theme, move |cx| {
            Themes::set_colourway(colourway, cx);
        })
    });
    Radios::new(
        "colourways",
        "Colourway",
        div().flex().flex_wrap().gap_3().children(swatches),
    )
}

fn colourway_sample(looks: &Theme, outline: Rgba) -> Div {
    div()
        .w(px(COLOURWAY_SWATCH_WIDTH))
        .h(px(COLOURWAY_SWATCH_HEIGHT))
        .p_2()
        .flex()
        .justify_end()
        .items_end()
        .rounded(px(theme::RADIUS))
        .border_2()
        .border_color(outline)
        .bg(looks.surface)
        .child(div().w(px(48.)).h(px(14.)).rounded_full().bg(looks.own))
}

fn note(id: &'static str, label: &'static str, theme: &Theme) -> Div {
    div()
        .opacity(theme.quiet_opacity())
        .text_sm()
        .child(a11y::text(id, label))
}

#[derive(IntoElement)]
struct Radios {
    id: &'static str,
    label: SharedString,
    content: Div,
}

impl Radios {
    fn new(id: &'static str, label: impl Into<SharedString>, content: Div) -> Self {
        Self {
            id,
            label: label.into(),
            content,
        }
    }
}

impl RenderOnce for Radios {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state_id = ("radios-state", SharedString::from(self.id));
        let state =
            window.use_keyed_state(gpui::ElementId::NamedInteger(state_id.1, 0), cx, |_, cx| {
                a11y::FocusGroup::new(cx)
            });
        let group = state.read(cx);
        let arrows = group.clone();
        let end = group.end();
        group
            .frame(a11y::labelled(
                self.content,
                self.id,
                Role::RadioGroup,
                self.label,
            ))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers != gpui::Modifiers::none() {
                    return;
                }
                let direction = match event.keystroke.key.as_str() {
                    "right" | "down" => FocusDirection::Next,
                    "left" | "up" => FocusDirection::Previous,
                    _ => return,
                };
                arrows.step(direction, window, cx);
                window.dispatch_action(Box::new(ChooseRadio), cx);
                cx.stop_propagation();
            })
            .child(end)
    }
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = abyss, no_json, no_register)]
struct ChooseRadio;

fn radio_action(
    control: Stateful<Div>,
    theme: &Theme,
    choose: impl Fn(&mut App) + Clone + 'static,
) -> Stateful<Div> {
    let keys = choose.clone();
    let control = a11y::focus_ring(control, theme.text)
        .cursor_pointer()
        .on_action(move |_: &ChooseRadio, _, cx| keys(cx));
    a11y::on_activate(control, move |_, cx| choose(cx))
}

/// Done, on the right.
fn footer(theme: &Theme, cx: &mut Context<'_, Root>) -> Div {
    let done = a11y::on_activate_in(
        button("appearance-done", copy::DONE, theme),
        cx,
        Root::toggle_appearance,
    );
    div().flex().justify_end().items_center().child(done)
}

fn storage_section(theme: &Theme, cx: &App) -> Div {
    let prefs = cx.try_global::<crate::preferences::Preferences>();
    let enabled = prefs.is_some_and(|p| p.use_keychain == Some(true));
    let saving = prefs.is_some_and(|p| p.saving);
    let failed = prefs.is_some_and(|p| p.failed);
    let state = if saving {
        SwitchState::Saving(enabled)
    } else {
        SwitchState::Ready(enabled)
    };
    let toggle = setting_switch("keychain-storage", copy::KEYCHAIN_STORAGE, state, theme);
    let toggle = if saving {
        toggle
    } else {
        a11y::on_activate(toggle, |_, cx| crate::preferences::Preferences::toggle(cx))
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(copy::KEYCHAIN_STORAGE),
                )
                .child(toggle),
        )
        .child(note(
            "keychain-detail",
            copy::KEYCHAIN_STORAGE_DETAIL,
            theme,
        ))
        .child(note(
            "keychain-migration",
            copy::KEYCHAIN_MIGRATION_NOTE,
            theme,
        ))
        .children(failed.then(|| a11y::alert("keychain-error", copy::PREFERENCE_FAILED).text_sm()))
}

#[derive(Clone, Copy)]
enum SwitchState {
    Ready(bool),
    Saving(bool),
    Unavailable,
}

fn setting_switch(
    id: &'static str,
    name: &'static str,
    state: SwitchState,
    theme: &Theme,
) -> Stateful<Div> {
    let (visible, element) = match state {
        SwitchState::Ready(on) | SwitchState::Saving(on) => (
            if matches!(state, SwitchState::Saving(_)) {
                "Saving…"
            } else if on {
                "On"
            } else {
                "Off"
            },
            a11y::switch(id, name, a11y::toggled(on)),
        ),
        SwitchState::Unavailable => (
            "Unavailable",
            a11y::labelled(div(), id, Role::Switch, name).aria_value("Unavailable"),
        ),
    };
    super::view::primary_style(a11y::focus_ring(element, theme.on_accent), theme)
        .when(!matches!(state, SwitchState::Ready(_)), |control| {
            control
                .aria_description(visible)
                .a11y_synthetic_children(|builder| builder.parent_node().set_disabled())
        })
        .child(visible)
}
