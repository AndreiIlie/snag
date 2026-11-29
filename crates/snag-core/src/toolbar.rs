use crate::annotation::{Colour, Tool, Width};
use crate::geometry::{PixelRect, Point, ScaleFactor};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Copy,
    Save,
    Cancel,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Tool(Tool),
    Undo,
    Redo,
    Colour(Colour),
    Width(Width),
    /// Copy the monitor under the pointer and close.
    CaptureMonitor,
    /// Copy every screen and close.
    CaptureAll,
    Close(Action),
}

/// The resting bar, shown before a region exists, holds only the quick captures and Cancel.
fn groups(resting: bool, multi_monitor: bool) -> impl Iterator<Item = (u32, Button)> {
    Tool::ALL
        .into_iter()
        .map(|x| (0, Button::Tool(x)))
        .chain([(1, Button::Undo), (1, Button::Redo)])
        .chain(Colour::ALL.into_iter().map(|x| (2, Button::Colour(x))))
        .chain(Width::ALL.into_iter().map(|x| (3, Button::Width(x))))
        .filter(move |_| !resting)
        .chain(
            [(4, Button::CaptureMonitor), (4, Button::CaptureAll)]
                .into_iter()
                .filter(move |b| multi_monitor || b.1 != Button::CaptureMonitor),
        )
        .chain(
            [Action::Copy, Action::Save, Action::Cancel]
                .into_iter()
                .filter(move |a| !resting || *a == Action::Cancel)
                .map(|x| (5, Button::Close(x))),
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Toolbar {
    left: u32,
    top: u32,
    side: u32,
    gap: u32,
    resting: bool,
    multi_monitor: bool,
}

impl Toolbar {
    /// Button side, gap, and total width for the window.
    fn measure(
        window: (u32, u32),
        scale: ScaleFactor,
        resting: bool,
        multi_monitor: bool,
    ) -> Option<(u32, u32, u32)> {
        let (width, height) = window;
        let count = groups(resting, multi_monitor).count() as u32;
        if width < count || height == 0 {
            return None;
        }
        let px = |logical: f64| (logical * scale.get()).round().max(1.0) as u32;
        let spaces = count - 1 + if resting { 1 } else { 5 };
        let gap = px(4.0).min(width / (8 * count + spaces));
        let side = px(32.0).min((width - gap * spaces) / count).min(height);
        Some((side, gap, count * side + spaces * gap))
    }

    pub fn place(
        region: PixelRect,
        window: (u32, u32),
        scale: ScaleFactor,
        multi_monitor: bool,
    ) -> Option<Self> {
        let (side, gap, total) = Self::measure(window, scale, false, multi_monitor)?;
        let height = window.1;
        let left = region.right().saturating_sub(total);
        let below = region.bottom().saturating_add(gap);
        let top = if below <= height - side {
            below
        } else if region.top() >= side.saturating_add(gap) {
            region.top() - side - gap
        } else {
            region.bottom().saturating_sub(side.saturating_add(gap))
        };
        Some(Self {
            left,
            top,
            side,
            gap,
            resting: false,
            multi_monitor,
        })
    }

    /// The compact bar at the bottom centre of a window with no region yet.
    pub fn place_resting(
        window: (u32, u32),
        scale: ScaleFactor,
        multi_monitor: bool,
    ) -> Option<Self> {
        let (side, gap, total) = Self::measure(window, scale, true, multi_monitor)?;
        let padding = (24.0 * scale.get()).round() as u32;
        Some(Self {
            left: (window.0 - total) / 2,
            top: (window.1 - side).saturating_sub(padding),
            side,
            gap,
            resting: true,
            multi_monitor,
        })
    }

    pub fn buttons(self) -> impl Iterator<Item = (Button, PixelRect)> {
        let mut groups = groups(self.resting, self.multi_monitor).peekable();
        let first = groups.peek().map_or(0, |g| g.0);
        groups.enumerate().map(move |(i, (group, action))| {
            let left = self.left + i as u32 * (self.side + self.gap) + (group - first) * self.gap;
            let rect =
                PixelRect::new(left, self.top, left + self.side, self.top + self.side).unwrap();
            (action, rect)
        })
    }

    pub fn hit(self, point: Point) -> Option<Button> {
        self.buttons().find_map(|(action, rect)| {
            ((f64::from(rect.left())..f64::from(rect.right())).contains(&point.x)
                && (f64::from(rect.top())..f64::from(rect.bottom())).contains(&point.y))
            .then_some(action)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn placement_size_and_hit_zones_follow_the_window() {
        for factor in [1.0, 2.0] {
            let scale = ScaleFactor::new(factor).unwrap();
            let side = (32.0 * factor) as u32;
            let gap = (4.0 * factor) as u32;
            for (top, bottom, expected) in [
                (20, 80, 80 + gap),
                (200, 250, 200 - side - gap),
                (0, 260, 260 - side - gap),
            ] {
                let rect = PixelRect::new(1, top, 1900, bottom).unwrap();
                let bar = Toolbar::place(rect, (1920, 260), scale, true).unwrap();
                assert_eq!(bar.top, expected);
                for (action, button) in bar.buttons() {
                    assert_eq!((button.width(), button.height()), (side, side));
                    assert_eq!(
                        bar.hit(Point {
                            x: button.left().into(),
                            y: expected.into()
                        }),
                        Some(action)
                    );
                    assert_eq!(
                        bar.hit(Point {
                            x: button.right().into(),
                            y: expected.into()
                        }),
                        None
                    );
                }
                assert_eq!(bar.buttons().last().unwrap().1.right(), 1900);
            }
        }
        let bar = Toolbar::place(
            PixelRect::new(0, 0, 1, 1).unwrap(),
            (48, 3),
            ScaleFactor::ONE,
            false,
        )
        .unwrap();
        assert_eq!(bar.buttons().count(), 24);
        assert_eq!(bar.buttons().nth(8).unwrap().0, Button::Tool(Tool::Text));
        let expected = Tool::ALL
            .map(Button::Tool)
            .into_iter()
            .chain([Button::Undo, Button::Redo])
            .chain(Colour::ALL.map(Button::Colour))
            .chain(Width::ALL.map(Button::Width))
            .chain([Button::CaptureAll])
            .chain([Action::Copy, Action::Save, Action::Cancel].map(Button::Close));
        assert!(bar.buttons().map(|(button, _)| button).eq(expected));
        assert_eq!(bar.left, 0);
        assert!(
            bar.buttons()
                .all(|(_, r)| r.right() <= 48 && r.bottom() <= 3)
        );
    }

    #[test]
    fn quick_captures_sit_before_the_closing_buttons_and_rest_at_the_bottom_centre() {
        let quick = [Button::CaptureMonitor, Button::CaptureAll];
        let close = [Action::Copy, Action::Save, Action::Cancel].map(Button::Close);
        let region = PixelRect::new(100, 100, 1800, 600).unwrap();
        let full = Toolbar::place(region, (1920, 1080), ScaleFactor::ONE, true).unwrap();
        let buttons: Vec<_> = full.buttons().map(|(button, _)| button).collect();
        assert_eq!(
            buttons[buttons.len() - 5..],
            [&quick[..], &close[..]].concat()
        );
        for (multi_monitor, expected) in [
            (true, &[quick[0], quick[1], close[2]][..]),
            (false, &[quick[1], close[2]][..]),
        ] {
            for (window, factor) in [((1920, 1080), 1.0), ((3840, 2160), 2.0), ((60, 20), 1.0)] {
                let scale = ScaleFactor::new(factor).unwrap();
                let bar = Toolbar::place_resting(window, scale, multi_monitor).unwrap();
                let rects: Vec<_> = bar.buttons().collect();
                assert!(rects.iter().map(|(button, _)| button).eq(expected));
                let (first, last) = (rects[0].1, rects[rects.len() - 1].1);
                assert!(first.left().abs_diff(window.0 - last.right()) <= 1);
                assert!(last.bottom() <= window.1);
                if window.1 > 100 {
                    assert_eq!(window.1 - last.bottom(), (24.0 * factor) as u32);
                    assert_eq!(first.width(), (32.0 * factor) as u32);
                }
                assert_eq!(
                    bar.hit(Point {
                        x: last.left().into(),
                        y: last.top().into()
                    }),
                    Some(close[2])
                );
            }
        }
    }
}
