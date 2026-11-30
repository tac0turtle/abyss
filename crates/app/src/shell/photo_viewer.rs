//! Full-size picture viewer overlay (Stage 4): modal lightbox over the signed-in
//! shell with Escape / backdrop dismissal, keyboard focus trapping, and caption.

use abyss_core::model::PhotoId;
use gpui::{
    AnyElement, Context, MouseButton, ObjectFit, Role, SharedString, Window, div, img, prelude::*,
    px,
};

use super::session::Session;
use super::{DismissOverlay, Root};
use crate::chat::copy;
use crate::ui::a11y;
use crate::ui::theme::{self, Theme};

/// Backdrop opacity behind the full-size photo viewer.
const VEIL: f32 = 0.85;
/// Padding around the modal frame inside the window.
const VIEWPORT_MARGIN: f32 = 96.;
/// Vertical space reserved for header and optional caption.
const CHROME_HEIGHT: f32 = 112.;

/// State of an open full-size photo viewer.
#[derive(Clone, Debug)]
pub(super) struct PhotoViewer {
    pub(super) photo: PhotoId,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) caption: Option<SharedString>,
}

/// Computes the largest `(w, h)` that fits inside the current window viewport
/// while preserving the image's aspect ratio and never upscaling beyond its
/// natural pixel size.
fn fit_viewport(width: u32, height: u32, window: &Window) -> (f32, f32) {
    let bounds = window.viewport_size();
    let max_w = (f32::from(bounds.width) - VIEWPORT_MARGIN).max(200.);
    let max_h = (f32::from(bounds.height) - VIEWPORT_MARGIN - CHROME_HEIGHT).max(160.);
    let w = f32::from(u16::try_from(width.clamp(1, 8192)).unwrap_or(1));
    let h = f32::from(u16::try_from(height.clamp(1, 8192)).unwrap_or(1));
    let scale = (max_w / w).min(max_h / h).min(1.);
    ((w * scale).round().max(1.), (h * scale).round().max(1.))
}

fn viewer_header(theme: &Theme, cx: &mut Context<'_, Root>) -> gpui::Div {
    let close = a11y::control("photo-viewer-close", Role::Button, copy::CLOSE_PHOTO)
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(theme.line(theme.text))
        .text_sm()
        .cursor_pointer()
        .child(copy::CLOSE);
    let close = a11y::on_activate_in(close, cx, |root, window, cx| {
        root.with_session(|s, cx| s.close_photo(window, cx), cx);
    });
    let close = a11y::focus_ring(close, theme.text);
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .child(a11y::heading("photo-viewer-title", copy::PHOTO, 1).text_sm())
        .child(close)
}

/// Renders the full-size photo viewer overlay when one is open.
pub(super) fn overlay(
    session: &Session,
    theme: &Theme,
    window: &Window,
    cx: &mut Context<'_, Root>,
) -> Option<AnyElement> {
    let viewer = session.photo_viewer.as_ref()?;
    let render_image = session.photos.render_image(viewer.photo)?;
    let (w, h) = fit_viewport(viewer.width, viewer.height, window);
    let focus = &session.photo_focus;
    focus.group.enter_after_draw(window, cx);

    let caption = viewer.caption.as_ref().map(|text| {
        div()
            .max_w(px(w.max(320.)))
            .text_sm()
            .opacity(theme.quiet_opacity())
            .child(a11y::text("photo-viewer-caption", text.clone()))
    });

    let frame = focus
        .group
        .frame(a11y::labelled(
            div(),
            "photo-viewer-dialog",
            Role::Dialog,
            copy::PHOTO_VIEWER,
        ))
        .a11y_synthetic_children(|builder| builder.parent_node().set_modal())
        .key_context("Overlay")
        .on_action(cx.listener(|root, _: &DismissOverlay, window, cx| {
            root.with_session(|s, cx| s.close_photo(window, cx), cx);
        }))
        .p_4()
        .rounded(px(theme::RADIUS))
        .border_1()
        .border_color(theme.line(theme.text))
        .bg(theme.surface)
        .text_color(theme.text)
        .flex()
        .flex_col()
        .items_center()
        .gap_3()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(viewer_header(theme, cx))
        .child(
            img(render_image)
                .w(px(w))
                .h(px(h))
                .rounded_md()
                .object_fit(ObjectFit::Contain),
        )
        .children(caption)
        .child(focus.group.end());

    Some(
        div()
            .id("photo-viewer-backdrop")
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
                cx.listener(|root, _, window, cx| {
                    root.with_session(|s, cx| s.close_photo(window, cx), cx);
                }),
            )
            .child(frame)
            .into_any_element(),
    )
}
