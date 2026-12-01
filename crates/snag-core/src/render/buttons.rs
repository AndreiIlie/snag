use crate::{
    annotation::Tool,
    geometry::PixelRect,
    overlay::Overlay,
    toolbar::{Action, Button, Toolbar},
};
use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, PathBuilder, PixmapMut, Rect, Stroke, Transform,
};

pub(super) fn draw(
    frame: &mut PixmapMut<'_>,
    overlay: &Overlay,
    monitor: usize,
    snap: Option<([i64; 4], PixelRect)>,
) {
    let bar = overlay.toolbar_at(monitor);
    let Some((edges @ [l, t, r, b], window)) = snap else {
        return draw_icons(frame, bar, None, overlay);
    };
    let view = overlay.view_at(monitor);
    let (width, height) = (i64::from(frame.width()), i64::from(frame.height()));
    let Some(area) = PixelRect::new(
        l.clamp(0, width) as u32,
        t.clamp(0, height) as u32,
        r.clamp(0, width) as u32,
        b.clamp(0, height) as u32,
    ) else {
        return draw_icons(frame, bar, None, overlay);
    };
    let visible = || {
        overlay
            .displayed_pixels(view)
            .filter_map(|out| area.intersection(out)?.intersection(window))
    };
    // Entering this monitor moves the resting toolbar here before the next
    // repaint. Its hit rectangles must already be clear of snap-button paint.
    let mut toolbar_hits = bar
        .or_else(|| overlay.rest_bar(monitor))
        .into_iter()
        .flat_map(Toolbar::buttons)
        .filter_map(|(_, hit)| hit.intersection(area))
        .peekable();
    if toolbar_hits.peek().is_none() && visible().any(|part| part == area) {
        return draw_icons(frame, bar, Some(edges), overlay);
    }

    // Keep the icon centered when part falls in a gap or outside the frame.
    // Copy only the displayed spans of the button-sized tile.
    let x = area.left();
    let y = area.top();
    let rect =
        tiny_skia::IntRect::from_xywh(x as i32, y as i32, area.width(), area.height()).unwrap();
    let mut tile = frame.as_ref().clone_rect(rect).unwrap();
    let [x0, y0] = [i64::from(x), i64::from(y)];
    draw_icons(
        &mut tile.as_mut(),
        None,
        Some([l - x0, t - y0, r - x0, b - y0]),
        overlay,
    );
    let stride = frame.width() as usize;
    let rows = |part: PixelRect| {
        let count = part.width() as usize;
        (part.top()..part.bottom()).map(move |row| {
            let local = (row - y) as usize * area.width() as usize + (part.left() - x) as usize;
            let screen = row as usize * stride + part.left() as usize;
            (local..local + count, screen..screen + count)
        })
    };
    // The toolbar owns its rectangular hit areas, including the transparent
    // corners of each rounded button. Keep their original background.
    for (local, screen) in toolbar_hits.flat_map(rows) {
        tile.pixels_mut()[local].copy_from_slice(&frame.as_ref().pixels()[screen]);
    }
    for (local, screen) in visible().flat_map(rows) {
        frame.pixels_mut()[screen].copy_from_slice(&tile.pixels()[local]);
    }
    draw_icons(frame, bar, None, overlay);
}

fn draw_icons(
    frame: &mut PixmapMut<'_>,
    bar: Option<Toolbar>,
    snap: Option<[i64; 4]>,
    overlay: &Overlay,
) {
    if bar.is_none() && snap.is_none() {
        return;
    }
    // All icons use the same 32-unit square, scaled with their hit boxes.
    let mut background = PathBuilder::new();
    background.move_to(5.0, 0.0);
    background.line_to(27.0, 0.0);
    background.quad_to(32.0, 0.0, 32.0, 5.0);
    background.line_to(32.0, 27.0);
    background.quad_to(32.0, 32.0, 27.0, 32.0);
    background.line_to(5.0, 32.0);
    background.quad_to(0.0, 32.0, 0.0, 27.0);
    background.line_to(0.0, 5.0);
    background.quad_to(0.0, 0.0, 5.0, 0.0);
    background.close();
    let background = background.finish().unwrap();
    let mut dark = Paint::default();
    dark.set_color_rgba8(33, 37, 43, 255);
    let mut white = Paint::default();
    white.set_color_rgba8(255, 255, 255, 255);
    let stroke = Stroke {
        width: 2.0,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    let toolbar = bar
        .into_iter()
        .flat_map(Toolbar::buttons)
        .map(|(button, rect)| {
            (
                Some(button),
                [
                    i64::from(rect.left()),
                    rect.top().into(),
                    rect.right().into(),
                    rect.bottom().into(),
                ],
            )
        });
    for (action, [left, top, right, bottom]) in
        snap.into_iter().map(|edges| (None, edges)).chain(toolbar)
    {
        let transform = Transform::from_row(
            (right - left) as f32 / 32.0,
            0.0,
            0.0,
            (bottom - top) as f32 / 32.0,
            left as f32,
            top as f32,
        );
        let mut active = Paint::default();
        active.set_color_rgba8(28, 104, 172, 255);
        frame.fill_path(
            &background,
            if action.is_some_and(|button| overlay.active(button)) {
                &active
            } else {
                &dark
            },
            FillRule::Winding,
            transform,
            None,
        );
        let mut icon = PathBuilder::new();
        let polyline = |p: &mut PathBuilder, coords: &[(f32, f32)]| {
            p.move_to(coords[0].0, coords[0].1);
            for &(x, y) in &coords[1..] {
                p.line_to(x, y);
            }
        };
        let Some(action) = action else {
            icon.push_rect(Rect::from_xywh(6., 8., 20., 16.).unwrap());
            polyline(&mut icon, &[(6., 13.), (26., 13.)]);
            frame.stroke_path(&icon.finish().unwrap(), &white, &stroke, transform, None);
            continue;
        };
        match action {
            Button::Tool(Tool::Arrow) => {
                polyline(&mut icon, &[(7., 24.), (24., 7.), (21., 17.)]);
                polyline(&mut icon, &[(24., 7.), (14., 10.)]);
            }
            Button::Tool(Tool::Line) => polyline(&mut icon, &[(7., 24.), (24., 7.)]),
            Button::Tool(Tool::Rectangle) => {
                icon.push_rect(Rect::from_xywh(6., 9., 20., 14.).unwrap())
            }
            Button::Tool(Tool::Ellipse) => {
                icon.push_oval(Rect::from_xywh(6., 8., 20., 16.).unwrap())
            }
            Button::Tool(Tool::Pen) => {
                icon.move_to(5., 23.);
                icon.cubic_to(13., -1., 12., 28., 18., 18.);
                icon.quad_to(22., 10., 26., 10.);
            }
            Button::Tool(Tool::Highlighter) => {
                polyline(
                    &mut icon,
                    &[
                        (8., 18.),
                        (20., 6.),
                        (26., 12.),
                        (14., 24.),
                        (8., 18.),
                        (6., 26.),
                        (14., 24.),
                    ],
                );
            }
            Button::Tool(Tool::Pixelate) => {
                for (x, y) in [(7., 7.), (16., 7.), (7., 16.), (16., 16.)] {
                    icon.push_rect(Rect::from_xywh(x, y, 6., 6.).unwrap());
                }
            }
            Button::Tool(Tool::Counter) => {
                icon.push_circle(16., 16., 10.);
                polyline(&mut icon, &[(13., 14.), (16., 11.), (16., 21.)]);
            }
            Button::Tool(Tool::Text) => {
                polyline(&mut icon, &[(7., 8.), (25., 8.)]);
                polyline(&mut icon, &[(16., 8.), (16., 25.)]);
            }
            Button::Undo | Button::Redo => {
                let x = |n| if action == Button::Redo { 32. - n } else { n };
                icon.move_to(x(25.), 23.);
                icon.quad_to(x(25.), 12., x(16.), 12.);
                icon.line_to(x(7.), 12.);
                polyline(&mut icon, &[(x(13.), 6.), (x(7.), 12.), (x(13.), 18.)]);
            }
            Button::Colour(c) => {
                let [r, g, b] = c.rgb();
                let mut paint = Paint::default();
                paint.set_color_rgba8(r, g, b, 255);
                icon.push_circle(16., 16., 9.);
                frame.fill_path(
                    &icon.finish().unwrap(),
                    &paint,
                    FillRule::Winding,
                    transform,
                    None,
                );
                continue;
            }
            Button::Width(w) => {
                icon.push_circle(16., 16., w.logical() as f32);
                frame.fill_path(
                    &icon.finish().unwrap(),
                    &white,
                    FillRule::Winding,
                    transform,
                    None,
                );
                continue;
            }
            Button::CaptureMonitor => {
                icon.push_rect(Rect::from_xywh(6., 8., 20., 13.).unwrap());
                polyline(&mut icon, &[(16., 21.), (16., 25.)]);
                polyline(&mut icon, &[(11., 25.), (21., 25.)]);
            }
            Button::CaptureAll => {
                for x in [4., 17.] {
                    icon.push_rect(Rect::from_xywh(x, 10., 11., 9.).unwrap());
                    polyline(&mut icon, &[(x + 3., 23.), (x + 8., 23.)]);
                }
            }
            Button::Close(Action::Copy) => {
                icon.move_to(10.0, 20.0);
                icon.line_to(8.0, 20.0);
                icon.line_to(8.0, 8.0);
                icon.line_to(19.0, 8.0);
                icon.line_to(19.0, 10.0);
                icon.push_rect(Rect::from_xywh(12.0, 12.0, 11.0, 13.0).unwrap());
            }
            Button::Close(Action::Save) => {
                icon.move_to(16.0, 7.0);
                icon.line_to(16.0, 19.0);
                icon.move_to(11.0, 14.0);
                icon.line_to(16.0, 19.0);
                icon.line_to(21.0, 14.0);
                icon.move_to(8.0, 20.0);
                icon.line_to(8.0, 24.0);
                icon.line_to(24.0, 24.0);
                icon.line_to(24.0, 20.0);
            }
            Button::Close(Action::Cancel) => {
                icon.move_to(10.0, 10.0);
                icon.line_to(22.0, 22.0);
                icon.move_to(22.0, 10.0);
                icon.line_to(10.0, 22.0);
            }
        }
        frame.stroke_path(&icon.finish().unwrap(), &white, &stroke, transform, None);
    }
}
