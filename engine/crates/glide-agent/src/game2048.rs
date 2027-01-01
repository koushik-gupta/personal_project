//! Local 2048 engine using expectimax search and keyboard arrow dispatch.
//! Strictly scoped to Category::ChangingGrid with GameGate safety checks.
use crate::executor::ToolExecutor;
use crate::games::{Category, GameGate};
use anyhow::{Context, Result, ensure};
use glide_core::{AppConfig, SteeringHub};
use glide_providers::{ChatImage, ProviderEngine, TurnRequest};
use glide_uia::{Rect, UiSnapshot};
use serde_json::json;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dir {
    Up,
    Down,
    Left,
    Right,
}

impl Dir {
    pub const ALL: [Dir; 4] = [Dir::Up, Dir::Down, Dir::Left, Dir::Right];

    fn key(self) -> &'static str {
        match self {
            Dir::Up => "up",
            Dir::Down => "down",
            Dir::Left => "left",
            Dir::Right => "right",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Dir::Up => "Up",
            Dir::Down => "Down",
            Dir::Left => "Left",
            Dir::Right => "Right",
        }
    }
}

/// 4x4 board in row-major order storing log2 exponents (0 = empty, 1 = 2, 11 = 2048).
pub(crate) type Board = [u8; 16];

/// True when the foreground snapshot is a 2048 game page.
pub(crate) fn is_surface(s: &UiSnapshot) -> bool {
    if s.window.title.to_ascii_lowercase().contains("2048") {
        return true;
    }
    s.nodes.first().is_some_and(|n| {
        n.role == "doc"
            && n.value
                .as_deref()
                .is_some_and(|u| u.to_ascii_lowercase().contains("2048"))
    })
}

fn has_blocking_modal_or_input(s: &UiSnapshot) -> bool {
    s.nodes.iter().any(|n| {
        n.dialog_title.is_some()
            || n.layer.is_some()
            || (n.has_focus
                && (n.is_protected
                    || matches!(n.role.as_str(), "edit" | "combo" | "password")))
    })
}

/// True when the utterance names a visible clickable UIA control
/// (e.g. "New Game", "Give Feedback") without any hardcoded verb list.
fn targets_visible_control(goal: &str, s: &UiSnapshot) -> bool {
    let g = goal.to_ascii_lowercase();
    s.nodes.iter().any(|n| {
        if !n.is_enabled || n.rect.is_empty() {
            return false;
        }
        if !matches!(
            n.role.as_str(),
            "btn" | "button" | "link" | "menuitem" | "tab"
        ) {
            return false;
        }
        let label = n.name.trim().to_ascii_lowercase();
        let words = label.split_whitespace().count();
        label.len() >= 5 && words <= 4 && label != "2048" && g.contains(&label)
    })
}

/// State-gated 2048 routing: no hardcoded positive verb or phrase lists.
pub(crate) fn requested(goal: &str, s: &UiSnapshot) -> bool {
    if !is_surface(s) || has_blocking_modal_or_input(s) {
        return false;
    }
    let trimmed = goal.trim();
    if trimmed.is_empty() || trimmed.ends_with('?') {
        return false;
    }
    let g = trimmed.to_ascii_lowercase();
    let is_negated = g.contains("n't")
        || g.split(|c: char| !c.is_alphanumeric())
            .any(|w| matches!(w, "not" | "dont" | "stop" | "never"));
    if is_negated || targets_visible_control(&g, s) {
        return false;
    }
    true
}

fn slide_line(line: [u8; 4]) -> ([u8; 4], u32) {
    let mut packed = [0u8; 4];
    let mut n = 0usize;
    for v in line {
        if v != 0 {
            packed[n] = v;
            n += 1;
        }
    }
    let mut out = [0u8; 4];
    let mut w = 0usize;
    let mut i = 0usize;
    let mut score = 0u32;
    while i < n {
        if i + 1 < n && packed[i] == packed[i + 1] {
            let merged = packed[i] + 1;
            out[w] = merged;
            score += 1u32 << merged;
            i += 2;
        } else {
            out[w] = packed[i];
            i += 1;
        }
        w += 1;
    }
    (out, score)
}

/// Slides the board in `dir`, returning `None` if no tile moves or merges.
pub(crate) fn slide(board: &Board, dir: Dir) -> Option<(Board, u32)> {
    let mut next = [0u8; 16];
    let mut total_score = 0u32;
    let mut changed = false;
    for i in 0..4 {
        let mut line = [0u8; 4];
        for j in 0..4 {
            let idx = match dir {
                Dir::Left => i * 4 + j,
                Dir::Right => i * 4 + (3 - j),
                Dir::Up => j * 4 + i,
                Dir::Down => (3 - j) * 4 + i,
            };
            line[j] = board[idx];
        }
        let (slid, sc) = slide_line(line);
        total_score += sc;
        for j in 0..4 {
            let idx = match dir {
                Dir::Left => i * 4 + j,
                Dir::Right => i * 4 + (3 - j),
                Dir::Up => j * 4 + i,
                Dir::Down => (3 - j) * 4 + i,
            };
            next[idx] = slid[j];
            if next[idx] != board[idx] {
                changed = true;
            }
        }
    }
    changed.then_some((next, total_score))
}

fn empty_count(board: &Board) -> usize {
    board.iter().filter(|&&v| v == 0).count()
}

pub(crate) fn max_tile(board: &Board) -> u32 {
    let e = board.iter().copied().max().unwrap_or(0);
    if e == 0 { 0 } else { 1u32 << e }
}

fn evaluate(board: &Board) -> f64 {
    // Snake weight matrix anchors the largest tile in the top-left corner
    // and keeps descending tiles chained cleanly for cascading merges.
    const SNAKE: [f64; 16] = [
        15.0, 14.0, 13.0, 12.0,
        8.0, 9.0, 10.0, 11.0,
        7.0, 6.0, 5.0, 4.0,
        0.0, 1.0, 2.0, 3.0,
    ];
    let mut empties = 0.0;
    let mut snake_score = 0.0;
    let mut smoothness = 0.0;
    let mut max_exp = 0u8;
    let mut max_idx = 0usize;
    for i in 0..16 {
        let v = board[i];
        if v == 0 {
            empties += 1.0;
            continue;
        }
        if v > max_exp {
            max_exp = v;
            max_idx = i;
        }
        let val = (1u64 << v) as f64;
        snake_score += val * SNAKE[i];
        let r = i / 4;
        let c = i % 4;
        if c + 1 < 4 && board[i + 1] != 0 {
            smoothness -= (v as f64 - board[i + 1] as f64).abs();
        }
        if r + 1 < 4 && board[i + 4] != 0 {
            smoothness -= (v as f64 - board[i + 4] as f64).abs();
        }
    }
    let corner_bonus = if matches!(max_idx, 0 | 3 | 12 | 15) {
        (1u64 << max_exp) as f64 * 2.0
    } else {
        0.0
    };
    snake_score + corner_bonus + empties * 220.0 + smoothness * 25.0
}

fn expectimax(board: &Board, depth: u8, is_player: bool) -> f64 {
    if depth == 0 {
        return evaluate(board);
    }
    if is_player {
        let mut best = f64::NEG_INFINITY;
        for dir in Dir::ALL {
            if let Some((next, merge_score)) = slide(board, dir) {
                let sc = expectimax(&next, depth - 1, false) + merge_score as f64 * 1.5;
                if sc > best {
                    best = sc;
                }
            }
        }
        if best.is_finite() { best } else { -1e12 }
    } else {
        let empties: Vec<usize> = board
            .iter()
            .enumerate()
            .filter_map(|(i, &v)| (v == 0).then_some(i))
            .collect();
        if empties.is_empty() {
            return expectimax(board, depth - 1, true);
        }
        // Sample up to 6 empty cells when the board is very open to keep moves < 5 ms.
        let step = if empties.len() > 6 { 2 } else { 1 };
        let mut total = 0.0;
        let mut count = 0.0;
        let mut b = *board;
        for &idx in empties.iter().step_by(step) {
            b[idx] = 1;
            let s2 = expectimax(&b, depth - 1, true);
            b[idx] = 2;
            let s4 = expectimax(&b, depth - 1, true);
            b[idx] = 0;
            total += 0.9 * s2 + 0.1 * s4;
            count += 1.0;
        }
        total / count
    }
}

/// Returns legal directions sorted best-first by expectimax score.
pub(crate) fn ranked_moves(board: &Board) -> Vec<Dir> {
    let empties = empty_count(board);
    let depth = if empties <= 2 { 4 } else if empties <= 5 { 3 } else { 2 };
    let mut scored: Vec<(f64, Dir)> = Dir::ALL
        .into_iter()
        .filter_map(|dir| {
            let (next, merge_score) = slide(board, dir)?;
            let sc = expectimax(&next, depth, false) + merge_score as f64 * 1.5;
            Some((sc, dir))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().map(|(_, d)| d).collect()
}

fn parse_pow2_exp(text: &str) -> Option<u8> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > 6 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val: u32 = trimmed.parse().ok()?;
    if val >= 2 && val <= 65536 && val.is_power_of_two() {
        Some(val.trailing_zeros() as u8)
    } else {
        None
    }
}

/// Reads a 4x4 2048 grid from visible UIA tile nodes without any site-specific selectors.
pub(crate) fn read_board(s: &UiSnapshot) -> Option<Board> {
    let mut tiles: Vec<(u8, Rect)> = Vec::new();
    let mut rejected = 0usize;
    for n in &s.nodes {
        if n.is_protected {
            continue;
        }
        let exp = parse_pow2_exp(&n.name).or_else(|| n.value.as_deref().and_then(parse_pow2_exp));
        let Some(e) = exp else {
            continue;
        };
        if n.rect.width() < 24
            || n.rect.height() < 24
            || (n.rect.width() - n.rect.height()).abs() > n.rect.width() / 2
        {
            rejected += 1;
            tracing::info!(
                role = %n.role,
                name = %n.name,
                w = n.rect.width(),
                h = n.rect.height(),
                "2048 tile candidate rejected by geometry"
            );
            continue;
        }
        tiles.push((e, n.rect));
    }
    if tiles.len() < 2 {
        let sample: Vec<String> = s
            .nodes
            .iter()
            .take(30)
            .map(|n| format!("{}:'{}'@{}x{}", n.role, n.name.trim(), n.rect.width(), n.rect.height()))
            .collect();
        tracing::info!(
            total_nodes = s.nodes.len(),
            matched = tiles.len(),
            rejected,
            sample = ?sample,
            "2048 read_board insufficient tiles"
        );
        return None;
    }
    // Deduplicate nested text/container nodes representing the same tile cell.
    let mut dedup: Vec<(u8, Rect)> = Vec::new();
    for (exp, r) in tiles {
        let (cx, cy) = r.center();
        if let Some(existing) = dedup.iter_mut().find(|(_, er)| {
            let (ex, ey) = er.center();
            (cx - ex).abs() < 16 && (cy - ey).abs() < 16
        }) {
            if exp > existing.0 {
                *existing = (exp, r);
            }
        } else {
            dedup.push((exp, r));
        }
    }
    if dedup.len() < 2 || dedup.len() > 16 {
        return None;
    }
    // Determine approximate tile pitch from the median tile size.
    let mut sizes: Vec<i32> = dedup.iter().map(|(_, r)| r.width().min(r.height())).collect();
    sizes.sort_unstable();
    let tile_size = sizes[sizes.len() / 2].max(24);
    let pitch = (tile_size as f64 * 1.12).max(28.0);

    // Anchor grid bounds using the minimum/maximum tile centers.
    let min_x = dedup.iter().map(|(_, r)| r.center().0).min()?;
    let max_x = dedup.iter().map(|(_, r)| r.center().0).max()?;
    let min_y = dedup.iter().map(|(_, r)| r.center().1).min()?;
    let max_y = dedup.iter().map(|(_, r)| r.center().1).max()?;

    // Reject layouts that span far more than 4 tiles.
    if (max_x - min_x) as f64 > pitch * 4.5 || (max_y - min_y) as f64 > pitch * 4.5 {
        return None;
    }

    // Prefer an explicit square grid container when UIA exposes one containing all tiles.
    let container = s
        .nodes
        .iter()
        .filter(|n| {
            !n.is_protected
                && n.rect.width() >= tile_size * 3
                && (n.rect.width() - n.rect.height()).abs() < n.rect.width() / 4
                && dedup.iter().all(|(_, r)| {
                    let (cx, cy) = r.center();
                    n.rect.contains_point(cx, cy)
                })
        })
        .min_by_key(|n| n.rect.width() as i64 * n.rect.height() as i64)
        .map(|n| n.rect);

    let grid = container.unwrap_or_else(|| {
        let approx_w = (pitch * 4.0).round() as i32;
        Rect {
            left: min_x - tile_size / 2,
            top: min_y - tile_size / 2,
            right: min_x - tile_size / 2 + approx_w,
            bottom: min_y - tile_size / 2 + approx_w,
        }
    });

    let mut board = [0u8; 16];
    for (exp, r) in dedup {
        let (cx, cy) = r.center();
        let col = (((cx - grid.left) as f64 * 4.0) / grid.width().max(1) as f64)
            .floor()
            .clamp(0.0, 3.0) as usize;
        let row = (((cy - grid.top) as f64 * 4.0) / grid.height().max(1) as f64)
            .floor()
            .clamp(0.0, 3.0) as usize;
        let idx = row * 4 + col;
        board[idx] = board[idx].max(exp);
    }
    Some(board)
}

fn estimate_page_bg(data: &[u8], w: usize, h: usize) -> [i16; 3] {
    let px = |x: usize, y: usize| -> [i16; 3] {
        let i = (y * w + x) * 4;
        [data[i] as i16, data[i + 1] as i16, data[i + 2] as i16]
    };
    let xs = [4, 8, 92, 96].map(|p| (w * p / 100).clamp(2, w.saturating_sub(3)));
    let ys = [15, 25, 35, 45, 55, 65, 75, 85].map(|p| (h * p / 100).clamp(2, h.saturating_sub(3)));
    let mut buckets: std::collections::HashMap<(i16, i16, i16), Vec<[i16; 3]>> =
        std::collections::HashMap::new();
    for y in ys {
        for x in xs {
            let p = px(x, y);
            buckets
                .entry((p[0] >> 3, p[1] >> 3, p[2] >> 3))
                .or_default()
                .push(p);
        }
    }
    let best = buckets
        .into_values()
        .max_by_key(|v| v.len())
        .unwrap_or_default();
    let mut bg = [0i16; 3];
    for c in 0..3 {
        let mut vals: Vec<i16> = best.iter().map(|p| p[c]).collect();
        vals.sort_unstable();
        bg[c] = vals[vals.len() / 2];
    }
    bg
}

/// Scores uniform 4x4 internal gutters contrasting with 16 cell interiors (theme-agnostic).
fn grid_4x4_score(data: &[u8], w: usize, h: usize, x0: usize, y0: usize, size: usize) -> f64 {
    if size < 80 || x0 + size > w || y0 + size > h {
        return 0.0;
    }
    let px = |x: usize, y: usize| -> [i16; 3] {
        let i = (y * w + x) * 4;
        [data[i] as i16, data[i + 1] as i16, data[i + 2] as i16]
    };
    let diff = |a: [i16; 3], b: [i16; 3]| -> i16 {
        (a[0] - b[0])
            .abs()
            .max((a[1] - b[1]).abs())
            .max((a[2] - b[2]).abs())
    };
    let off = (size / 12).max(4);
    let mut gutter_diffs = Vec::with_capacity(24);
    let mut gutter_pixels = Vec::with_capacity(24);
    for k in [1usize, 2, 3] {
        let gx = x0 + (size * k) / 4;
        let gy = y0 + (size * k) / 4;
        for m in [1usize, 3, 5, 7] {
            let cy = y0 + (size * m) / 8;
            let cx = x0 + (size * m) / 8;
            let gv = px(gx, cy);
            gutter_pixels.push(gv);
            let dv = diff(gv, px(gx.saturating_sub(off), cy))
                .min(diff(gv, px((gx + off).min(w - 1), cy)));
            gutter_diffs.push(dv);
            let gh = px(cx, gy);
            gutter_pixels.push(gh);
            let dh = diff(gh, px(cx, gy.saturating_sub(off)))
                .min(diff(gh, px(cx, (gy + off).min(h - 1))));
            gutter_diffs.push(dh);
        }
    }
    gutter_diffs.sort_unstable();
    let contrast = gutter_diffs[gutter_diffs.len() / 2] as f64;
    if contrast < 4.0 {
        return 0.0;
    }
    let n = gutter_pixels.len() as f64;
    let mut std_sum = 0.0;
    for c in 0..3 {
        let mean = gutter_pixels.iter().map(|p| p[c] as f64).sum::<f64>() / n;
        let var = gutter_pixels
            .iter()
            .map(|p| (p[c] as f64 - mean).powi(2))
            .sum::<f64>()
            / n;
        std_sum += var.sqrt();
    }
    let gutter_std = std_sum / 3.0;
    if gutter_std > 28.0 {
        return 0.0;
    }
    (contrast + 4.0) / (1.0 + gutter_std * 0.15)
}

pub(crate) fn find_board_rect(data: &[u8], w: usize, h: usize) -> Option<Rect> {
    if w < 160 || h < 160 || data.len() != w * h * 4 {
        return None;
    }
    let px = |x: usize, y: usize| -> [i16; 3] {
        let i = (y * w + x) * 4;
        [data[i] as i16, data[i + 1] as i16, data[i + 2] as i16]
    };
    let diff = |a: [i16; 3], b: [i16; 3]| -> i16 {
        (a[0] - b[0])
            .abs()
            .max((a[1] - b[1]).abs())
            .max((a[2] - b[2]).abs())
    };
    let page_bg = estimate_page_bg(data, w, h);
    let min_dim = (w.min(h) / 6).clamp(96, 120);
    let step = 4usize;
    let gw = w / step;
    let gh = h / step;
    let mut best: Option<(f64, Rect)> = None;
    let mut rejected_log: Vec<String> = Vec::new();
    for thresh in [16i16, 10, 28] {
        let mut fg = vec![false; gw * gh];
        for gy in 0..gh {
            let y = gy * step + step / 2;
            for gx in 0..gw {
                let x = gx * step + step / 2;
                fg[gy * gw + gx] = diff(px(x, y), page_bg) >= thresh;
            }
        }
        let mut visited = vec![false; gw * gh];
        let mut stack = Vec::new();
        for sy in 0..gh {
            for sx in 0..gw {
                let start = sy * gw + sx;
                if !fg[start] || visited[start] {
                    continue;
                }
                visited[start] = true;
                stack.push((sx, sy));
                let (mut min_x, mut max_x, mut min_y, mut max_y) = (sx, sx, sy, sy);
                let mut count = 0usize;
                while let Some((cx, cy)) = stack.pop() {
                    count += 1;
                    min_x = min_x.min(cx);
                    max_x = max_x.max(cx);
                    min_y = min_y.min(cy);
                    max_y = max_y.max(cy);
                    for (dx, dy) in [(-1isize, 0), (1, 0), (0, -1), (0, 1)] {
                        let nx = cx as isize + dx;
                        let ny = cy as isize + dy;
                        if nx >= 0 && ny >= 0 && (nx as usize) < gw && (ny as usize) < gh {
                            let ni = ny as usize * gw + nx as usize;
                            if fg[ni] && !visited[ni] {
                                visited[ni] = true;
                                stack.push((nx as usize, ny as usize));
                            }
                        }
                    }
                }
                let bw = (max_x - min_x + 1) * step;
                let bh = (max_y - min_y + 1) * step;
                if bw < min_dim || bh < min_dim {
                    continue;
                }
                if bw > w * 92 / 100 && bh > h * 92 / 100 {
                    if rejected_log.len() < 6 {
                        rejected_log.push(format!("t={thresh} {bw}x{bh}:full_frame"));
                    }
                    continue;
                }
                let ratio = bw as f64 / bh as f64;
                let bbox_cells = (max_x - min_x + 1) * (max_y - min_y + 1);
                let density = count as f64 / bbox_cells as f64;
                let x0 = min_x * step;
                let y0 = min_y * step;
                if (0.82..=1.22).contains(&ratio) {
                    let gscore = grid_4x4_score(data, w, h, x0, y0, bw.min(bh));
                    if density >= 0.65 || (density >= 0.18 && gscore >= 4.0) {
                        let score = bbox_cells as f64 * (1.0 + gscore * 0.35);
                        let rect = Rect {
                            left: x0 as i32,
                            top: y0 as i32,
                            right: (x0 + bw) as i32,
                            bottom: (y0 + bh) as i32,
                        };
                        if best.is_none_or(|(prev, _)| score > prev) {
                            best = Some((score, rect));
                        }
                    } else if rejected_log.len() < 6 {
                        rejected_log.push(format!(
                            "t={thresh} {bw}x{bh} r={ratio:.2} d={density:.2} g={gscore:.1}:low_density"
                        ));
                    }
                } else if ratio < 0.82 && bh <= h * 95 / 100 && density >= 0.45 {
                    let mut sy_px = y0;
                    while sy_px + bw <= y0 + bh {
                        let gscore = grid_4x4_score(data, w, h, x0, sy_px, bw);
                        if gscore >= 4.0 {
                            let area = ((bw / step) * (bw / step)) as f64;
                            let score = area * (1.0 + gscore * 0.35);
                            let rect = Rect {
                                left: x0 as i32,
                                top: sy_px as i32,
                                right: (x0 + bw) as i32,
                                bottom: (sy_px + bw) as i32,
                            };
                            if best.is_none_or(|(prev, _)| score > prev) {
                                best = Some((score, rect));
                            }
                        }
                        sy_px += 8;
                    }
                } else if rejected_log.len() < 6 {
                    rejected_log.push(format!(
                        "t={thresh} {bw}x{bh} r={ratio:.2} d={density:.2}:aspect"
                    ));
                }
            }
        }
        if best.is_some() {
            break;
        }
    }
    if best.is_none() {
        tracing::info!(
            frame_w = w,
            frame_h = h,
            ?page_bg,
            min_dim,
            rejected = ?rejected_log,
            "2048 find_board_rect found no candidate"
        );
    }
    best.map(|(_, r)| r)
}

/// Samples the median background BGR color of each of the 16 cells (avoiding center digits).
fn sample_cells(data: &[u8], w: usize, h: usize) -> Option<[[i16; 3]; 16]> {
    if w < 64 || h < 64 || data.len() != w * h * 4 {
        return None;
    }
    let mut out = [[0i16; 3]; 16];
    let pad_x = (w as f64 * 0.03) as usize;
    let pad_y = (h as f64 * 0.03) as usize;
    let iw = w.saturating_sub(pad_x * 2).max(16);
    let ih = h.saturating_sub(pad_y * 2).max(16);
    for row in 0..4 {
        for col in 0..4 {
            let x0 = pad_x + col * iw / 4;
            let x1 = pad_x + (col + 1) * iw / 4;
            let y0 = pad_y + row * ih / 4;
            let y1 = pad_y + (row + 1) * ih / 4;
            let cw = (x1 - x0).max(4);
            let ch = (y1 - y0).max(4);
            let mut ch_vals: [Vec<i16>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            // Sample quiet upper-left and lower-right margin strips inside each cell.
            for dy in [ch / 6, ch / 5, ch * 4 / 5, ch * 5 / 6] {
                for dx in [cw / 6, cw / 5, cw / 4, cw * 3 / 4, cw * 4 / 5, cw * 5 / 6] {
                    let i = ((y0 + dy).min(h - 1) * w + (x0 + dx).min(w - 1)) * 4;
                    ch_vals[0].push(data[i] as i16);
                    ch_vals[1].push(data[i + 1] as i16);
                    ch_vals[2].push(data[i + 2] as i16);
                }
            }
            for k in 0..3 {
                ch_vals[k].sort_unstable();
                out[row * 4 + col][k] = ch_vals[k][ch_vals[k].len() / 2];
            }
        }
    }
    Some(out)
}

#[derive(Default)]
struct ColorPalette {
    entries: Vec<(u8, [i16; 3])>,
}

impl ColorPalette {
    fn color_dist(a: [i16; 3], b: [i16; 3]) -> i16 {
        (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs()
    }

    fn learn(&mut self, exp: u8, color: [i16; 3]) {
        if let Some((_, existing)) = self.entries.iter_mut().find(|(e, _)| *e == exp) {
            for k in 0..3 {
                existing[k] = (existing[k] * 3 + color[k]) / 4;
            }
        } else {
            self.entries.push((exp, color));
        }
    }

    fn learn_board(&mut self, board: &Board, colors: &[[i16; 3]; 16]) {
        for i in 0..16 {
            self.learn(board[i], colors[i]);
        }
    }

    fn color_of(&self, exp: u8) -> Option<[i16; 3]> {
        self.entries.iter().find(|(e, _)| *e == exp).map(|(_, c)| *c)
    }

    /// Classifies a newly spawned tile (must be `2` = exp 1 or `4` = exp 2).
    fn classify_spawn(&self, color: [i16; 3]) -> Option<u8> {
        let empty = self.color_of(0)?;
        if Self::color_dist(color, empty) < 28 {
            return Some(0);
        }
        let d1 = self.color_of(1).map(|c| Self::color_dist(color, c));
        let d2 = self.color_of(2).map(|c| Self::color_dist(color, c));
        match (d1, d2) {
            (Some(a), Some(b)) => Some(if a <= b { 1 } else { 2 }),
            (Some(a), None) if a < 35 => Some(1),
            (None, Some(b)) if b < 35 => Some(2),
            _ => None,
        }
    }
}

/// Parses a 4x4 grid of numbers from a vision model response (`0` or `.` for empty).
pub(crate) fn parse_grid_response(text: &str) -> Option<Board> {
    let mut vals = Vec::with_capacity(16);
    for tok in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '.') {
        if tok.is_empty() {
            continue;
        }
        if tok == "0" || tok == "." {
            vals.push(0u8);
        } else if let Some(exp) = parse_pow2_exp(tok) {
            vals.push(exp);
        }
        if vals.len() == 16 {
            break;
        }
    }
    if vals.len() != 16 {
        return None;
    }
    let mut board = [0u8; 16];
    board.copy_from_slice(&vals);
    Some(board)
}

fn capture_region_cells(rect: Rect, hwnd: isize) -> Option<[[i16; 3]; 16]> {
    use glide_cursor::{ScreenResolution, ScreenshotScope, capture_raw_bgra_frame};
    if !glide_cursor::foreground_window_rect().is_some_and(|w| w.0 == hwnd) {
        return None;
    }
    let f = capture_raw_bgra_frame(
        ScreenResolution::P480,
        ScreenshotScope::Region {
            left: rect.left,
            top: rect.top,
            width: rect.width(),
            height: rect.height(),
        },
    )
    .ok()?;
    sample_cells(&f.bgra, f.width as usize, f.height as usize)
}

async fn read_grid_via_vision(
    providers: &ProviderEngine,
    cfg: &AppConfig,
    rect: Rect,
    hwnd: isize,
) -> Result<(Board, [[i16; 3]; 16])> {
    ensure!(
        !cfg.model.trim().is_empty(),
        "No vision model configured for canvas 2048 board"
    );
    let cells = capture_region_cells(rect, hwnd).context("2048 board crop unavailable")?;
    let shot = glide_cursor::capture_screenshot(
        glide_cursor::ScreenResolution::P720,
        glide_cursor::ScreenshotScope::Region {
            left: rect.left,
            top: rect.top,
            width: rect.width(),
            height: rect.height(),
        },
        &[],
    )?;
    let req = TurnRequest {
        system_prompt: "Transcribe the 4x4 2048 game board image. Return only 4 lines of 4 space-separated numbers, using 0 for empty cells. No extra text.".into(),
        prompt: "Read the 4x4 2048 board row by row from top-left to bottom-right. Use 0 for empty tiles.".into(),
        images: vec![ChatImage {
            mime_type: "image/jpeg".into(),
            base64_data: shot.base64_data,
        }],
        model: cfg.model.clone(),
        effort: glide_core::ReasoningEffort::None,
        codex_fast: cfg.codex_fast_enabled(),
        new_session: true,
    };
    let resp = providers
        .send_turn(&cfg.provider, cfg.api(), &req, None)
        .await
        .map_err(|e| anyhow::anyhow!("2048 board vision read failed: {e}"))?;
    let board = parse_grid_response(&resp.raw_text)
        .with_context(|| format!("Invalid 2048 grid response: {}", resp.raw_text.trim()))?;
    Ok((board, cells))
}

fn find_screen_board(hwnd: isize, doc_rect: Option<Rect>) -> Result<Rect> {
    use glide_cursor::{ScreenResolution, ScreenshotScope, capture_raw_bgra_frame};
    ensure!(
        glide_cursor::foreground_window_rect().is_some_and(|w| w.0 == hwnd),
        "2048 window lost focus"
    );
    let scope = match doc_rect {
        Some(r) => ScreenshotScope::Region {
            left: r.left,
            top: r.top,
            width: r.width(),
            height: r.height(),
        },
        None => ScreenshotScope::Window,
    };
    let f = capture_raw_bgra_frame(ScreenResolution::P720, scope)?;
    tracing::info!(
        frame_w = f.width,
        frame_h = f.height,
        orig_w = f.orig_width,
        orig_h = f.orig_height,
        cropped_to_doc = doc_rect.is_some(),
        "2048 pixel board scan started"
    );
    let local = find_board_rect(&f.bgra, f.width as usize, f.height as usize)
        .context("No square 4x4 2048 board found on screen")?;
    let sx = |x: i32| f.orig_left + x * f.orig_width / f.width as i32;
    let sy = |y: i32| f.orig_top + y * f.orig_height / f.height as i32;
    let rect = Rect {
        left: sx(local.left),
        top: sy(local.top),
        right: sx(local.right),
        bottom: sy(local.bottom),
    };
    tracing::info!(?rect, "2048 pixel board detected");
    Ok(rect)
}

/// Runs the local 2048 expectimax loop using UIA tiles when available, or
/// theme-agnostic pixel tracking (1 initial vision read + learned tile colors)
/// on canvas-only 2048 boards.
pub(crate) async fn run(
    exec: &ToolExecutor,
    hub: &SteeringHub,
    providers: &ProviderEngine,
    cfg: &AppConfig,
    hwnd: isize,
) -> Result<(String, u32)> {
    let mut snap = exec.uia.game_document().await?;
    ensure!(snap.window.hwnd == hwnd && !snap.is_excluded_window, "2048 window changed");
    ensure!(
        !cfg.is_app_excluded(&snap.window.process_name, &snap.window.title),
        "2048 window is private"
    );
    let mut cloud_calls = 0u32;
    let (mut board, board_rect, mut palette) = if let Some(b) = read_board(&snap) {
        (b, None, None)
    } else {
        let doc_rect = snap
            .nodes
            .iter()
            .find(|n| n.role == "doc" && n.rect.width() >= 200 && n.rect.height() >= 200)
            .map(|n| n.rect);
        let rect = find_screen_board(hwnd, doc_rect)?;
        let (b, cells) = read_grid_via_vision(providers, cfg, rect, hwnd).await?;
        cloud_calls += 1;
        let mut pal = ColorPalette::default();
        pal.learn_board(&b, &cells);
        tracing::info!(?b, max_tile = max_tile(&b), "2048 initial visual board acquired");
        (b, Some(rect), Some(pal))
    };
    let mut gate = GameGate::new(Category::ChangingGrid, &snap, hub);
    let mut moves_played = 0u32;
    let mut stalled = 0u8;
    let mut best = max_tile(&board);
    let mut last_vision_sync = Instant::now();

    loop {
        ensure!(!hub.is_cancelled() && !hub.is_paused(), "Cancelled by user");
        let candidates = ranked_moves(&board);
        if candidates.is_empty() {
            return Ok((
                format!("2048 finished after {moves_played} moves (max tile {best})"),
                cloud_calls,
            ));
        }
        let dir = candidates[0];
        let Some((expected, _)) = slide(&board, dir) else {
            return Ok((
                format!("2048 finished after {moves_played} moves (max tile {best})"),
                cloud_calls,
            ));
        };
        let args = json!({ "keys": dir.key() });
        gate.check(&snap, hub, "hotkey", args.clone())?;
        let t = Instant::now();
        let res = exec
            .execute_observed("hotkey", &args, Some(&snap), cfg, true, Some(hub.clone()))
            .await?;
        ensure!(!res.aborted_by_user, "Cancelled by user");
        moves_played += 1;
        tracing::info!(
            dir = dir.label(),
            moves_played,
            max_tile = best,
            cloud_calls,
            dispatch_ms = t.elapsed().as_millis() as u64,
            "2048 local move"
        );
        // Wait briefly for the tile slide animation.
        tokio::time::sleep(Duration::from_millis(145)).await;
        snap = exec.uia.game_document().await?;
        ensure!(snap.window.hwnd == hwnd && !snap.is_excluded_window, "2048 window changed");

        let next_opt = if let Some(rect) = board_rect {
            let cells = capture_region_cells(rect, hwnd);
            let pal = palette.as_mut().unwrap();
            if let Some(live_colors) = cells {
                // Reconstruct the board from expected + newly spawned tile color.
                let mut reconstructed = expected;
                let mut spawn_candidates = 0usize;
                let mut unknown_spawn = false;
                let mut board_changed = false;
                if let Some(empty_col) = pal.color_of(0) {
                    for i in 0..16 {
                        if expected[i] != 0 && ColorPalette::color_dist(live_colors[i], empty_col) >= 28 {
                            pal.learn(expected[i], live_colors[i]);
                        }
                        if expected[i] != board[i] && ColorPalette::color_dist(live_colors[i], empty_col) >= 28 {
                            board_changed = true;
                        }
                        if expected[i] == 0 {
                            match pal.classify_spawn(live_colors[i]) {
                                Some(0) => {}
                                Some(exp) => {
                                    reconstructed[i] = exp;
                                    spawn_candidates += 1;
                                    board_changed = true;
                                }
                                None => {
                                    unknown_spawn = true;
                                }
                            }
                        }
                    }
                } else {
                    unknown_spawn = true;
                }
                if !unknown_spawn && spawn_candidates == 1 && board_changed {
                    Some(reconstructed)
                } else if last_vision_sync.elapsed() >= Duration::from_secs(2) && cloud_calls < 12 {
                    // Resync once with vision to learn a new tile color (e.g. first `4` or drift).
                    match read_grid_via_vision(providers, cfg, rect, hwnd).await {
                        Ok((fresh, fresh_cells)) => {
                            cloud_calls += 1;
                            last_vision_sync = Instant::now();
                            pal.learn_board(&fresh, &fresh_cells);
                            tracing::info!(cloud_calls, max_tile = max_tile(&fresh), "2048 visual resync");
                            Some(fresh)
                        }
                        Err(_) => Some(board),
                    }
                } else if spawn_candidates == 0 && !unknown_spawn {
                    // Board didn't visibly change yet.
                    Some(board)
                } else {
                    // Fall back to expected + assume 2 if we already capped cloud calls.
                    Some(reconstructed)
                }
            } else {
                None
            }
        } else {
            read_board(&snap)
        };

        let Some(next) = next_opt else {
            return Ok((
                format!("2048 stopped after {moves_played} moves (max tile {best})"),
                cloud_calls,
            ));
        };
        if next == board {
            stalled += 1;
            if stalled >= 4 {
                return Ok((
                    format!("2048 finished after {moves_played} moves (max tile {best})"),
                    cloud_calls,
                ));
            }
            if let Some(&alt) = candidates.get(1) {
                let alt_args = json!({ "keys": alt.key() });
                gate.check(&snap, hub, "hotkey", alt_args.clone())?;
                let _ = exec
                    .execute_observed("hotkey", &alt_args, Some(&snap), cfg, true, Some(hub.clone()))
                    .await?;
                tokio::time::sleep(Duration::from_millis(145)).await;
            }
        } else {
            stalled = 0;
            board = next;
            best = best.max(max_tile(&board));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glide_uia::UiNode;

    #[test]
    fn slide_merges_once_per_pair() {
        let b: Board = [
            1, 1, 1, 1,
            0, 0, 0, 0,
            0, 0, 0, 0,
            0, 0, 0, 0,
        ];
        let (left, score) = slide(&b, Dir::Left).unwrap();
        assert_eq!(&left[..4], &[2, 2, 0, 0]);
        assert_eq!(score, 8);
        assert!(slide(&b, Dir::Up).is_none());
    }

    #[test]
    fn expectimax_prefers_valid_merge_and_detects_game_over() {
        let b: Board = [
            1, 2, 3, 4,
            2, 3, 4, 5,
            3, 4, 5, 6,
            4, 5, 6, 7,
        ];
        assert!(ranked_moves(&b).is_empty());

        let playable: Board = [
            5, 4, 3, 2,
            0, 0, 0, 0,
            0, 0, 0, 0,
            0, 0, 0, 0,
        ];
        assert!(!ranked_moves(&playable).is_empty());
    }

    #[test]
    fn read_board_parses_4x4_uia_tiles() {
        let mut s = UiSnapshot::default();
        s.window.title = "Play 2048".into();
        s.nodes.push(UiNode {
            role: "group".into(),
            rect: Rect { left: 100, top: 100, right: 500, bottom: 500 },
            ..Default::default()
        });
        s.nodes.push(UiNode {
            role: "text".into(),
            name: "2".into(),
            rect: Rect { left: 110, top: 110, right: 190, bottom: 190 },
            ..Default::default()
        });
        s.nodes.push(UiNode {
            role: "text".into(),
            name: "16".into(),
            rect: Rect { left: 410, top: 410, right: 490, bottom: 490 },
            ..Default::default()
        });
        let board = read_board(&s).unwrap();
        assert_eq!(board[0], 1);
        assert_eq!(board[15], 4);
        assert_eq!(max_tile(&board), 16);
    }

    #[test]
    fn routing_stays_strictly_scoped_to_2048_pages() {
        let mut chess = UiSnapshot::default();
        chess.window.title = "Chess.com".into();
        assert!(!requested("play this game", &chess));

        let mut g2048 = UiSnapshot::default();
        g2048.window.title = "2048".into();
        assert!(requested("play this game", &g2048));
        assert!(!requested("don't play", &g2048));
        assert!(!requested("how do I win?", &g2048));
    }

    #[test]
    fn find_board_rect_ignores_header_and_right_ad() {
        let (w, h) = (640usize, 400usize);
        // Cream background
        let mut data = vec![0u8; w * h * 4];
        for p in data.chunks_exact_mut(4) {
            p.copy_from_slice(&[240, 248, 250, 255]);
        }
        // Thin header bar at top
        for y in 20..50 {
            for x in 180..420 {
                let i = (y * w + x) * 4;
                data[i..i + 4].copy_from_slice(&[100, 110, 120, 255]);
            }
        }
        // Main 4x4 board (240x240)
        for y in 80..320 {
            for x in 180..420 {
                let i = (y * w + x) * 4;
                data[i..i + 4].copy_from_slice(&[160, 175, 185, 255]);
            }
        }
        // Smaller ad box on the right (100x100)
        for y in 140..240 {
            for x in 500..600 {
                let i = (y * w + x) * 4;
                data[i..i + 4].copy_from_slice(&[50, 50, 200, 255]);
            }
        }
        let r = find_board_rect(&data, w, h).unwrap();
        assert!((r.left - 180).abs() <= 4 && (r.top - 80).abs() <= 4);
        assert!((r.width() - 240).abs() <= 8 && (r.height() - 240).abs() <= 8);
    }

    #[test]
    fn parse_grid_response_reads_4x4() {
        let b = parse_grid_response("4 0 0 0\n8 4 2 2\n64 8 4 0\n256 32 16 4").unwrap();
        assert_eq!(b[0], 2);
        assert_eq!(b[1], 0);
        assert_eq!(b[12], 8);
        assert_eq!(b[15], 2);
        assert!(parse_grid_response("only 2 4").is_none());
    }

    #[test]
    fn palette_learns_and_classifies_spawn_tile() {
        let mut pal = ColorPalette::default();
        pal.learn(0, [160, 175, 185]);
        pal.learn(1, [218, 228, 238]);
        pal.learn(2, [200, 224, 237]);
        assert_eq!(pal.classify_spawn([162, 174, 186]), Some(0));
        assert_eq!(pal.classify_spawn([217, 229, 238]), Some(1));
        assert_eq!(pal.classify_spawn([201, 223, 236]), Some(2));
    }

    #[test]
    fn routing_accepts_imperfect_stt_and_yields_to_visible_buttons() {
        let mut s = UiSnapshot::default();
        s.window.title = "2048 • Play the Free Online Game".into();
        s.nodes.push(UiNode {
            role: "btn".into(),
            name: "New Game".into(),
            is_enabled: true,
            rect: Rect { left: 600, top: 80, right: 739, bottom: 130 },
            ..Default::default()
        });
        assert!(requested("He played his game.", &s));
        assert!(requested("Keep going", &s));
        assert!(!requested("Press New Game", &s));
        assert!(!requested("What is my score?", &s));
        assert!(!requested("Don't play", &s));
    }
}
