use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::workspace::{FontLarger, FontReset, FontSmaller};

const INSET: Pixels = px(12.);
const ZOOM_STEP: f32 = 1.25;
const MAX_ZOOM: f32 = 16.;

pub(super) struct ImageViewer {
    image: Arc<Image>,
    focus: FocusHandle,
    viewport: Rc<Cell<Bounds<Pixels>>>,
    dimensions: Size<Pixels>,
    /// None keeps the whole image fitted as the viewport changes.
    zoom: Option<f32>,
    pan: Point<Pixels>,
    drag: Option<Point<Pixels>>,
}

impl ImageViewer {
    pub(super) fn new(image: Arc<Image>, cx: &mut Context<Self>) -> Self {
        Self {
            image,
            focus: cx.focus_handle(),
            viewport: Rc::default(),
            dimensions: Size::default(),
            zoom: None,
            pan: Point::default(),
            drag: None,
        }
    }

    pub(super) fn is_svg(&self) -> bool {
        self.image.format() == ImageFormat::Svg
    }

    fn fit(&self) -> f32 {
        fit_scale(self.dimensions, self.viewport.get().size)
    }

    fn scale(&self) -> f32 {
        self.zoom.unwrap_or_else(|| self.fit())
    }

    fn set_zoom(&mut self, zoom: Option<f32>, cx: &mut Context<Self>) {
        self.zoom = zoom;
        self.pan = Point::default();
        cx.notify();
    }

    fn zoom_by(&mut self, factor: f32, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let viewport = self.viewport.get();
        let old = self.scale();
        let zoom = (old * factor).clamp(self.fit().min(0.05), MAX_ZOOM);
        let pan = self.clamp_pan(self.pan);
        // Preserve the image point under the cursor when the new bounds allow it.
        let from_center = at.unwrap_or_else(|| viewport.center()) - viewport.center();
        self.zoom = Some(zoom);
        self.pan = self.clamp_pan(from_center - (from_center - pan) * (zoom / old));
        cx.notify();
    }

    fn clamp_pan(&self, pan: Point<Pixels>) -> Point<Pixels> {
        let viewport = self.viewport.get().size;
        let image = self.dimensions.map(|length| length * self.scale());
        let x = ((image.width - viewport.width) / 2.).max(px(0.));
        let y = ((image.height - viewport.height) / 2.).max(px(0.));
        point(pan.x.clamp(-x, x), pan.y.clamp(-y, y))
    }

    fn move_by(&mut self, delta: Point<Pixels>, cx: &mut Context<Self>) {
        let pan = self.clamp_pan(self.clamp_pan(self.pan) + delta);
        if pan != self.pan {
            self.pan = pan;
            cx.notify();
        }
    }
}

fn fit_scale(image: Size<Pixels>, viewport: Size<Pixels>) -> f32 {
    let width = (viewport.width - INSET * 2.).max(px(1.));
    let height = (viewport.height - INSET * 2.).max(px(1.));
    (width / image.width.max(px(1.)))
        .min(height / image.height.max(px(1.)))
        .min(1.)
}

impl Focusable for ImageViewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ImageViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let decoded = self.image.clone().use_render_image(window, cx);
        if let Some(image) = &decoded {
            self.dimensions = image.size(0).map(|n| px(n.0 as f32));
        }
        let viewport = self.viewport.get().size;
        let image_size = self.dimensions.map(|length| length * self.scale());
        let pan = self.clamp_pan(self.pan);
        let origin = point(
            (viewport.width - image_size.width) / 2. + pan.x,
            (viewport.height - image_size.height) / 2. + pan.y,
        );

        let measure = {
            let bounds = self.viewport.clone();
            let viewer = cx.weak_entity();
            canvas(
                move |viewport, window, _| {
                    if bounds.replace(viewport).size != viewport.size {
                        let viewer = viewer.clone();
                        window.on_next_frame(move |_, cx| {
                            let _ = viewer.update(cx, |viewer, cx| {
                                viewer.pan = viewer.clamp_pan(viewer.pan);
                                cx.notify();
                            });
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
        };

        let preview = match decoded {
            Some(image) => img(image)
                .id("image")
                .absolute()
                .left(origin.x)
                .top(origin.y)
                .w(image_size.width)
                .h(image_size.height)
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => img(self.image.clone())
                .id("image-loading")
                .absolute()
                .size_full()
                .with_fallback(|| {
                    div()
                        .flex()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .child("Could not display this image.")
                        .into_any_element()
                })
                .into_any_element(),
        };
        let can_pan = image_size.width > viewport.width || image_size.height > viewport.height;
        let theme = cx.theme();
        v_flex()
            .id("image-viewer")
            .track_focus(&self.focus)
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .on_action(cx.listener(|this, _: &FontLarger, _, cx| this.zoom_by(ZOOM_STEP, None, cx)))
            .on_action(
                cx.listener(|this, _: &FontSmaller, _, cx| this.zoom_by(1. / ZOOM_STEP, None, cx)),
            )
            .on_action(cx.listener(|this, _: &FontReset, _, cx| this.set_zoom(None, cx)))
            .child(
                div()
                    .id("image-viewport")
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .when(can_pan, |this| {
                        this.cursor(if self.drag.is_some() {
                            CursorStyle::ClosedHand
                        } else {
                            CursorStyle::OpenHand
                        })
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            window.focus(&this.focus, cx);
                            if can_pan {
                                this.drag = Some(event.position);
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.drag = None;
                            cx.notify();
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.drag = None;
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                        if event.dragging()
                            && let Some(previous) = this.drag
                        {
                            this.drag = Some(event.position);
                            this.move_by(event.position - previous, cx);
                        }
                    }))
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                        let delta = event.delta.pixel_delta(px(36.));
                        if event.modifiers.control {
                            this.zoom_by(
                                ZOOM_STEP.powf((delta.y / px(36.)).clamp(-3., 3.)),
                                Some(event.position),
                                cx,
                            );
                        } else if event.modifiers.shift && delta.x == px(0.) {
                            this.move_by(point(delta.y, px(0.)), cx);
                        } else {
                            this.move_by(delta, cx);
                        }
                        cx.stop_propagation();
                    }))
                    .child(measure)
                    .child(preview),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .text_sm()
                    .child(div().text_color(theme.muted_foreground).when(
                        self.dimensions.width > px(0.),
                        |this| {
                            this.child(format!(
                                "{} × {}",
                                f32::from(self.dimensions.width),
                                f32::from(self.dimensions.height)
                            ))
                        },
                    ))
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("image-zoom-out")
                                    .small()
                                    .ghost()
                                    .icon(gpui_kit::component::IconName::Minus)
                                    .tooltip("Zoom out")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.zoom_by(1. / ZOOM_STEP, None, cx)
                                    })),
                            )
                            .child(
                                div()
                                    .w(px(48.))
                                    .text_center()
                                    .child(format!("{:.0}%", self.scale() * 100.)),
                            )
                            .child(
                                Button::new("image-zoom-in")
                                    .small()
                                    .ghost()
                                    .icon(gpui_kit::component::IconName::Plus)
                                    .tooltip("Zoom in")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.zoom_by(ZOOM_STEP, None, cx)
                                    })),
                            )
                            .child(
                                Button::new("image-actual-size")
                                    .small()
                                    .ghost()
                                    .label("100%")
                                    .tooltip("Actual size")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.set_zoom(Some(1.), cx)),
                                    ),
                            )
                            .child(
                                Button::new("image-fit")
                                    .small()
                                    .ghost()
                                    .label("Fit")
                                    .tooltip("Fit entire image")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.set_zoom(None, cx)),
                                    ),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn fit_respects_both_viewport_axes_and_does_not_enlarge_small_images() {
        let viewport = size(px(1000.), px(624.));
        assert_eq!(fit_scale(size(px(300.), px(2400.)), viewport), 0.25);
        assert_eq!(fit_scale(size(px(1952.), px(300.)), viewport), 0.5);
        assert_eq!(fit_scale(size(px(200.), px(400.)), viewport), 1.);
    }
}
