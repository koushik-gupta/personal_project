//! Local 2048 engine using expectimax search and keyboard arrow dispatch.
//! Strictly scoped to Category::ChangingGrid with GameGate safety checks.
use crate::executor::ToolExecutor;
use crate::games::{Category, GameGate};
use anyhow::{Context, Result, ensure};
use glide_core::{AppConfig, SteeringHub};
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

/// True when the user asks to play 2048 on a 2048 page.
pub(crate) fn requested(goal: &str, s: &UiSnapshot) -> bool {
    if !is_surface(s) {
        return false;
    }
    let g = goal.to_ascii_lowercase();
    if g.trim_end().ends_with('?') {
        return false;
    }
    let words: Vec<&str> = g
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let has = |w: &str| words.contains(&w);
    if ["not", "don", "dont", "stop", "avoid", "explain", "hint", "how"]
        .iter()
        .any(|w| has(w))
    {
        return false;
    }
    has("play") || has("continue") || has("solve") || has("win") || has("2048")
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

/// Runs the local 2048 expectimax loop until game over, cancellation, or unreadable state.
pub(crate) async fn run(
    exec: &ToolExecutor,
    hub: &SteeringHub,
    cfg: &AppConfig,
    hwnd: isize,
) -> Result<String> {
    let mut snap = exec.uia.game_document().await?;
    ensure!(snap.window.hwnd == hwnd && !snap.is_excluded_window, "2048 window changed");
    ensure!(
        !cfg.is_app_excluded(&snap.window.process_name, &snap.window.title),
        "2048 window is private"
    );
    let mut board = read_board(&snap).context("No readable 4x4 2048 grid in UIA")?;
    let mut gate = GameGate::new(Category::ChangingGrid, &snap, hub);
    let mut moves_played = 0u32;
    let mut stalled = 0u8;
    let mut best = max_tile(&board);

    loop {
        ensure!(!hub.is_cancelled() && !hub.is_paused(), "Cancelled by user");
        let candidates = ranked_moves(&board);
        if candidates.is_empty() {
            return Ok(format!("2048 finished after {moves_played} moves (max tile {best})"));
        }
        let dir = candidates[0];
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
            dispatch_ms = t.elapsed().as_millis() as u64,
            "2048 local move"
        );
        // Wait briefly for the slide animation before reading the next board state.
        tokio::time::sleep(Duration::from_millis(130)).await;
        snap = exec.uia.game_document().await?;
        ensure!(snap.window.hwnd == hwnd && !snap.is_excluded_window, "2048 window changed");
        let Some(next) = read_board(&snap) else {
            return Ok(format!("2048 stopped after {moves_played} moves (max tile {best})"));
        };
        if next == board {
            stalled += 1;
            if stalled >= 4 {
                return Ok(format!("2048 stalled after {moves_played} moves (max tile {best})"));
            }
            // Try the next-best legal direction on the following step if a slide didn't register.
            if let Some(&alt) = candidates.get(1) {
                let alt_args = json!({ "keys": alt.key() });
                gate.check(&snap, hub, "hotkey", alt_args.clone())?;
                let _ = exec
                    .execute_observed("hotkey", &alt_args, Some(&snap), cfg, true, Some(hub.clone()))
                    .await?;
                tokio::time::sleep(Duration::from_millis(130)).await;
                snap = exec.uia.game_document().await?;
                if let Some(after_alt) = read_board(&snap) {
                    if after_alt != board {
                        stalled = 0;
                    }
                    board = after_alt;
                    best = best.max(max_tile(&board));
                }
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
}
