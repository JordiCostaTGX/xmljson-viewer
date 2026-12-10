use eframe::egui::{
    Context, CursorIcon, Id, Key, LayerId, Order, PointerButton, Pos2, Rect, Shape, Stroke, Vec2,
    vec2,
};

/// Distance from the anchor where nothing moves yet.
const DEAD_ZONE: f32 = 12.0;
const MAX_SPEED: f32 = 6000.0;
const RADIUS: f32 = 14.0;

/// Scrolling that follows the pointer after a middle click, like in web browsers.
///
/// A short middle click starts it and any later click or Escape stops it. Holding the button
/// and moving the pointer also works, and releasing the button stops it.
#[derive(Default)]
pub struct AutoScroll {
    anchor: Option<Pos2>,
    moved: bool,
    frame: u64,
}

pub struct Step {
    /// How much the scroll offset changes in this frame.
    pub offset: Vec2,
    /// The click that stopped the scrolling, which the widget must not treat as its own.
    pub swallowed_click: bool,
    pub active: bool,
}

/// Points per second for a pointer at `distance` from the anchor.
fn speed(distance: f32) -> f32 {
    let excess = distance.abs() - DEAD_ZONE;
    if excess <= 0.0 {
        return 0.0;
    }
    (excess * (6.0 + excess * 0.03)).min(MAX_SPEED) * distance.signum()
}

impl AutoScroll {
    /// Call it once per frame before showing the scroll area of `layer`, whose visible part is
    /// `area`. The axes tell which directions can scroll. Apply the returned offset inside the
    /// scroll area with `Ui::scroll_with_delta_animation`, negated.
    pub fn update(&mut self, ctx: &Context, layer: LayerId, area: Rect, axes: [bool; 2]) -> Step {
        let frame = ctx.cumulative_frame_nr();
        // A widget that was not shown in the previous frame, such as a background tab, lost it.
        if frame > self.frame + 1 {
            self.anchor = None;
        }
        self.frame = frame;
        let (pressed, released, position, clicked, escape, focused, dt) = ctx.input(|input| {
            (
                input.pointer.button_pressed(PointerButton::Middle),
                input.pointer.button_released(PointerButton::Middle),
                input.pointer.latest_pos(),
                input.pointer.button_pressed(PointerButton::Primary)
                    || input.pointer.button_pressed(PointerButton::Secondary),
                input.key_pressed(Key::Escape),
                input.focused,
                input.stable_dt.min(0.1),
            )
        });
        let mut step = Step {
            offset: Vec2::ZERO,
            swallowed_click: false,
            active: false,
        };
        let Some(anchor) = self.anchor else {
            if pressed && ctx.rect_contains_pointer(layer, area) && position.is_some() {
                self.anchor = position;
                self.moved = false;
                step.active = true;
                ctx.request_repaint();
            }
            self.paint(ctx, axes);
            return step;
        };
        let offset = position.map_or(Vec2::ZERO, |position| position - anchor);
        if offset.length() > DEAD_ZONE {
            self.moved = true;
        }
        if pressed || clicked || escape || !focused || (released && self.moved) {
            self.anchor = None;
            step.swallowed_click = pressed || clicked;
            return step;
        }
        step.active = true;
        if axes[0] {
            step.offset.x = speed(offset.x) * dt;
        }
        if axes[1] {
            step.offset.y = speed(offset.y) * dt;
        }
        ctx.set_cursor_icon(CursorIcon::AllScroll);
        ctx.request_repaint();
        self.paint(ctx, axes);
        step
    }

    fn paint(&self, ctx: &Context, axes: [bool; 2]) {
        let Some(anchor) = self.anchor else {
            return;
        };
        let visuals = ctx.global_style().visuals.clone();
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("autoscroll")));
        let color = visuals.text_color();
        painter.circle(
            anchor,
            RADIUS,
            visuals.window_fill.gamma_multiply(0.9),
            Stroke::new(1.5, color),
        );
        painter.circle_filled(anchor, 2.0, color);
        let arrow = |direction: Vec2| {
            let side = vec2(-direction.y, direction.x);
            let tip = anchor + direction * (RADIUS - 3.0);
            let base = anchor + direction * (RADIUS - 7.0);
            Shape::convex_polygon(
                vec![tip, base + side * 2.5, base - side * 2.5],
                color,
                Stroke::NONE,
            )
        };
        if axes[1] {
            painter.add(arrow(vec2(0.0, -1.0)));
            painter.add(arrow(vec2(0.0, 1.0)));
        }
        if axes[0] {
            painter.add(arrow(vec2(-1.0, 0.0)));
            painter.add(arrow(vec2(1.0, 0.0)));
        }
    }

    pub fn active(&self) -> bool {
        self.anchor.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Event, Modifiers, RawInput, pos2};

    #[test]
    fn speed_has_a_dead_zone_and_grows_with_the_distance_up_to_a_limit() {
        assert_eq!(speed(0.0), 0.0);
        assert_eq!(speed(DEAD_ZONE), 0.0);
        assert_eq!(speed(-DEAD_ZONE), 0.0);
        let (near, far) = (speed(DEAD_ZONE + 10.0), speed(DEAD_ZONE + 100.0));
        assert!(0.0 < near && near < far);
        assert_eq!(speed(-DEAD_ZONE - 100.0), -far);
        assert_eq!(speed(10_000.0), MAX_SPEED);
    }

    struct Session {
        ctx: Context,
        scroll: AutoScroll,
        area: Rect,
    }

    impl Session {
        fn new() -> Self {
            Self {
                ctx: Context::default(),
                scroll: AutoScroll::default(),
                area: Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 300.0)),
            }
        }

        fn frame(&mut self, events: Vec<Event>) -> Step {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(800.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut step = None;
            let (scroll, area) = (&mut self.scroll, self.area);
            self.ctx
                .run_ui(input, |ui| {
                    step = Some(scroll.update(ui.ctx(), ui.layer_id(), area, [false, true]));
                })
                .textures_delta
                .clear();
            step.expect("the frame ran")
        }
    }

    fn button(position: Pos2, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton {
            pos: position,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn moved(position: Pos2) -> Event {
        Event::PointerMoved(position)
    }

    #[test]
    fn a_middle_click_scrolls_towards_the_pointer_until_another_click() {
        let mut session = Session::new();
        let anchor = pos2(100.0, 100.0);
        session.frame(vec![moved(anchor)]);
        let started = session.frame(vec![button(anchor, PointerButton::Middle, true)]);
        assert!(started.active && started.offset == Vec2::ZERO);
        session.frame(vec![button(anchor, PointerButton::Middle, false)]);
        assert!(session.scroll.active(), "a short click keeps scrolling");

        let below = pos2(100.0, 200.0);
        let down = session.frame(vec![moved(below)]);
        assert!(
            down.offset.y > 0.0 && down.offset.x == 0.0,
            "{:?}",
            down.offset
        );
        let up = session.frame(vec![moved(pos2(100.0, 20.0))]);
        assert!(up.offset.y < 0.0);
        let inside = session.frame(vec![moved(pos2(100.0, 105.0))]);
        assert_eq!(inside.offset, Vec2::ZERO);

        let stopped = session.frame(vec![button(below, PointerButton::Primary, true)]);
        assert!(stopped.swallowed_click && !stopped.active);
        assert!(!session.scroll.active());
        assert_eq!(session.frame(vec![moved(below)]).offset, Vec2::ZERO);
    }

    #[test]
    fn dragging_with_the_middle_button_held_stops_on_release() {
        let mut session = Session::new();
        let anchor = pos2(100.0, 100.0);
        session.frame(vec![moved(anchor)]);
        session.frame(vec![button(anchor, PointerButton::Middle, true)]);
        let below = pos2(100.0, 220.0);
        assert!(session.frame(vec![moved(below)]).offset.y > 0.0);
        session.frame(vec![button(below, PointerButton::Middle, false)]);
        assert!(!session.scroll.active());
    }

    #[test]
    fn it_only_starts_inside_the_area_and_stops_when_the_widget_is_not_shown() {
        let mut session = Session::new();
        let outside = pos2(500.0, 100.0);
        session.frame(vec![moved(outside)]);
        session.frame(vec![button(outside, PointerButton::Middle, true)]);
        assert!(!session.scroll.active());

        let inside = pos2(100.0, 100.0);
        session.frame(vec![moved(inside)]);
        session.frame(vec![button(inside, PointerButton::Middle, true)]);
        assert!(session.scroll.active());
        // Frames pass without the widget, as when another tab is shown.
        session
            .ctx
            .run_ui(RawInput::default(), |_| {})
            .textures_delta
            .clear();
        session
            .ctx
            .run_ui(RawInput::default(), |_| {})
            .textures_delta
            .clear();
        session.frame(vec![]);
        assert!(!session.scroll.active());
    }
}
