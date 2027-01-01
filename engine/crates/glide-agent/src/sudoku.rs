//! All indices are logical row-major cells. No desktop coordinates survive a key.
mod canvas;
type Grid = [u8; 81];
const ALL: u16 = 0x3fe;
fn unit(i: usize) -> [usize; 3] {
    [i / 9, 9 + i % 9, 18 + i / 27 * 3 + i % 9 / 3]
}
fn solve(grid: Grid) -> Option<Grid> {
    fn visit(mut g: Grid, found: &mut Vec<Grid>, fuel: &mut usize) {
        loop {
            if *fuel == 0 || found.len() > 1 {
                return;
            }
            *fuel -= 1;
            let mut used = [0u16; 27];
            for (i, &d) in g.iter().enumerate() {
                if d == 0 {
                    continue;
                }
                if d > 9 {
                    return;
                }
                for u in unit(i) {
                    if used[u] & (1 << d) != 0 {
                        return;
                    }
                    used[u] |= 1 << d;
                }
            }
            let mut places = [[0u128; 10]; 27];
            let mut best = (10, 0, 0u16);
            for i in 0..81 {
                if g[i] != 0 {
                    continue;
                }
                let mask = unit(i).iter().fold(ALL, |m, &u| m & !used[u]);
                if mask == 0 {
                    return;
                }
                best = best.min((mask.count_ones(), i, mask));
                for d in 1..10 {
                    if mask & (1 << d) != 0 {
                        for u in unit(i) {
                            places[u][d] |= 1 << i;
                        }
                    }
                }
            }
            if best.0 == 10 {
                found.push(g);
                return;
            }
            if best.0 == 1 {
                g[best.1] = best.2.trailing_zeros() as u8;
                continue;
            }
            let mut forced = None;
            for u in 0..27 {
                for d in 1..10 {
                    if used[u] & (1 << d) != 0 {
                        continue;
                    }
                    let cells = places[u][d];
                    if cells == 0 {
                        return;
                    }
                    if cells.is_power_of_two() {
                        forced = Some((cells.trailing_zeros() as usize, d as u8));
                    }
                }
            }
            if let Some((i, d)) = forced {
                g[i] = d;
                continue;
            }
            for d in 1..=9 {
                if best.2 & (1 << d) != 0 {
                    g[best.1] = d;
                    visit(g, found, fuel)
                }
            }
            return;
        }
    }
    let mut solutions = vec![];
    let mut fuel = 20000;
    visit(grid, &mut solutions, &mut fuel);
    if solutions.len() == 1 && fuel > 0 {
        solutions.pop()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unique() {
        let g =
            b"530070000600195000098000060800060003400803001700020006060000280000419005000080079"
                .map(|b| b - b'0');
        let now = std::time::Instant::now();
        let s = solve(g).unwrap();
        println!("solve {:?}", now.elapsed());
        assert_eq!(
            s,
            b"534678912672195348198342567859761423426853791713924856961537284287419635345286179"
                .map(|b| b - b'0')
        );
        let mut bad = g;
        bad[1] = 5;
        assert!(solve(bad).is_none());
        assert!(solve([0; 81]).is_none());
    }
}

use anyhow::{Context, Result, ensure};
use glide_core::{AppConfig, SteeringHub};
use glide_uia::UiSnapshot;

#[derive(Clone, PartialEq)]
struct Puzzle {
    page: (isize, String, String),
    digits: Grid,
    fixed: Grid,
    selected: Option<usize>,
}

// Controls are optional hints. A visible positive notes toggle prevents entry.
// Correctness is checked against the entire grid after every key.
fn notes_enabled(s: &UiSnapshot) -> bool {
    s.nodes.iter().enumerate().any(|(i, n)| {
        let name = n.name.trim().to_ascii_lowercase();
        let mut words = name.split_whitespace();
        if words
            .next()
            .is_none_or(|w| w.trim_end_matches(':') != "notes")
        {
            return false;
        }
        let enabled = |field: &str| {
            matches!(
                field.trim().to_ascii_lowercase().as_str(),
                "on" | "checked" | "true" | "pressed" | "aria-pressed=true"
            )
        };
        words.any(enabled)
            || n.state.as_deref().is_some_and(enabled)
            || n.value.as_deref().is_some_and(enabled)
            || (name == "notes" && s.nodes.get(i + 1).is_some_and(|next| enabled(&next.name)))
    })
}

impl Puzzle {
    fn read(s: &UiSnapshot) -> Result<(Self, [glide_uia::Rect; 81])> {
        let root = s
            .nodes
            .first()
            .filter(|n| n.role == "doc" && n.id.starts_with("page-"))
            .context("Missing puzzle document")?;
        let url = root.value.as_deref().unwrap_or_default();
        ensure!(!s.is_excluded_window, "Private puzzle window");
        let mut rects = [glide_uia::Rect::default(); 81];
        let mut fixed = [0; 81];
        let mut digits = [0; 81];
        let mut seen = [false; 81];
        let mut selected = None;
        for n in &s.nodes {
            let name = n.name.to_ascii_lowercase();
            ensure!(
                !n.is_protected && n.dialog_title.is_none() && n.role != "win",
                "Overlay or private field"
            );
            let tokens = name
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            let ["row", r, "column", c, rest @ ..] = tokens.as_slice() else {
                continue;
            };
            let (r, c) = (r.parse::<usize>()?, c.parse::<usize>()?);
            ensure!((1..=9).contains(&r) && (1..=9).contains(&c), "Invalid cell");
            let i = (r - 1) * 9 + c - 1;
            ensure!(!seen[i], "Duplicate cell");
            seen[i] = true;
            rects[i] = n.rect;
            let value = n.value.as_deref().or_else(|| {
                rest.iter()
                    .copied()
                    .find(|v| v.parse::<u8>().is_ok() || matches!(*v, "blank" | "empty"))
            });
            let locked = !n.is_enabled || rest.contains(&"given") || rest.contains(&"fixed");
            if locked && value.is_none_or(str::is_empty) {
                digits[i] = 255;
                fixed[i] = 255;
                continue;
            }
            let d = match value.context(canvas::Unreadable)? {
                "blank" | "empty" | "" => 0,
                v => v.parse::<u8>()?,
            };
            ensure!(d <= 9, "Invalid digit");
            digits[i] = d;
            if locked {
                ensure!(d > 0, "Locked blank");
                fixed[i] = d;
            }
            if n.has_focus
                || n.state
                    .as_deref()
                    .is_some_and(|state| state.split(',').any(|v| v == "selected"))
            {
                ensure!(selected.replace(i).is_none(), "Multiple selected cells");
            }
        }
        if seen.contains(&false) {
            // Partial accessibility trees cannot supply a grid. Use a complete
            // independent reading instead of mixing cells from two sources.
            (digits, selected, rects) = canvas::read(s)?;
            fixed = [0; 81];
        }
        if digits.contains(&255) {
            recover_digits(s, &rects, &mut digits)?;
            for i in 0..81 {
                if fixed[i] == 255 {
                    fixed[i] = digits[i]
                }
            }
        }
        Ok((
            Self {
                page: (s.window.hwnd, root.id.clone(), url.into()),
                digits,
                fixed,
                selected,
            },
            rects,
        ))
    }
    fn consistent(&self, other: &Self, expected: &Grid) -> bool {
        if self.page != other.page {
            tracing::warn!(
                window_changed = self.page.0 != other.page.0,
                document_changed = self.page.1 != other.page.1,
                url_changed = self.page.2 != other.page.2,
                "Sudoku binding changed"
            );
            return false;
        }
        let mut matches = true;
        for (i, &digit) in expected.iter().enumerate() {
            if other.digits[i] != digit || self.fixed[i] != other.fixed[i] {
                tracing::warn!(
                    row = i / 9 + 1,
                    column = i % 9 + 1,
                    previous = self.digits[i],
                    expected = digit,
                    observed = other.digits[i],
                    fixed = self.fixed[i],
                    observed_fixed = other.fixed[i],
                    "Sudoku cell mismatch"
                );
                matches = false;
            }
        }
        matches
    }
}
fn direction(a: usize, b: usize) -> (&'static str, usize) {
    if a / 9 < b / 9 {
        ("down", a + 9)
    } else if a / 9 > b / 9 {
        ("up", a - 9)
    } else if a < b {
        ("right", a + 1)
    } else {
        ("left", a - 1)
    }
}
type Observation = (Puzzle, UiSnapshot, [glide_uia::Rect; 81]);

// A successful OCR pass can still contain a faded digit. Use the existing
// settling budget for both unreadable frames and readable disagreements.
// Only the final attempt forces a full document refresh.
async fn settle<F: std::future::Future<Output = Result<Observation>>>(
    observe: &impl Fn(bool) -> F,
    previous: &Puzzle,
    expected: &Grid,
    selection: Option<usize>,
) -> Result<Observation> {
    const ATTEMPTS: usize = 10;
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(110)).await;
        }
        match observe(attempt + 1 == ATTEMPTS).await {
            Ok((candidate, page, bounds)) => {
                let matches = previous.consistent(&candidate, expected);
                ensure!(candidate.page == previous.page, "Puzzle document changed");
                if matches && selection.is_none_or(|i| candidate.selected == Some(i)) {
                    if attempt > 0 {
                        tracing::info!(attempt, "Sudoku observation recovered");
                    }
                    return Ok((candidate, page, bounds));
                }
            }
            Err(e) if e.is::<canvas::Unreadable>() || e.to_string().contains("0x80040201") => {
                tracing::debug!(attempt, error=%e, "Waiting for readable puzzle");
            }
            Err(e) => return Err(e),
        }
    }
    anyhow::bail!("Puzzle did not settle to the expected grid or selection")
}

pub(crate) async fn run(
    exec: &crate::executor::ToolExecutor,
    hub: &SteeringHub,
    cfg: &AppConfig,
    hwnd: isize,
) -> Result<()> {
    let epoch = hub.cancel_epoch();
    let generation = hub.intent_generation();
    let observe = |reset: bool| async move {
        ensure!(
            !hub.is_cancelled()
                && !hub.is_paused()
                && generation == hub.intent_generation()
                && epoch == hub.cancel_epoch(),
            "Interrupted puzzle"
        );
        let s = if reset {
            exec.uia.reacquire_game().await?
        } else {
            exec.uia.game_document().await?
        };
        ensure!(
            s.window.hwnd == hwnd && !cfg.is_app_excluded(&s.window.process_name, &s.window.title),
            "Puzzle window changed"
        );
        let (puzzle, rects) = Puzzle::read(&s)?;
        Ok::<_, anyhow::Error>((puzzle, s, rects))
    };
    let (initial, start, _) = observe(true).await?;
    let (mut current, mut page, mut bounds) =
        settle(&observe, &initial, &initial.digits, None).await?;
    let mut gate = crate::games::GameGate::new(crate::games::Category::StaticPuzzle, &start, hub);
    let t = std::time::Instant::now();
    let solution =
        solve(current.digits).context("Puzzle is inconsistent, ambiguous or over budget")?;
    tracing::info!(
        game_mode = "static_puzzle",
        search_ms = t.elapsed().as_secs_f64() * 1000.,
        "solved"
    );
    for target in 0..81 {
        if current.digits[target] != 0 {
            continue;
        }
        let mut use_tap = false;
        let mut tapped = false;
        loop {
            // The just-verified post-input observation is also the next
            // pre-input state. Live target and cancellation checks still run.
            ensure!(
                !notes_enabled(&page),
                "Turn off notes before entering digits"
            );
            let mut expected = current.digits;
            let ready = if let Some(i) = current.selected {
                !bounds[i].is_empty()
                    && exec
                        .uia
                        .game_target(&page, bounds[i].center(), true)
                        .await
                        .is_ok()
            } else {
                false
            };
            if !ready || use_tap {
                ensure!(
                    !cfg.pointer_independent_mode,
                    "Select a puzzle cell or enable pointer control"
                );
                ensure!(!tapped, "Could not verify keyboard focus");
                ensure!(!bounds[target].is_empty(), "Missing target cell geometry");
                let (x, y) = bounds[target].center();
                exec.uia.game_target(&page, (x, y), false).await?;
                gate.check(&page, hub, "click", serde_json::json!({"x":x,"y":y}))?;
                glide_cursor::input::ensure_not_confirm_dialog(hwnd)?;
                glide_cursor::input::window_tap(hwnd, x, y)?;
                (current, page, bounds) =
                    settle(&observe, &current, &expected, Some(target)).await?;
                tapped = true;
                use_tap = false;
                continue;
            }
            let selected = current.selected.context("Missing selection")?;
            let typing = selected == target;
            let (key, next) = if typing {
                expected[target] = solution[target];
                (solution[target].to_string(), target)
            } else {
                let (k, n) = direction(selected, target);
                (k.to_string(), n)
            };
            ensure!(
                !hub.is_cancelled()
                    && !hub.is_paused()
                    && hub.cancel_epoch() == epoch
                    && hub.intent_generation() == generation,
                "Puzzle interrupted"
            );
            #[cfg(windows)]
            ensure!(
                unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as isize
                } == hwnd,
                "Focus lost"
            );
            gate.check(&page, hub, "hotkey", serde_json::json!({"keys":key}))?;
            let dispatch = std::time::Instant::now();
            glide_cursor::send_hotkey(&key)?;
            tracing::info!(
                input_dispatch_ms = dispatch.elapsed().as_millis() as u64,
                "cell input"
            );
            tokio::time::sleep(std::time::Duration::from_millis(45)).await;
            let mut observed = settle(&observe, &current, &expected, None).await?;
            if !typing && observed.0 == current {
                tokio::time::sleep(std::time::Duration::from_millis(110)).await;
                observed = settle(&observe, &current, &expected, None).await?;
                use_tap = observed.0 == current;
            }
            if !typing && !use_tap && observed.0.selected != Some(next) {
                observed = settle(&observe, &current, &expected, Some(next)).await?;
            }
            (current, page, bounds) = observed;
            if typing {
                break;
            }
        }
    }
    Ok(())
}
#[test]
fn recovery() {
    let mut p = Puzzle {
        page: (1, "page-1".into(), "puzzle".into()),
        digits: [0; 81],
        fixed: [0; 81],
        selected: Some(0),
    };
    let old = p.clone();
    assert!(p.consistent(&old, &old.digits));
    p.fixed[0] = 2;
    assert!(!p.consistent(&old, &old.digits));
    p = old.clone();
    p.digits[1] = 2;
    assert!(!old.consistent(&p, &old.digits));
    assert_eq!(direction(8, 9), ("down", 17));
}
// Match unreadable givens only against labelled exemplars in this very grid.
// Unknown blanks, ambiguous shapes and partial grids are never guessed.
fn recover_digits(s: &UiSnapshot, rects: &[glide_uia::Rect; 81], digits: &mut Grid) -> Result<()> {
    use glide_cursor::{ScreenResolution, ScreenshotScope, capture_raw_bgra_frame};
    ensure!(
        glide_cursor::foreground_window_rect().is_some_and(|w| w.0 == s.window.hwnd),
        "Lost puzzle focus"
    );
    let (left, top) = (rects[0].left, rects[0].top);
    let (width, height) = (rects[80].right - left, rects[80].bottom - top);
    ensure!(
        width >= 216 && height >= 216 && width <= 3000 && height <= 3000,
        "Invalid puzzle crop"
    );
    for (i, r) in rects.iter().enumerate() {
        ensure!(
            r.contains_point(
                left + (2 * (i % 9) as i32 + 1) * width / 18,
                top + (2 * (i / 9) as i32 + 1) * height / 18
            ),
            "Unstable grid geometry"
        );
    }
    let frame = capture_raw_bgra_frame(
        ScreenResolution::P480,
        ScreenshotScope::Region {
            left,
            top,
            width,
            height,
        },
    )?;
    tracing::info!(bytes_captured = frame.bgra.len(), "Accessible clue crop");
    let glyph = |i: usize| {
        let mut bits = Vec::new();
        for y in 0..24 {
            for x in 0..16 {
                let px = (i % 9 * 32 + 8 + x) * frame.width as usize / 288;
                let py = (i / 9 * 32 + 4 + y) * frame.height as usize / 288;
                let at = (py * frame.width as usize + px) * 4;
                let rgb = &frame.bgra[at..at + 3];
                bits.push(rgb.iter().map(|&v| v as i32).sum::<i32>() / 3);
            }
        }
        let mut sorted = bits.clone();
        sorted.sort_unstable();
        let bg = sorted[192];
        bits.into_iter()
            .map(|v| (v - bg).abs() > 55)
            .collect::<Vec<_>>()
    };
    let original = *digits;
    let known: Vec<_> = original
        .iter()
        .enumerate()
        .filter(|(_, v)| (1..=9).contains(*v))
        .map(|(i, &d)| (d, glyph(i)))
        .collect();
    for (i, d) in digits.iter_mut().enumerate().filter(|(_, v)| **v == 255) {
        let mask = glyph(i);
        let ink = mask.iter().filter(|&&b| b).count();
        ensure!(ink > 18, "Unreadable given");
        let mut scores = [usize::MAX; 10];
        for (k, v) in &known {
            let n = mask.iter().zip(v).filter(|(x, y)| x != y).count();
            scores[*k as usize] = scores[*k as usize].min(n);
        }
        let k = (1..10).min_by_key(|&j| scores[j]).unwrap();
        ensure!(
            scores[k] <= ink / 5 && (1..10).all(|j| j == k || scores[j] > scores[k] + ink / 3),
            "Uncertain digit"
        );
        *d = k as u8;
    }
    Ok(())
}
#[test]
fn accessible_grid_checks_focus_notes_and_clues() {
    use glide_uia::UiNode;
    let mut s = UiSnapshot::default();
    s.nodes.push(UiNode {
        id: "page-1".into(),
        role: "doc".into(),
        value: Some("https://sudoku.com/".into()),
        ..Default::default()
    });
    for text in ["Notes off", "Mistakes: 0/3"] {
        s.nodes.push(UiNode {
            name: text.into(),
            ..Default::default()
        })
    }
    for i in 0..81 {
        s.nodes.push(UiNode {
            name: format!(
                "Row {}, Column {}, {}",
                i / 9 + 1,
                i % 9 + 1,
                if i == 0 { "given 5" } else { "blank" }
            ),
            is_enabled: true,
            has_focus: i == 1,
            ..Default::default()
        });
    }
    let (p, _) = Puzzle::read(&s).unwrap();
    assert_eq!(p.fixed[0], 5);
    assert_eq!(p.selected, Some(1));
    s.nodes[1].name = "Notes on".into();
    assert!(notes_enabled(&s));
    s.nodes[4].has_focus = false;
    s.nodes.drain(1..3);
    s.nodes[0].value = None;
    let (unfocused, _) = Puzzle::read(&s).unwrap();
    assert_eq!(unfocused.selected, None);
    assert_eq!(unfocused.digits, p.digits);
    assert!(!notes_enabled(&s));
    for text in ["Mistakes", "0", "/", "3"] {
        s.nodes.push(UiNode {
            name: text.into(),
            ..Default::default()
        });
    }
    assert!(Puzzle::read(&s).unwrap().0 == unfocused);
}

#[tokio::test]
async fn settle_retries_missing_digit_but_never_adopts_a_different_puzzle() {
    use std::cell::Cell;
    let mut puzzle = Puzzle {
        page: (1, "page-1".into(), "puzzle".into()),
        digits: [0; 81],
        fixed: [0; 81],
        selected: Some(5),
    };
    puzzle.digits[2] = 7;
    let mut expected = puzzle.digits;
    expected[5] = 4;
    let calls = Cell::new(0);
    let resets = Cell::new(0);
    let sequence = |reset: bool| {
        calls.set(calls.get() + 1);
        if reset {
            resets.set(resets.get() + 1);
        }
        let mut next = puzzle.clone();
        next.digits = expected;
        match calls.get() {
            1 => return std::future::ready(Err(canvas::Unreadable.into())),
            2 => next.digits[2] = 0,
            3 => next.digits[5] = 0,
            _ => next.selected = Some(6),
        }
        std::future::ready(Ok((next, UiSnapshot::default(), [Default::default(); 81])))
    };
    let (confirmed, _, _) = settle(&sequence, &puzzle, &expected, None).await.unwrap();
    assert_eq!(confirmed.digits, expected);
    assert_eq!((calls.get(), resets.get()), (4, 0));
    let mut other = puzzle.clone();
    other.page.1 = "page-2".into();
    assert!(settle(&sequence, &other, &expected, None).await.is_err());
    assert_eq!(calls.get(), 5);
    assert!(
        settle(&sequence, &puzzle, &puzzle.digits, None)
            .await
            .is_err()
    );
    assert_eq!(resets.get(), 1);
}
