//! Read the grid locally. Selection is needed for typing, never for recognition.
use super::*;
use glide_cursor::{ScreenResolution, ScreenshotScope, capture_raw_bgra_frame};
use glide_uia::Rect;
type Reading = (Grid, Option<usize>, [Rect; 81]);
#[derive(Debug)]
pub(super) struct Unreadable;
impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("No readable 9 by 9 grid")
    }
}
impl std::error::Error for Unreadable {}
type Mask = [bool; 16 * 24];

fn normalize(points: &[(usize, usize)]) -> Option<Mask> {
    let l = points.iter().map(|p| p.0).min()?;
    let t = points.iter().map(|p| p.1).min()?;
    let w = points.iter().map(|p| p.0).max()? + 1 - l;
    let h = points.iter().map(|p| p.1).max()? + 1 - t;
    if w < 3 || h < 10 || w >= h {
        return None;
    }
    let mut raster = vec![false; w * h];
    for &(x, y) in points {
        raster[(y - t) * w + x - l] = true
    }
    Some(std::array::from_fn(|i| {
        raster[((i / 16 * 2 + 1) * h / 48) * w + (i % 16 * 2 + 1) * w / 32]
    }))
}
fn recognize(points: &[(usize, usize)]) -> Result<u8> {
    static TEMPLATES: std::sync::OnceLock<Vec<(u8, Mask)>> = std::sync::OnceLock::new();
    let templates = TEMPLATES.get_or_init(|| {
        let mut glyphs = Vec::new();
        for bold in [false, true] {
            if let Some(font) = glide_cursor::typography::inter(bold) {
                for d in 1..=9 {
                    for sz in [22., 30., 40.] {
                        let (m, alpha) = font.rasterize((b'0' + d) as char, sz);
                        let pts = alpha
                            .iter()
                            .enumerate()
                            .filter(|(_, a)| **a > 105)
                            .map(|(i, _)| (i % m.width, i / m.width))
                            .collect::<Vec<_>>();
                        if let Some(mask) = normalize(&pts) {
                            glyphs.push((d, mask))
                        }
                    }
                }
            }
        }
        glyphs
    });
    let mask = normalize(points).context("Unreadable digit or pencil marks")?;
    let mut score = [usize::MAX; 10];
    for (d, reference) in templates {
        let distance = reference
            .iter()
            .zip(mask.iter())
            .filter(|(x, y)| x != y)
            .count();
        score[*d as usize] = score[*d as usize].min(distance);
    }
    let mut order = [1usize, 2, 3, 4, 5, 6, 7, 8, 9];
    order.sort_unstable_by_key(|&i| score[i]);
    ensure!(
        score[order[0]] <= 63 && score[order[1]] >= score[order[0]] + 13,
        "Uncertain canvas digit"
    );
    Ok(order[0] as u8)
}
fn scan(data: &[u8], w: usize, h: usize, r: Rect) -> Result<Reading> {
    ensure!(
        w >= 225 && h >= 225 && data.len() == w * h * 4,
        "Invalid canvas capture"
    );
    let rgb = |x: usize, y: usize| {
        let i = 4 * (y * w + x);
        [data[i + 2] as i32, data[i + 1] as i32, data[i] as i32]
    };
    // Collapse continuous strokes, then require ten evenly spaced grid lines on each axis.
    let lines = |vertical: bool| -> Result<Vec<usize>> {
        let (len, cross) = if vertical { (w, h) } else { (h, w) };
        let mut peaks = Vec::new();
        let mut start = None;
        for i in 0..=len {
            let ink = i < len
                && (0..cross)
                    .filter(|&j| {
                        let sample = |k| if vertical { rgb(k, j) } else { rgb(j, k) };
                        let a = sample(i.saturating_sub(4));
                        let b = sample(i);
                        let c = sample((i + 4).min(len - 1));
                        (0..3).any(|k| {
                            let left = b[k] - a[k];
                            let right = b[k] - c[k];
                            (i < 4 && right.abs() > 14)
                                || (i + 4 >= len && left.abs() > 14)
                                || (left.signum() == right.signum()
                                    && left.abs().min(right.abs()) > 14)
                        })
                    })
                    .count()
                    * 10
                    > cross * 6;
            if ink {
                start.get_or_insert(i);
            } else if let Some(first) = start.take() {
                peaks.push((first + i - 1) / 2)
            }
        }
        ensure!(
            peaks.len() == 10 && peaks[9] - peaks[0] >= len * 8 / 10,
            "No complete grid"
        );
        let pitch = (peaks[9] - peaks[0]) / 9;
        ensure!(
            peaks.windows(2).all(|v| (v[1] - v[0]).abs_diff(pitch) <= 3),
            "Irregular grid"
        );
        Ok(peaks)
    };
    let xs = lines(true)?;
    let ys = lines(false)?;
    ensure!(
        (xs[9] - xs[0]).abs_diff(ys[9] - ys[0]) < 9,
        "Distorted canvas"
    );
    let mut digits = [0; 81];
    let mut cells = [Rect::default(); 81];
    let mut backgrounds = Vec::new();
    for i in 0..81 {
        let (x, y) = (xs[i % 9], ys[i / 9]);
        let (right, bottom) = (xs[i % 9 + 1], ys[i / 9 + 1]);
        let (dx, dy) = ((right - x) / 8, (bottom - y) / 8);
        let sx = |v: usize| r.left + v as i32 * r.width() / w as i32;
        let sy = |v: usize| r.top + v as i32 * r.height() / h as i32;
        cells[i] = Rect {
            left: sx(x),
            right: sx(right),
            top: sy(y),
            bottom: sy(bottom),
        };
        let bg = rgb(x + dx, y + dy);
        backgrounds.push(bg);
        let mut ink = Vec::new();
        for py in y + dy..bottom - dy {
            for px in x + dx..right - dx {
                let v = rgb(px, py);
                if (0..3).any(|k| (bg[k] - v[k]).abs() > 60) {
                    ink.push((px, py));
                }
            }
        }
        if ink.is_empty() {
            continue;
        }
        ensure!(
            ink.last().unwrap().1 - ink[0].1 >= (bottom - y) * 3 / 10,
            "Possible cell notes"
        );
        digits[i] = recognize(&ink)?;
    }
    // A selected cell may have any hue. Compare to the common cell background.
    let median: [i32; 3] = std::array::from_fn(|k| {
        let mut channel = backgrounds.iter().map(|v| v[k]).collect::<Vec<_>>();
        *channel.select_nth_unstable(40).1
    });
    let mut highlight = backgrounds
        .iter()
        .enumerate()
        .map(|(i, v)| ((0..3).map(|k| (v[k] - median[k]).abs()).max().unwrap(), i))
        .collect::<Vec<_>>();
    highlight.sort_unstable();
    let selected = (highlight[80].0 >= 30 && highlight[80].0 - highlight[79].0 >= 12)
        .then_some(highlight[80].1);
    Ok((digits, selected, cells))
}

// A canvas may not have a UIA node. Locate repeated horizontal strokes with
// common endpoints, then let scan verify all ten lines in both directions.
fn locate(data: &[u8], w: usize, h: usize, r: Rect) -> Result<Reading> {
    use std::collections::BTreeMap;
    ensure!(data.len() == w * h * 4, "Invalid window capture");
    let mut runs = BTreeMap::<(usize, usize), Vec<usize>>::new();
    for y in 0..h {
        let row = &data[y * w * 4..(y + 1) * w * 4];
        let mut left = 0;
        for x in 1..=w {
            if x == w || row[4 * x..4 * x + 3] != row[4 * left..4 * left + 3] {
                if x - left >= 225 {
                    runs.entry((left, x)).or_default().push(y);
                }
                left = x;
            }
        }
    }
    let mut found = None;
    for ((left, right), ys) in runs {
        if ys.len() < 10 {
            continue;
        }
        let top = ys[0];
        let bottom = ys[ys.len() - 1] + 1;
        let width = right - left;
        if width.abs_diff(bottom - top) > 20 {
            continue;
        }
        let sx = |x: usize| r.left + x as i32 * r.width() / w as i32;
        let sy = |y: usize| r.top + y as i32 * r.height() / h as i32;
        let rect = Rect {
            left: sx(left),
            right: sx(right),
            top: sy(top),
            bottom: sy(bottom),
        };
        let mut crop = Vec::with_capacity(width * (bottom - top) * 4);
        for y in top..bottom {
            crop.extend_from_slice(&data[4 * (y * w + left)..4 * (y * w + right)]);
        }
        if let Ok(board) = scan(&crop, width, bottom - top, rect) {
            ensure!(found.replace(board).is_none(), "Multiple puzzle grids");
        }
    }
    found.context(Unreadable)
}

pub(super) fn read(s: &UiSnapshot) -> Result<Reading> {
    let mut candidates = Vec::new();
    for n in &s.nodes {
        let r = n.rect;
        if !matches!(n.role.as_str(), "edit" | "btn")
            && r.width() >= 225
            && (r.width() - r.height()).abs() <= 20
            && s.window.rect.contains_point(r.left, r.top)
            && s.window.rect.contains_point(r.right - 1, r.bottom - 1)
            && !candidates.contains(&r)
        {
            candidates.push(r);
        }
    }
    ensure!(
        glide_cursor::foreground_window_rect().is_some_and(|w| w.0 == s.window.hwnd),
        "Lost puzzle focus"
    );
    let mut found = None;
    for r in candidates {
        let f = capture_raw_bgra_frame(
            ScreenResolution::P720,
            ScreenshotScope::Region {
                left: r.left,
                top: r.top,
                width: r.width(),
                height: r.height(),
            },
        )?;
        if (f.orig_left, f.orig_top, f.orig_width, f.orig_height)
            != (r.left, r.top, r.width(), r.height())
        {
            continue;
        }
        if let Ok(board) = scan(&f.bgra, f.width as usize, f.height as usize, r) {
            ensure!(found.replace(board).is_none(), "Multiple puzzle grids");
        }
    }
    let board = if let Some(board) = found {
        board
    } else {
        let f = capture_raw_bgra_frame(ScreenResolution::P720, ScreenshotScope::Window)?;
        let r = Rect {
            left: f.orig_left,
            top: f.orig_top,
            right: f.orig_left + f.orig_width,
            bottom: f.orig_top + f.orig_height,
        };
        locate(&f.bgra, f.width as usize, f.height as usize, r)?
    };
    ensure!(
        glide_cursor::foreground_window_rect().is_some_and(|w| w.0 == s.window.hwnd),
        "Lost puzzle focus"
    );
    Ok(board)
}
#[test]
fn canvas_geometry_clue_entry_and_ambiguity() {
    let mut data = vec![255; 451 * 451 * 4];
    for y in 0..451 {
        for x in 0..451 {
            let i = (y * 451 + x) * 4;
            if x % 50 == 0 || y % 50 == 0 {
                data[i..i + 3].fill(80)
            } else if (100..150).contains(&x) && y < 50 {
                data[i + 2] = 175;
                data[i + 1] = 215
            }
        }
    }
    for (col, d) in "123456789".chars().enumerate() {
        let (m, a) = glide_cursor::typography::inter(false)
            .unwrap()
            .rasterize(d, 30.);
        for (i, &alpha) in a.iter().enumerate() {
            if alpha > 105 {
                let j = 4 * ((12 + i / m.width) * 451 + col * 50 + 14 + i % m.width);
                data[j..j + 3].copy_from_slice(if col == 1 {
                    &[220, 90, 20]
                } else {
                    &[65, 45, 25]
                });
            }
        }
    }
    let r = Rect {
        left: 100,
        top: 10,
        right: 551,
        bottom: 461,
    };
    let (d, sel, c) = scan(&data, 451, 451, r).unwrap();
    assert_eq!(d[..9], [1, 2, 3, 4, 5, 6, 7, 8, 9]);
    assert_eq!(sel, Some(2));
    assert_eq!(c[80].center(), (525, 435));
    for p in data.chunks_exact_mut(4) {
        if p[2] == 175 {
            p[..3].fill(255);
        }
        for v in &mut p[..3] {
            *v = 255 - *v;
        }
    }
    let (dark, selection, rects) = locate(&data, 451, 451, r).unwrap();
    assert_eq!(dark, d);
    assert_eq!(selection, None);
    assert_eq!(c, rects);
    // No accessible canvas. A board can be offset within arbitrary window chrome.
    let mut window = vec![128; 1100 * 500 * 4];
    let viewport = Rect {
        left: 0,
        top: 0,
        right: 1100,
        bottom: 500,
    };
    for x in [100, 600] {
        for y in 0..451 {
            let offset = 4 * ((10 + y) * 1100 + x);
            window[offset..offset + 451 * 4].copy_from_slice(&data[y * 451 * 4..(y + 1) * 451 * 4]);
        }
        let located = locate(&window, 1100, 500, viewport);
        if x == 100 {
            assert_eq!(located.unwrap().2, c);
        } else {
            assert!(located.is_err());
        }
    }
    data.fill(255);
    assert!(scan(&data, 451, 451, r).is_err());
}
