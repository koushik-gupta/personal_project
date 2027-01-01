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
    selected: usize,
    mistakes: u8,
}
// Chromium may expose a label, toggle and value as different UIA siblings.
// Only associate nearby, unambiguous state tokens with a named control.
fn puzzle_status(s: &UiSnapshot) -> Result<u8> {
    let mut notes = None;
    let mut saw_notes = false;
    let mut mistakes = None;
    let mut conflict = false;
    let mut labels = Vec::<String>::new();
    for (i, label) in s.nodes.iter().enumerate() {
        let name = label.name.trim().to_ascii_lowercase();
        let key = name.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
        if !matches!(key, "notes" | "mistakes") {
            continue;
        }
        if key == "notes" {
            saw_notes = true;
        }
        let previous = i
            .checked_sub(1)
            .filter(|_| key == "mistakes")
            .and_then(|j| s.nodes.get(j))
            .filter(|n| n.name.trim().starts_with(|c: char| c.is_ascii_digit()) && n.name.contains('/'));
        for (offset, n) in std::iter::once(label)
            .chain(previous)
            .chain(s.nodes[i + 1..].iter().take(3))
            .enumerate()
        {
            let raw = n.name.trim();
            let lower = raw.to_ascii_lowercase();
            let text = if offset == 0 {
                lower[key.len()..].trim_start_matches(|c: char| c.is_whitespace() || c == ':')
            } else {
                if matches!(n.role.as_str(), "edit" | "doc" | "history") {
                    break;
                }
                if lower.starts_with("notes") || lower.starts_with("mistakes") {
                    break;
                }
                if !label.rect.is_empty() && !n.rect.is_empty() {
                    let gap = label.rect.height().max(n.rect.height()).max(1);
                    if n.rect.left > label.rect.right + 4 * gap
                        || n.rect.right < label.rect.left - 4 * gap
                        || n.rect.top > label.rect.bottom + gap
                        || n.rect.bottom < label.rect.top - gap
                    {
                        break;
                    }
                }
                lower.as_str()
            };
            if offset > 0
                && key == "notes"
                && !text.is_empty()
                && !matches!(text, "on" | "off" | "checked" | "unchecked" | "true" | "false")
                && !text.starts_with("aria-pressed")
            {
                if text.len() <= 16 {
                    labels.push(raw.to_owned());
                }
                break;
            }
            let mut matched = false;
            for field in [Some(text), n.state.as_deref(), n.value.as_deref()]
                .into_iter()
                .flatten()
            {
                let value = field.trim().to_ascii_lowercase();
                if key == "notes" {
                    let normalized = value.replace(['=', ':', '"'], " ");
                    let mode = normalized.split_whitespace().collect::<Vec<_>>();
                    let state = match mode.as_slice() {
                        ["off" | "unchecked" | "false"] | ["aria-pressed" | "pressed", "false"] => false,
                        ["on" | "checked" | "true" | "pressed"]
                        | ["aria-pressed" | "pressed", "true"] => true,
                        _ => continue,
                    };
                    conflict |= notes.replace(state).is_some_and(|old| old != state);
                } else {
                    let (current, max) = value
                        .split_once('/')
                        .map_or((value.as_str(), None), |(a, b)| (a, Some(b.trim())));
                    if offset != 0 && max.is_none() {
                        continue;
                    }
                    let Ok(count) = current.trim().parse::<u8>() else {
                        continue;
                    };
                    if max.is_some_and(|m| {
                        m.parse::<u8>().map_or(true, |limit| limit == 0 || count > limit)
                    }) {
                        continue;
                    }
                    conflict |= mistakes.replace(count).is_some_and(|old| old != count);
                }
                matched = true;
                labels.push(field.chars().take(48).collect::<String>());
            }
            if offset == 0
                || matched
                || (raw.len() <= 16 && !matches!(n.role.as_str(), "edit" | "doc" | "history"))
            {
                labels.push(raw.chars().take(48).collect());
            }
            if matched {
                break;
            }
        }
        if key == "mistakes" && mistakes.is_none() {
            // Sudoku.com in Edge splits "0/3" into three sibling text nodes: ["0", "/", "3"].
            let tail: Vec<&str> = s.nodes[i + 1..]
                .iter()
                .take(3)
                .map(|n| n.name.trim())
                .collect();
            if let [a, "/", b] = tail.as_slice() {
                if let (Ok(count), Ok(limit)) = (a.parse::<u8>(), b.parse::<u8>()) {
                    if limit > 0 && count <= limit {
                        conflict |= mistakes.replace(count).is_some_and(|old| old != count);
                        labels.push(format!("{count}/{limit}"));
                    }
                }
            }
        }
    }
    if notes != Some(false) || mistakes.is_none() || conflict {
        tracing::warn!(?labels, ?notes, ?mistakes, conflict, "Unverified Sudoku controls");
    }
    ensure!(!conflict, "Conflicting puzzle controls");
    ensure!(
        notes == Some(false) || (!saw_notes && notes.is_none()),
        "Turn off notes and verify the mode"
    );
    let count = mistakes.context("Mistake count unavailable")?;
    Ok(count)
}

impl Puzzle {
    fn read(s: &UiSnapshot) -> Result<(Self, [glide_uia::Rect; 81])> {
        let root = s
            .nodes
            .first()
            .filter(|n| n.role == "doc" && n.id.starts_with("page-"))
            .context("Missing puzzle document")?;
        let url = root.value.as_deref().context("Missing puzzle URL")?;
        ensure!(
            !s.is_excluded_window && !url.contains("chess.com") && !url.contains("lichess.org"),
            "Invalid puzzle page"
        );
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
            let d = match value.context("Unreadable cell")? {
                "blank" | "empty" | "" => 0,
                v => v.parse::<u8>()?,
            };
            ensure!(d <= 9, "Invalid digit");
            digits[i] = d;
            if locked {
                ensure!(d > 0, "Locked blank");
                fixed[i] = d;
            }
            if n.has_focus {
                ensure!(selected.replace(i).is_none(), "Multiple focused cells");
            }
        }
        let mistakes = puzzle_status(s)?;
        if !seen.contains(&true){
            let (d,f,index,boxes)=canvas::read(s)?;
            digits=d;fixed=f;selected=Some(index);rects=boxes;
            seen.fill(true);
        }
        ensure!(
            seen.iter().all(|v| *v),
            "Need 81 accessible cells; no blind clicks"
        );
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
                selected: selected.context("Focus a grid cell")?,
                mistakes,
            },
            rects,
        ))
    }
    fn consistent(&self, other: &Self, expected: &Grid) -> bool {
        self.page == other.page
            && self.fixed == other.fixed
            && self.mistakes == other.mistakes
            && other.digits == *expected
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
pub(crate) async fn run(
    exec: &crate::executor::ToolExecutor,
    hub: &SteeringHub,
    cfg: &AppConfig,
    hwnd: isize,
) -> Result<()> {
    let epoch = hub.cancel_epoch();
    let generation = hub.intent_generation();
    let observe = |reset:bool| async move {
        ensure!(!hub.is_cancelled() && !hub.is_paused() && generation==hub.intent_generation() && epoch==hub.cancel_epoch(),"Interrupted puzzle");
        let s = if reset{exec.uia.reacquire_game().await?}else{exec.uia.game_document().await?};
        ensure!(
            s.window.hwnd == hwnd && !cfg.is_app_excluded(&s.window.process_name, &s.window.title),
            "Puzzle window changed"
        );
        let (puzzle, rects) = Puzzle::read(&s)?;
        Ok::<_, anyhow::Error>((puzzle, s, rects))
    };
    let budget=std::sync::atomic::AtomicU8::new(0);
    let read=||async {
        let first=observe(false).await;
        if first.is_ok()||budget.fetch_add(1,std::sync::atomic::Ordering::Relaxed)>=2{return first}

        tokio::time::sleep(std::time::Duration::from_millis(95)).await;
        observe(true).await
    };
    let (mut current, start, _) = observe(true).await?;
    ensure!(read().await?.0==current,"Unstable initial clues or selection");
    let mut gate = crate::games::GameGate::new(crate::games::Category::StaticPuzzle,&start, hub);
    let t = std::time::Instant::now();
    let solution =
        solve(current.digits).context("Puzzle is inconsistent, ambiguous or over budget")?;
    tracing::info!(
        game_mode = "static_puzzle",
        search_ms = t.elapsed().as_secs_f64() * 1000.,
        "solved"
    );
    let mut batch = 1usize;
    let mut planned = (0..81)
        .filter(|&i| current.digits[i] == 0)
        .map(|i| (i, solution[i]))
        .collect::<std::collections::VecDeque<_>>();
    while !planned.is_empty() {
        for _ in 0..batch {
            let Some((target, digit)) = planned.pop_front() else {
                break;
            };
            loop {
                let (now, page, bounds) = read().await?;
                ensure!(now == current, "Puzzle changed before key");
                let mut expected = current.digits;
                let typing = current.selected == target;
                let (key, next) = if typing {
                    expected[target] = digit;
                    (digit.to_string(), target)
                } else {
                    let (k, n) = direction(current.selected, target);
                    (k.to_string(), n)
                };
                ensure!(
                    !hub.is_cancelled()
                        && !hub.is_paused()
                        && hub.cancel_epoch() == epoch
                        && hub.intent_generation() == generation,
                    "Puzzle interrupted"
                );
                exec.uia
                    .game_target(&page, bounds[current.selected].center(), true)
                    .await?;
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
                let (mut after, _, _) = read().await?;
                if !typing && after == current {
                    // Wait for a late arrow response first. A coordinate is never reused.
                    tokio::time::sleep(std::time::Duration::from_millis(110)).await;
                    let (fresh, view, cells) = read().await?;
                    if fresh == current {
                        ensure!(
                            !cfg.pointer_independent_mode,
                            "Arrow navigation unavailable and pointer control disabled"
                        );
                        let (x, y) = cells[target].center();
                        exec.uia.game_target(&view, (x, y), false).await?;
                        gate.check(&view, hub, "click", serde_json::json!({"x":x,"y":y}))?;
                        glide_cursor::input::ensure_not_confirm_dialog(hwnd)?;
                        glide_cursor::input::window_tap(hwnd, x, y)?;
                        tokio::time::sleep(std::time::Duration::from_millis(65)).await;
                        let (focused, _, _) = read().await?;
                        ensure!(
                            current.consistent(&focused, &expected) && focused.selected == target,
                            "Could not verify new selection"
                        );
                        current = focused;
                        continue;
                    }
                    after = fresh;
                }
                ensure!(
                    current.consistent(&after, &expected),
                    "Unexpected digit, puzzle reset or mistake"
                );
                ensure!(
                    after.selected == next || (typing && after.selected == next + 1),
                    "Unexpected navigation"
                );
                current = after;
                if typing {
                    break;
                }
            }
        }
        batch = match batch {
            1 => 3,
            3 => 5,
            _ => 9,
        };
    }
    Ok(())
}
#[test]
fn recovery() {
    let mut p = Puzzle {
        page: (1, "page-1".into(), "puzzle".into()),
        digits: [0; 81],
        fixed: [0; 81],
        selected: 0,
        mistakes: 0,
    };
    let old = p.clone();
    assert!(p.consistent(&old, &old.digits));
    p.fixed[0] = 2;
    assert!(!p.consistent(&old, &old.digits));
    p = old.clone();
    p.mistakes += 1;
    assert!(!p.consistent(&old, &old.digits));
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
    tracing::info!(bytes_captured=frame.bgra.len(),"Accessible clue crop");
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
    assert_eq!(p.selected, 1);
    s.nodes[1].name = "Notes on".into();
    assert!(Puzzle::read(&s).is_err());
    s.nodes[1].name = "Notes off".into();
    s.nodes[4].has_focus = false;
    assert!(Puzzle::read(&s).is_err());
}

#[test]
fn split_status_reaches_canvas_without_bypassing_focus() {
    use glide_uia::UiNode;
    let mut s = UiSnapshot::default();
    s.nodes.push(UiNode {
        role: "doc".into(),
        id: "page-1".into(),
        value: Some("native://1".into()),
        ..Default::default()
    });
    for label in ["Notes", "OFF", "Mistakes", "0/3"] {
        s.nodes.push(UiNode {
            name: label.into(),
            ..Default::default()
        });
    }
    assert_eq!(puzzle_status(&s).unwrap(), 0);
    // The first guard inside canvas::read requires a focused board.
    assert_eq!(
        Puzzle::read(&s).err().unwrap().to_string(),
        "Focus the Sudoku canvas"
    );
    s.nodes[2].name = "ON".into();
    assert!(
        Puzzle::read(&s)
            .err()
            .unwrap()
            .to_string()
            .contains("Turn off notes")
    );
    s.nodes[2].name.clear();
    s.nodes[2].state = Some("aria-pressed=false".into());
    s.nodes[4].name.clear();
    s.nodes[4].value = Some("2 / 3".into());
    assert_eq!(puzzle_status(&s).unwrap(), 2);
    s.nodes[2].state = Some("aria-pressed=true".into());
    assert!(puzzle_status(&s).is_err());
    s.nodes[2].state = None;
    assert!(puzzle_status(&s).is_err());
    s.nodes[1].state = Some("unchecked".into());
    s.nodes[4].value = None;
    assert!(puzzle_status(&s).is_err());
    s.nodes[4].name = "1/3".into();
    s.nodes.swap(3, 4);
    assert_eq!(puzzle_status(&s).unwrap(), 1);
    s.nodes[1].state = None;
    s.nodes[2].name = "Other option".into();
    s.nodes[2].state = Some("unchecked".into());
    assert!(puzzle_status(&s).is_err());

    // Real Edge Sudoku.com omits any "Notes" node and splits "0/3" into ["0", "/", "3"].
    let mut edge = UiSnapshot::default();
    edge.window.hwnd = 7;
    edge.nodes.push(UiNode { role: "doc".into(), id: "page-1".into(), value: Some("https://sudoku.com".into()), ..Default::default() });
    for text in ["Mistakes", "0", "/", "3"] {
        edge.nodes.push(UiNode { role: "text".into(), name: text.into(), ..Default::default() });
    }
    assert_eq!(puzzle_status(&edge).unwrap(), 0);
}
