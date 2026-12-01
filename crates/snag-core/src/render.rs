pub(crate) mod annotations;
mod backdrop;
mod buttons;
pub(crate) mod mosaic;
mod path;

use crate::{
    geometry::{PixelRect, ScaleFactor},
    overlay::Overlay,
    selection::{Handle, Selection, handle_size},
    view::View,
};
pub use backdrop::Backdrop;
use std::{error::Error, fmt};
use tiny_skia::{IntRect, Paint, PixmapMut, Rect, Transform};

const DIM: [u8; 4] = [0, 0, 0, 128];
const BORDER: [u8; 4] = [60, 155, 255, 255];
const HANDLE: [u8; 4] = [255, 255, 255, 255];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderError {
    InvalidBuffer,
    SelectionOutsideImage,
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidBuffer => "invalid overlay buffer size",
            Self::SelectionOutsideImage => "selection extends outside the screenshot",
        })
    }
}
impl Error for RenderError {}

/// Write one tightly packed premultiplied RGBA8 frame into the caller's buffer.
pub fn render_overlay(
    backdrop: &mut Backdrop<'_>,
    overlay: &Overlay,
    buffer: &mut [u8],
) -> Result<(), RenderError> {
    render_overlay_for(backdrop, overlay, 0, buffer)
}

/// Write the frame of one monitor's window.
pub fn render_overlay_for(
    backdrop: &mut Backdrop<'_>,
    overlay: &Overlay,
    monitor: usize,
    buffer: &mut [u8],
) -> Result<(), RenderError> {
    let view = overlay.view_at(monitor);
    let scale = overlay.scale_at(monitor);
    let (width, height) = view.window;
    if buffer.len() as u64 / 4 != u64::from(width) * u64::from(height)
        || !buffer.len().is_multiple_of(4)
    {
        return Err(RenderError::InvalidBuffer);
    }
    if overlay
        .crop()
        .is_some_and(|r| r.right() > view.capture.0 || r.bottom() > view.capture.1)
    {
        return Err(RenderError::SelectionOutsideImage);
    }
    let mut frame =
        PixmapMut::from_bytes(buffer, width, height).ok_or(RenderError::InvalidBuffer)?;
    backdrop.draw(view, monitor, overlay.monitor_count(), &mut frame)?;
    let bounds = view.bounds;
    let ts = Transform::from_row(
        view.scale_x as f32,
        0.,
        0.,
        view.scale_y as f32,
        (f64::from(bounds.left()) - f64::from(view.source.left()) * view.scale_x) as f32,
        (f64::from(bounds.top()) - f64::from(view.source.top()) * view.scale_y) as f32,
    );
    backdrop.mosaics.update(backdrop.image, overlay.layers())?;
    annotations::draw_layers(&mut frame, ts, overlay.layers(), |i, _| {
        backdrop.mosaics.get(i)
    });
    if (bounds.width(), bounds.height()) != view.window {
        // Fill the margins after painting strokes that cross the capture edges.
        let black = tiny_skia::PremultipliedColorU8::from_rgba(0, 0, 0, 255).unwrap();
        for (y, row) in frame
            .pixels_mut()
            .chunks_exact_mut(width as usize)
            .enumerate()
        {
            if (bounds.top() as usize..bounds.bottom() as usize).contains(&y) {
                row[..bounds.left() as usize].fill(black);
                row[bounds.right() as usize..].fill(black);
            } else {
                row.fill(black);
            }
        }
    }
    draw_selection(&mut frame, view, overlay.selection(), scale);
    let border_width = scale.get().round().max(1.) as f32;
    if let Some([x, top, bottom]) = overlay.text_caret() {
        let x = (x * ts.sx + ts.tx).round();
        annotations::fill_border(
            &mut frame,
            bounds,
            [
                x,
                top * ts.sy + ts.ty,
                x + border_width,
                bottom * ts.sy + ts.ty,
            ],
        );
    }
    if let Some(shape) = overlay.selected() {
        annotations::marker(&mut frame, shape, ts, bounds, border_width);
    }
    let snap = overlay.hover.and_then(|hover| {
        let rect = view.visible_pixels(hover.rect)?;
        draw_outline(&mut frame, view, hover.rect, rect, scale);
        Some((hover.button_edges(monitor, view)?, rect))
    });
    buttons::draw(&mut frame, overlay, monitor, snap);
    Ok(())
}

/// Convert premultiplied RGBA over black to native presentation words in place.
pub fn pack_frame(words: &mut [u32]) {
    for word in words {
        let [r, g, b, _] = word.to_ne_bytes();
        *word = u32::from_be_bytes([0, r, g, b]);
    }
}

fn draw_selection(
    frame: &mut PixmapMut<'_>,
    view: View,
    selection: Option<Selection>,
    scale: ScaleFactor,
) {
    let clip = PixelRect::new(0, 0, frame.width(), frame.height()).unwrap();
    let (width, height) = (f64::from(frame.width()), f64::from(frame.height()));
    let mut fill = |left: f64, top: f64, right: f64, bottom: f64, color| {
        fill_clipped(
            frame,
            clip,
            [left as f32, top as f32, right as f32, bottom as f32],
            color,
        );
    };
    let Some((selection, rect)) = selection.and_then(|s| Some((s, view.window_rect(s.rect())?)))
    else {
        fill(0.0, 0.0, width, height, DIM);
        return;
    };
    let left = f64::from(rect.left());
    let top = f64::from(rect.top());
    let right = f64::from(rect.right());
    let bottom = f64::from(rect.bottom());
    fill(0.0, 0.0, width, top, DIM);
    fill(0.0, bottom, width, height, DIM);
    fill(0.0, top, left, bottom, DIM);
    fill(right, top, width, bottom, DIM);

    draw_outline(frame, view, selection.rect(), rect, scale);

    let side = handle_size(scale).min(2.0 * width.max(height) + 2.0);
    for handle in Handle::ALL {
        let center = view.window_point(selection.handle_position(handle));
        let x = center.x as f64 - (side / 2.0).floor();
        let y = center.y as f64 - (side / 2.0).floor();
        fill_clipped(
            frame,
            clip,
            [x as f32, y as f32, (x + side) as f32, (y + side) as f32],
            HANDLE,
        );
    }
}

fn draw_outline(
    frame: &mut PixmapMut<'_>,
    view: View,
    region: PixelRect,
    rect: PixelRect,
    scale: ScaleFactor,
) {
    let (left, top, right, bottom) = (
        f64::from(rect.left()),
        f64::from(rect.top()),
        f64::from(rect.right()),
        f64::from(rect.bottom()),
    );
    let mut fill = |left: f64, top: f64, right: f64, bottom: f64| {
        fill_clipped(
            frame,
            view.bounds,
            [left as f32, top as f32, right as f32, bottom as f32],
            BORDER,
        );
    };
    let stroke = scale.get().round().max(1.0);
    // An edge that lies on another monitor leaves no border at the seam.
    let [draw_left, draw_right, draw_top, draw_bottom] = view.outline_sides(region);
    if draw_top {
        fill(left, top, right, (top + stroke).min(bottom));
    }
    if draw_bottom {
        fill(left, (bottom - stroke).max(top), right, bottom);
    }
    if draw_left {
        fill(left, top, (left + stroke).min(right), bottom);
    }
    if draw_right {
        fill((right - stroke).max(left), top, right, bottom);
    }
}

fn fill_clipped(
    frame: &mut PixmapMut<'_>,
    clip: PixelRect,
    [left, top, right, bottom]: [f32; 4],
    [red, green, blue, alpha]: [u8; 4],
) {
    let clip = IntRect::from_ltrb(
        clip.left() as i32,
        clip.top() as i32,
        clip.right() as i32,
        clip.bottom() as i32,
    )
    .unwrap();
    // tiny-skia's non-antialiased fill rounds up to at least one pixel per axis.
    let Some(rect) = Rect::from_ltrb(
        left.max(clip.left() as f32),
        top.max(clip.top() as f32),
        right.min(clip.right() as f32),
        bottom.min(clip.bottom() as f32),
    )
    .filter(|rect| !rect.is_empty() && rect.round().is_some_and(|pixels| clip.contains(&pixels))) else {
        return;
    };
    let mut paint = Paint {
        anti_alias: false,
        ..Paint::default()
    };
    paint.set_color_rgba8(red, green, blue, alpha);
    frame.fill_rect(rect, &paint, Transform::identity(), None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{geometry::Point, image::RgbaImage};

    #[test]
    fn snap_button_leaves_toolbar_hit_rectangles_clear() {
        use crate::overlay::WindowFrame;
        let size = (240, 240);
        let view = View::fit(size, size).unwrap();
        let image = RgbaImage::new(240, 240, [200, 200, 200, 255].repeat(240 * 240)).unwrap();
        let mut backdrop = Backdrop::new(&image);
        let window = WindowFrame {
            rect: PixelRect::new(40, 120, 160, 240).unwrap(),
            stack: 0.into(),
        };
        let gap = vec![
            PixelRect::new(0, 0, 86, 240).unwrap(),
            PixelRect::new(92, 0, 240, 240).unwrap(),
        ];
        for outputs in [vec![], gap] {
            let mut overlay = Overlay::new(view, ScaleFactor::ONE);
            overlay.set_windows(vec![window], outputs);
            let mut before = vec![0; 240 * 240 * 4];
            render_overlay(&mut backdrop, &overlay, &mut before).unwrap();
            overlay.pointer_moved(Point { x: 100., y: 180. });
            let mut after = vec![0; before.len()];
            render_overlay(&mut backdrop, &overlay, &mut after).unwrap();
            let center = 4 * (180 * 240 + 100);
            assert_ne!(before[center], after[center]);
            for (_, hit) in overlay.toolbar().unwrap().buttons() {
                for y in hit.top()..hit.bottom() {
                    let start = 4 * (y * 240 + hit.left()) as usize;
                    let end = start + 4 * hit.width() as usize;
                    assert_eq!(&after[start..end], &before[start..end]);
                }
            }
        }
    }

    #[test]
    fn inactive_monitor_reserves_the_toolbar_space_for_pointer_entry() {
        use crate::overlay::WindowFrame;
        let capture = (240, 480);
        let views = [0, 240].map(|y| {
            let slice = PixelRect::new(0, y, 240, y + 240).unwrap();
            (
                View::slice(capture, slice, (240, 240)).unwrap(),
                ScaleFactor::ONE,
            )
        });
        let mut overlay = Overlay::new_monitors(views.into()).unwrap();
        let rect = PixelRect::new(40, 160, 196, 280).unwrap();
        overlay.set_windows(
            vec![WindowFrame {
                rect,
                stack: 0.into(),
            }],
            vec![],
        );
        overlay.pointer_moved_at(1, Point { x: 118., y: 10. });
        assert!(overlay.toolbar_at(0).is_none());

        let image = RgbaImage::new(240, 480, [200, 200, 200, 255].repeat(240 * 480)).unwrap();
        let mut buffer = vec![0; 240 * 240 * 4];
        render_overlay_for(&mut Backdrop::new(&image), &overlay, 0, &mut buffer).unwrap();
        let pixel = |y: usize| buffer.as_chunks::<4>().0[y * 240 + 118];
        assert_eq!(pixel(214), [100, 100, 100, 255]); // Copy All on pointer entry
        assert_ne!(pixel(220), pixel(214)); // reachable window center
        overlay.pointer_left_at(1);
        overlay.pointer_moved_at(0, Point { x: 118., y: 220. });
        overlay.press();
        assert_eq!(overlay.release().1, None);
        assert_eq!(overlay.crop(), Some(rect));
    }

    #[test]
    fn overview_clips_a_centered_button_at_the_display_edge() {
        use crate::{
            overlay::{Cursor, WindowFrame},
            toolbar::Action,
        };
        let size = (160, 100);
        let view = View::fit(size, (80, 50)).unwrap();
        let mut overlay =
            Overlay::new(view, ScaleFactor::ONE).with_accept_on_select(Some(Action::Copy));
        let frame = WindowFrame {
            rect: PixelRect::new(26, 34, 120, 94).unwrap(),
            stack: 0.into(),
        };
        overlay.set_windows(
            vec![frame],
            vec![
                PixelRect::new(0, 0, 80, 100).unwrap(),
                PixelRect::new(80, 0, 160, 50).unwrap(),
            ],
        );
        let image = RgbaImage::new(size.0, size.1, [200, 200, 200, 255].repeat(160 * 100)).unwrap();
        let mut backdrop = Backdrop::new(&image);
        let mut buffer = vec![0; 80 * 50 * 4];
        render_overlay(&mut backdrop, &overlay, &mut buffer).unwrap();
        let pixel = |buffer: &[u8], x: usize| buffer.as_chunks::<4>().0[32 * 80 + x];
        let background = pixel(&buffer, 42);
        overlay.pointer_moved(Point { x: 36., y: 32. });
        assert_eq!(overlay.cursor(), Cursor::Arrow);
        render_overlay(&mut backdrop, &overlay, &mut buffer).unwrap();
        assert_ne!(pixel(&buffer, 38), background);
        assert_eq!(pixel(&buffer, 42), background);
        overlay.pointer_moved(Point { x: 42., y: 32. });
        assert_eq!(overlay.cursor(), Cursor::Crosshair);
    }

    #[test]
    fn hovered_frame_and_button_span_a_scaled_seam_without_an_internal_border() {
        use crate::overlay::WindowFrame;
        use crate::toolbar::Action;
        let capture = (300, 200);
        let views = [
            (PixelRect::new(0, 0, 100, 200).unwrap(), (100, 200)),
            (PixelRect::new(100, 0, 300, 200).unwrap(), (100, 100)),
        ];
        let mut overlay = Overlay::new_monitors(
            views
                .map(|(source, size)| {
                    (
                        View::slice(capture, source, size).unwrap(),
                        ScaleFactor::ONE,
                    )
                })
                .into(),
        )
        .unwrap()
        .with_accept_on_select(Some(Action::Copy));
        let rect = PixelRect::new(20, 20, 180, 100).unwrap();
        overlay.set_windows(
            vec![WindowFrame {
                rect,
                stack: 0.into(),
            }],
            vec![],
        );
        overlay.pointer_moved_at(0, Point { x: 22., y: 35. });
        let image = RgbaImage::new(300, 200, [200, 200, 200, 255].repeat(300 * 200)).unwrap();
        let mut backdrop = Backdrop::new(&image);
        for (monitor, (_, (width, height))) in views.into_iter().enumerate() {
            let mut frame = vec![0; (width * height * 4) as usize];
            render_overlay_for(&mut backdrop, &overlay, monitor, &mut frame).unwrap();
            let pixel = |x, y| frame.as_chunks::<4>().0[(y * width + x) as usize];
            let (border, seam, button, glyph) = if monitor == 0 {
                ((40, 20), (99, 23), (95, 40), (96, 54))
            } else {
                ((15, 10), (0, 11), (2, 20), (2, 27))
            };
            assert_eq!(pixel(border.0, border.1), BORDER);
            assert_eq!(pixel(seam.0, seam.1), [100, 100, 100, 255]);
            assert_eq!(pixel(button.0, button.1), [33, 37, 43, 255]);
            assert_eq!(pixel(glyph.0, glyph.1), [255, 255, 255, 255]);
        }
        // The same centered button owns both sides of the seam during a grab.
        overlay.pointer_moved_at(0, Point { x: 99., y: 60. });
        overlay.press();
        assert!(overlay.is_dragging());
        overlay.pointer_moved_on(0, 1, Point { x: 1., y: 30. });
        assert_eq!(overlay.release().1, Some(Action::Copy));
        assert_eq!(overlay.crop(), Some(rect));
    }

    #[test]
    fn fitted_frame_draws_letterbox_crop_and_toolbar_and_packs_in_place() {
        let image = RgbaImage::new(400, 200, [200, 60, 10, 255].repeat(400 * 200)).unwrap();
        let view = View::fit((400, 200), (200, 200)).unwrap();
        let mut overlay = Overlay::new(view, ScaleFactor::ONE);
        overlay.pointer_moved(Point { x: 20.0, y: 70.0 });
        overlay.press();
        overlay.pointer_moved(Point { x: 130.0, y: 120.0 });
        overlay.release();
        let mut backdrop = Backdrop::new(&image);
        let mut words = vec![0; 200 * 200];
        render_overlay(
            &mut backdrop,
            &overlay,
            bytemuck::cast_slice_mut(&mut words),
        )
        .unwrap();
        pack_frame(&mut words);
        assert_eq!(words[0], 0);
        assert_eq!(words[60 * 200 + 5], 0x641e05);
        assert_eq!(words[90 * 200 + 60], 0xc83c0a);
        for (button, r) in overlay.toolbar().unwrap().buttons() {
            let background = if overlay.active(button) {
                0x1c68ac
            } else {
                0x21252b
            };
            // In compact buttons an antialiased icon can reach the top row.
            assert!(
                (r.top()..r.bottom()).any(|y| {
                    let row = (y * 200) as usize;
                    words[row + r.left() as usize..row + r.right() as usize].contains(&background)
                }),
                "{button:?}"
            );
        }
        let first = words.clone();
        render_overlay(
            &mut backdrop,
            &overlay,
            bytemuck::cast_slice_mut(&mut words),
        )
        .unwrap();
        pack_frame(&mut words);
        assert_eq!(words, first);
    }

    #[test]
    fn renders_dim_selection_and_scaled_controls_into_reused_buffer() {
        let image = RgbaImage::new(80, 80, [255, 0, 0, 128].repeat(80 * 80)).unwrap();
        let view = View::fit((80, 80), (80, 80)).unwrap();
        let mut overlay = Overlay::new(view, ScaleFactor::ONE);
        let mut backdrop = Backdrop::new(&image);
        let mut frame = vec![19; image.pixels().len()];
        fn pixel(frame: &[u8], x: usize, y: usize) -> &[u8] {
            let start = (y * 80 + x) * 4;
            &frame[start..start + 4]
        }
        render_overlay(&mut backdrop, &overlay, &mut frame).unwrap();
        // Everything outside the resting bar's buttons is dimmed.
        let bar: Vec<_> = overlay.toolbar().unwrap().buttons().collect();
        assert_eq!(bar.len(), 2);
        for (i, p) in frame.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (i as u32 % 80, i as u32 / 80);
            let on_button = bar.iter().any(|(_, r)| {
                (r.left()..r.right()).contains(&x) && (r.top()..r.bottom()).contains(&y)
            });
            assert!(on_button || *p == [64, 0, 0, 192], "({x}, {y})");
        }
        overlay.pointer_moved(Point { x: 12.0, y: 12.0 });
        overlay.press();
        overlay.pointer_moved(Point { x: 68.0, y: 68.0 });
        render_overlay(&mut backdrop, &overlay, &mut frame).unwrap();
        assert_eq!(pixel(&frame, 0, 0), [64, 0, 0, 192]);
        assert_eq!(pixel(&frame, 40, 40), [128, 0, 0, 128]);
        assert_eq!(pixel(&frame, 22, 12), BORDER);
        assert_eq!(pixel(&frame, 22, 13), [128, 0, 0, 128]);
        assert_eq!(pixel(&frame, 42, 12), HANDLE);
        assert_eq!(pixel(&frame, 43, 12), BORDER);
        let first = frame.clone();
        render_overlay(&mut backdrop, &overlay, &mut frame).unwrap();
        assert_eq!(frame, first);
        overlay.release();
        overlay.set_view(view, ScaleFactor::new(2.0).unwrap());
        render_overlay(&mut backdrop, &overlay, &mut frame).unwrap();
        assert_eq!(pixel(&frame, 22, 13), BORDER);
        assert_eq!(pixel(&frame, 22, 14), [128, 0, 0, 128]);
        assert_eq!(pixel(&frame, 45, 12), HANDLE);
        assert_eq!(pixel(&frame, 46, 12), BORDER);
    }

    #[test]
    fn selection_handle_touching_the_seam_stays_on_its_monitor() {
        let capture = (200, 100);
        let image = RgbaImage::new(200, 100, [200, 0, 0, 255].repeat(200 * 100)).unwrap();
        let views = [0, 100]
            .map(|x| {
                let slice = PixelRect::new(x, 0, x + 100, 100).unwrap();
                (
                    View::slice(capture, slice, (100, 100)).unwrap(),
                    ScaleFactor::ONE,
                )
            })
            .to_vec();
        let mut overlay = Overlay::new_monitors(views).unwrap();
        overlay.pointer_moved_at(0, Point { x: 50.0, y: 20.0 });
        overlay.press();
        overlay.pointer_moved_at(1, Point { x: 44.0, y: 80.0 });

        let mut backdrop = Backdrop::new(&image);
        let mut buffer = vec![0; 100 * 100 * 4];
        render_overlay_for(&mut backdrop, &overlay, 0, &mut buffer).unwrap();
        assert_eq!(buffer.as_chunks::<4>().0[18 * 100 + 99], HANDLE);
        render_overlay_for(&mut backdrop, &overlay, 1, &mut buffer).unwrap();
        assert_eq!(buffer.as_chunks::<4>().0[18 * 100], [100, 0, 0, 255]);
    }

    #[test]
    fn marker_and_caret_fills_skip_empty_clips_and_stay_inside_rounded_bounds() {
        let mut buffer = [0; 10 * 10 * 4];
        let mut frame = PixmapMut::from_bytes(&mut buffer, 10, 10).unwrap();
        let clip = PixelRect::new(0, 2, 8, 8).unwrap();
        for edge in [
            [-1.0, 3.0, 0.0, 7.0],
            [1.0, 1.0, 7.0, 2.0],
            [1.0, 8.0, 7.0, 9.0],
        ] {
            annotations::fill_border(&mut frame, clip, edge);
        }
        assert!(frame.as_ref().data().iter().all(|&value| value == 0));
        annotations::fill_border(&mut frame, clip, [7.75, 3.0, 8.75, 7.0]);
        annotations::fill_border(&mut frame, clip, [1.0, 7.75, 7.0, 8.75]);
        annotations::fill_border(&mut frame, clip, [7.25, 3.0, 8.25, 7.0]);
        let frame = frame.as_ref();
        let pixels = frame.data().as_chunks::<4>().0;
        assert_eq!(pixels[3 * 10 + 7], BORDER);
        assert_eq!(pixels[3 * 10 + 8], [0; 4]);
        assert_eq!(pixels[8 * 10 + 3], [0; 4]);
    }

    #[test]
    fn monitor_slices_fill_their_windows_and_share_one_region_without_seam_borders() {
        use crate::{annotation::Tool, geometry::PixelRect, overlay::Key, toolbar::Button};
        // The left monitor's pixels are red, the right one's blue with a green last column.
        let mut pixels = Vec::new();
        for _ in 0..100 {
            for x in 0..300 {
                pixels.extend_from_slice(match x {
                    0..100 => &[200, 0, 0, 255],
                    299 => &[0, 200, 0, 255],
                    _ => &[0, 0, 200, 255],
                });
            }
        }
        let image = RgbaImage::new(300, 100, pixels).unwrap();
        let rect = |l, t, r, b| PixelRect::new(l, t, r, b).unwrap();
        let views = vec![
            (
                View::slice((300, 100), rect(0, 0, 100, 100), (100, 100)).unwrap(),
                ScaleFactor::ONE,
            ),
            (
                View::slice((300, 100), rect(100, 0, 300, 100), (100, 50)).unwrap(),
                ScaleFactor::ONE,
            ),
        ];
        let mut overlay = Overlay::new_monitors(views).unwrap();
        let mut backdrop = Backdrop::new(&image);
        let mut left = vec![0; 100 * 100 * 4];
        let mut right = vec![0; 100 * 50 * 4];
        fn pixel(frame: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
            frame[(y * width + x) * 4..][..4].try_into().unwrap()
        }
        fn draw_both(b: &mut Backdrop<'_>, overlay: &Overlay, left: &mut [u8], right: &mut [u8]) {
            render_overlay_for(b, overlay, 0, left).unwrap();
            render_overlay_for(b, overlay, 1, right).unwrap();
        }
        // Drag across the seam, then hide the toolbar by starting to draw.
        overlay.pointer_moved_at(0, Point { x: 50., y: 10. });
        overlay.press();
        overlay.pointer_moved_at(0, Point { x: 200., y: 60. });
        draw_both(&mut backdrop, &overlay, &mut left, &mut right);
        // No letterbox: both windows show capture pixels at every corner, dimmed.
        for (x, y) in [(0, 0), (99, 0), (0, 99), (99, 99)] {
            assert_eq!(pixel(&left, 100, x, y), [100, 0, 0, 255]);
        }
        assert_eq!(pixel(&right, 100, 0, 49), [0, 0, 100, 255]);
        // The halved slice averages the green column with its blue neighbour.
        assert_eq!(pixel(&right, 100, 99, 49), [0, 50, 50, 255]);
        // The region reads 1:1 on the left and halved on the right.
        assert_eq!(pixel(&left, 100, 70, 30), [200, 0, 0, 255]);
        assert_eq!(pixel(&right, 100, 20, 15), [0, 0, 200, 255]);
        assert_eq!(pixel(&right, 100, 60, 15), [0, 0, 100, 255]);
        // Its border follows the outer edges only: none where it crosses the seam.
        assert_eq!(pixel(&left, 100, 50, 30), BORDER);
        assert_eq!(pixel(&left, 100, 70, 10), BORDER);
        assert_eq!(pixel(&left, 100, 99, 30), [200, 0, 0, 255]);
        assert_eq!(pixel(&right, 100, 0, 15), [0, 0, 200, 255]);
        assert_eq!(pixel(&right, 100, 49, 8), BORDER);
        assert_eq!(pixel(&right, 100, 20, 29), BORDER);
        overlay.release();

        // One line drawn across the seam lands at its capture position on both.
        overlay.key(Key::Tool(Tool::Line));
        overlay.pointer_moved_at(0, Point { x: 60., y: 40. });
        overlay.press();
        overlay.pointer_moved_at(0, Point { x: 180., y: 40. });
        draw_both(&mut backdrop, &overlay, &mut left, &mut right);
        let ink = pixel(&left, 100, 80, 40);
        assert_ne!(ink, [200, 0, 0, 255]);
        assert_eq!(pixel(&left, 100, 99, 40), ink);
        assert_eq!(pixel(&right, 100, 20, 20), ink);
        assert_eq!(pixel(&right, 100, 45, 20), [0, 0, 200, 255]);
        overlay.release();

        // A region on the left alone leaves the right monitor wholly dimmed.
        let mut overlay = Overlay::new_monitors(vec![
            (overlay.view_at(0), ScaleFactor::ONE),
            (overlay.view_at(1), ScaleFactor::ONE),
        ])
        .unwrap();
        overlay.pointer_moved_at(0, Point { x: 20., y: 20. });
        overlay.press();
        overlay.pointer_moved_at(0, Point { x: 99., y: 60. });
        draw_both(&mut backdrop, &overlay, &mut left, &mut right);
        assert!(
            right
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| [[0, 0, 100, 255], [0, 50, 50, 255]].contains(p))
        );
        assert_eq!(pixel(&left, 100, 99, 30), BORDER);
        overlay.release();

        // Mirrored monitors of different sizes each keep their resampled copy.
        let mirrored = |window| {
            let view = View::slice((300, 100), rect(0, 0, 300, 100), window).unwrap();
            (view, ScaleFactor::ONE)
        };
        let mirrors = Overlay::new_monitors(vec![
            mirrored((300, 100)),
            mirrored((150, 50)),
            mirrored((60, 20)),
        ])
        .unwrap();
        let mut frames = [
            vec![0; 300 * 100 * 4],
            vec![0; 150 * 50 * 4],
            vec![0; 60 * 20 * 4],
        ];
        for _ in 0..2 {
            for (monitor, frame) in frames.iter_mut().enumerate() {
                render_overlay_for(&mut backdrop, &mirrors, monitor, frame).unwrap();
            }
            let sizes: Vec<_> = backdrop.scaled_sizes().collect();
            assert_eq!(sizes, [None, Some((150, 50)), Some((60, 20))]);
        }
        let kept = backdrop.scaled_addresses();
        render_overlay_for(&mut backdrop, &mirrors, 1, &mut frames[1]).unwrap();
        render_overlay_for(&mut backdrop, &mirrors, 0, &mut frames[0]).unwrap();
        assert_eq!(backdrop.scaled_addresses(), kept);

        // Both quick-capture icons draw white ink on their buttons, the same each time.
        let overlay = Overlay::new_monitors(vec![
            (overlay.view_at(0), ScaleFactor::ONE),
            (overlay.view_at(1), ScaleFactor::ONE),
        ])
        .unwrap();
        draw_both(&mut backdrop, &overlay, &mut left, &mut right);
        // Fewer monitors drop the copies of those that are gone.
        assert_eq!(
            backdrop.scaled_sizes().collect::<Vec<_>>(),
            [None, Some((100, 50))]
        );
        let first = left.clone();
        let mut icons = Vec::new();
        for (button, r) in overlay.toolbar_at(0).unwrap().buttons() {
            if matches!(button, Button::CaptureMonitor | Button::CaptureAll) {
                let rows = (r.top()..r.bottom()).flat_map(|y| {
                    let row = &left[(y * 100 + r.left()) as usize * 4..];
                    row[..r.width() as usize * 4].to_vec()
                });
                let icon: Vec<u8> = rows.collect();
                assert!(
                    icon.as_chunks::<4>()
                        .0
                        .iter()
                        .any(|p| p[0] > 200 && p[2] > 200)
                );
                icons.push(icon);
            }
        }
        assert_eq!(icons.len(), 2);
        assert_ne!(icons[0], icons[1]);
        draw_both(&mut backdrop, &overlay, &mut left, &mut right);
        assert_eq!(left, first);
    }
}
