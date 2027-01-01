//! Read the computer board from BUA Dive's accessibility snapshot.
use crate::harness::{
    chess_board_rect, is_chess_game_over, is_chess_move_number, is_chess_san_move,
};
use anyhow::{Result, ensure};
use cozy_chess::{
    Board, Color, GameStatus, Move,
    util::{display_san_move, display_uci_move, parse_san_move},
};
use glide_uia::{Rect, UiSnapshot};
use std::time::{Duration, Instant};

pub(crate) fn requested(goal: &str) -> bool {
    let g = goal.to_ascii_lowercase();
    let words = g.split(|c: char| !c.is_alphanumeric()).collect::<Vec<_>>();
    let has = |w: &str| words.contains(&w);
    // Navigation verbs ("go to play bot", "click play computer", "open chess.com")
    // are UI navigation, not a request to start playing moves.
    let nav_verb = [
        "open", "go", "click", "select", "choose", "launch", "navigate", "visit",
    ]
    .iter()
    .any(|w| has(w));
    if nav_verb && !has("checkmate") {
        return false;
    }
    (has("checkmate")
        || (has("play") && has("chess"))
        || ((has("beat") || has("win") || has("play")) && (has("bot") || has("computer"))))
        && ![
            "not", "don", "dont", "stop", "avoid", "explain", "show", "how", "if", "suggest",
            "hint", "analyze", "analyse", "resign", "rematch", "instead", "only", "before",
            "after", "without", "then",
        ]
        .iter()
        .any(|w| has(w))
}

use crate::search::{Ponder, Search, draw as drawn};
use anyhow::Context;
use glide_core::SteeringHub;
use std::sync::Arc;
#[derive(Debug, PartialEq)]
struct Binding {
    hwnd: isize,
    doc: String,
    route: String,
    id: String,
    opponent: String,
}

fn binding(s: &UiSnapshot) -> Result<Binding> {
    ensure!(
        s.window.hwnd != 0 && !s.is_excluded_window,
        "Private or missing foreground"
    );
    // game_document is the sole source of page-* IDs. Ordinary flat snapshots are never authoritative.
    let d = s
        .nodes
        .first()
        .filter(|n| n.role == "doc" && n.id.starts_with("page-"))
        .context("Missing trusted root")?;
    ensure!(
        !s.nodes[1..].iter().any(|n| n.role == "doc"),
        "Unscoped documents"
    );
    let url = d
        .value
        .as_deref()
        .context("No browser URL")?
        .split(['?', '#'])
        .next()
        .unwrap();
    let route = url
        .strip_prefix("https://www.chess.com/")
        .or_else(|| url.strip_prefix("https://chess.com/"))
        .context("Untrusted chess origin")?;
    let path = route.strip_suffix('/').unwrap_or(route);
    let bot_slug = if path == "play/computer" {
        Some("play-computer")
    } else if let Some(slug) = path.strip_prefix("play/computer/") {
        if !slug.is_empty()
            && !slug.contains('/')
            && slug
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            Some(slug)
        } else {
            None
        }
    } else {
        None
    };
    let is_play_computer = bot_slug.is_some();
    let id = if let Some(fallback_id) = bot_slug {
        // Real Edge `/play/computer` and `/play/computer/<bot-slug>` sessions often omit
        // a `game-id-*` automation id. Fall back to a stable route-scoped id while keeping
        // `/game/live`, `/game/daily`, `/play/online`, and Lichess strictly blocked.
        s.nodes
            .iter()
            .find_map(|n| n.automation_id.strip_prefix("game-id-"))
            .unwrap_or(fallback_id)
    } else {
        path.strip_prefix("game/computer/")
            .context("Human or unknown chess route")?
    };
    ensure!(
        is_play_computer || (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())),
        "Invalid computer game ID"
    );
    ensure!(
        s.nodes
            .iter()
            .filter_map(|n| n.automation_id.strip_prefix("game-id-"))
            .all(|v| is_play_computer || v == id),
        "Conflicting game identifiers"
    );
    let board = chess_board_rect(s).context("No board geometry")?;
    ensure!(
        !s.nodes.iter().any(|n| n.role == "img"
            && n.rect.width() >= 260
            && n.rect.height() >= 260
            && (n.rect.width() - n.rect.height()).abs() <= 24
            && n.rect != board),
        "Ambiguous board geometry"
    );
    let mut explicit_bots = s.nodes.iter().filter(|n| {
        let name = n.name.to_ascii_lowercase();
        let explicit = name
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| matches!(w, "bot" | "computer"));
        matches!(n.role.as_str(), "img" | "text")
            && explicit
            && n.rect.bottom <= board.top + 4
            && n.rect.bottom >= board.top - 100
            && n.rect.left >= board.left - 8
            && n.rect.left < board.right
            && (name.starts_with("avatar")
                || name.starts_with("opponent")
                || n.automation_id.contains("player-top"))
    });
    let opponent = if let Some(n) = explicit_bots.next() {
        let name = n.name.clone();
        ensure!(explicit_bots.all(|m| m.name == name), "Conflicting opponents");
        name
    } else if is_play_computer {
        // On `/play/computer` and `/play/computer/<bot-slug>`, Chess.com bots use character names
        // (e.g. "Fhork", "Grook", "Martin", "Dark-Square-Knight-BOT") without always literally
        // containing "bot"/"computer" in the avatar label.
        bot_slug.unwrap_or("computer").to_string()
    } else {
        anyhow::bail!("No independent computer opponent badge");
    };
    Ok(Binding {
        hwnd: s.window.hwnd,
        doc: d.id.clone(),
        route: url.into(),
        id: id.into(),
        opponent,
    })
}
#[allow(dead_code)]
fn computer(s: &UiSnapshot) -> bool {
    binding(s).is_ok()
}
fn coord_matches(s: &UiSnapshot, r: Rect, color: Color) -> bool {
    let (file, rank) = if color == Color::White {
        ("a", "1")
    } else {
        ("h", "8")
    };
    let pad = 32;
    let padded = Rect {
        left: r.left - pad,
        top: r.top - pad,
        right: r.right + pad,
        bottom: r.bottom + pad,
    };
    s.nodes.iter().any(|n| {
        if n.role != "text" || !padded.contains_point(n.rect.center().0, n.rect.center().1) {
            return false;
        }
        let name = n.name.trim().to_ascii_lowercase();
        (name == file
            && n.rect.left < r.left + r.width() / 8 + pad
            && n.rect.bottom > r.bottom - r.height() / 8 - pad)
            || (name == rank
                && n.rect.bottom > r.bottom - r.height() / 8 - pad
                && (n.rect.left < r.left + r.width() / 8 + pad
                    || n.rect.right > r.right - r.width() / 8 - pad))
    })
}
fn verified_side(s: &UiSnapshot, r: Rect) -> Result<Color> {
    let color = if let Some(link_color) = side(s) {
        let opposite = !link_color;
        if coord_matches(s, r, opposite) && !coord_matches(s, r, link_color) {
            anyhow::bail!("Board coordinates do not confirm orientation");
        }
        link_color
    } else {
        // Edge `/game/computer/...` may omit the Explorer color link.
        // Require unambiguous corner coordinates (never accept both or neither).
        let white = coord_matches(s, r, Color::White);
        let black = coord_matches(s, r, Color::Black);
        match (white, black) {
            (true, false) => Color::White,
            (false, true) => Color::Black,
            _ => anyhow::bail!("No unambiguous player orientation"),
        }
    };
    ensure!(
        s.nodes.iter().any(|n| n.role == "img"
            && n.name.starts_with("Avatar")
            && n.rect.top >= r.bottom - 4
            && n.rect.top < r.bottom + 100
            && n.rect.left >= r.left - 8
            && n.rect.left < r.right),
        "Missing local player below board"
    );
    Ok(color)
}
fn side(s: &UiSnapshot) -> Option<Color> {
    // Dia exposes player orientation via the Explorer link even with the board drawn on canvas.
    let url = s
        .nodes
        .iter()
        .find(|n| n.role == "link" && n.name == "Explorer")?
        .value
        .as_deref()?;
    let query = url.strip_prefix("https://www.chess.com/analysis/explorer?")?;
    match query.split('&').find_map(|p| p.strip_prefix("color="))? {
        "white" => Some(Color::White),
        "black" => Some(Color::Black),
        _ => None,
    }
}

fn active(s: &UiSnapshot) -> bool {
    let Ok(b) = binding(s) else {
        return false;
    };
    if is_chess_game_over(s)
        || s.nodes
            .iter()
            .any(|n| n.role == "btn" && n.name.eq_ignore_ascii_case("Cancel"))
    {
        return false;
    }
    let has_resign = s.nodes.iter().any(|n| {
        n.role == "btn" && n.is_enabled && n.name.to_ascii_lowercase().contains("resign")
    });
    if has_resign {
        return true;
    }
    // On Chess.com `/play/computer` and `/play/computer/<bot-slug>` in Edge,
    // the Resign button may be icon-only or labelled differently in UIA.
    // Allow if the game is clearly not on the pre-game "Play" screen.
    if b.route.contains("/play/computer") {
        let on_start_screen = s.nodes.iter().any(|n| {
            n.role == "btn" && n.is_enabled && n.name.eq_ignore_ascii_case("Play")
        });
        return !on_start_screen;
    }
    false
}

/// Preserve a previously verified prefix only when visible rows still overlap it.
fn parse_history<'a>(
    names: impl Iterator<Item = &'a str>,
    previous: &[String],
) -> Option<Vec<String>> {
    let mut entries = Vec::new();
    let mut expecting = None;
    let mut initial = false;
    for name in names.map(str::trim) {
        if name == "Starting Position" {
            initial = true;
        }
        if is_chess_move_number(name) {
            let ply = (name
                .trim_end_matches('.')
                .parse::<usize>()
                .ok()?
                .checked_sub(1)?)
                * 2;
            if entries.is_empty() {
                if ply > 0 && ply >= previous.len() {
                    return None;
                }
                entries.extend_from_slice(&previous[..ply]);
            }
            if entries.len() != ply || expecting.is_some() {
                return None;
            }
            expecting = Some(2);
        } else if let Some(left) = expecting {
            if !is_chess_san_move(name) {
                return None;
            }
            entries.push(name.trim_end_matches(['!', '?']).to_owned());
            expecting = if left == 1 { None } else { Some(1) };
        }
    }
    if expecting == Some(2) || (entries.is_empty() && !initial) || !entries.starts_with(previous) {
        return None;
    }
    Some(entries)
}
fn replay<'a>(
    names: impl Iterator<Item = &'a str>,
    previous: &[String],
) -> Option<(Board, Vec<String>, Vec<u64>)> {
    let entries = parse_history(names, previous)?;
    let mut board = Board::default();
    let mut hashes = vec![board.hash()];
    for san in &entries {
        let mv = parse_san_move(&board, &san.replace('0', "O")).ok()?;
        if !board.is_legal(mv) {
            return None;
        }
        board.play_unchecked(mv);
        hashes.push(board.hash());
    }
    Some((board, entries, hashes))
}

pub(crate) struct Game {
    hwnd: isize,
    observations: std::sync::atomic::AtomicUsize,
    binding: Binding,
    gate: GameGate,
    cfg: glide_core::AppConfig,
    table: Arc<parking_lot::Mutex<Search>>,
    predicted: Option<Move>,
    signal: Option<glide_uia::UiaChangeSignal>,
    hub: SteeringHub,
    epoch: u64,
    generation: u64,
    color: Color,
    pub moves: Vec<String>,
    board: Board,
    history: Vec<u64>,
    rect: Rect,
}

fn position(s: &UiSnapshot, previous: &[String]) -> Option<(Board, Vec<String>, Vec<u64>)> {
    replay(
        s.nodes
            .iter()
            .filter(|n| n.role == "text")
            .map(|n| n.name.as_str()),
        previous,
    )
}

impl Drop for Game {
    fn drop(&mut self) {
        // Counts cover the local game only, excluding initial harness preparation.
        tracing::info!(
            game_mode = "computer_chess",
            uia_dumps = self.observations.load(std::sync::atomic::Ordering::Relaxed),
            verified_plies = self.moves.len(),
            "local game closed"
        );
    }
}
impl Game {
    pub async fn start(
        s: &UiSnapshot,
        uia: &glide_uia::UiaEngine,
        hub: &SteeringHub,
        signal: Option<glide_uia::UiaChangeSignal>,
        cfg: &glide_core::AppConfig,
    ) -> Result<Self> {
        let page = uia.game_document().await?;
        ensure!(
            s.window.hwnd == page.window.hwnd && !s.is_excluded_window,
            "Window changed"
        );
        ensure!(
            !cfg.is_app_excluded(&page.window.process_name, &page.window.title),
            "Private window"
        );
        let binding = binding(&page)?;
        if !active(&page) {
        let btns: Vec<&str> = page
            .nodes
            .iter()
            .filter(|n| n.role == "btn" && !n.name.is_empty())
            .map(|n| n.name.as_str())
            .take(20)
            .collect();
        tracing::info!(route = %binding.route, buttons = ?btns, "active() rejected computer game");
        anyhow::bail!("Computer game not active");
    }
        let rect = chess_board_rect(&page).context("Board not found")?;
        let color = verified_side(&page, rect)?;
        let complete = position(&page, &[]).or_else(|| {
            let full = replay(
                page.nodes
                    .iter()
                    .filter(|n| matches!(n.role.as_str(), "history" | "text"))
                    .map(|n| n.name.as_str()),
                &[],
            )?;
            position(&page, &full.1)
        });
        let (board, moves, history) = complete.context("Incomplete or illegal move list")?;
        Ok(Self {
            observations: std::sync::atomic::AtomicUsize::new(1),
            gate: GameGate::new(&page, hub),
            cfg: cfg.clone(),
            hwnd: binding.hwnd,
            binding,
            rect,
            color,
            board,
            moves,
            history,
            table: Arc::new(parking_lot::Mutex::new(Search::new())),
            predicted: None,
            hub: hub.clone(),
            epoch: hub.cancel_epoch(),
            generation: hub.intent_generation(),
            signal,
        })
    }
    fn guard(&self) -> Result<()> {
        ensure!(
            !self.hub.is_cancelled()
                && !self.hub.is_paused()
                && self.hub.cancel_epoch() == self.epoch
                && self.hub.intent_generation() == self.generation,
            "Game interrupted"
        );
        Ok(())
    }
    pub fn next(&mut self) -> Option<Move> {
        if self.board.side_to_move() != self.color || drawn(&self.board, &self.history) {
            return None;
        }
        if let Some(m) = self.predicted.take().filter(|m| self.board.is_legal(*m)) {
            return Some(m);
        }
        let mut search = self.table.lock();
        let mv = search.pick(
            &self.board,
            &self.history,
            Duration::from_millis(65),
            self.hub.cancel_handle(),
        );
        tracing::info!(depth=search.depth,tt_hit_rate=search.rate(),mate_distance=?search.mate,"computer search");
        mv
    }
    pub fn label(&self, m: Move) -> String {
        display_san_move(&self.board, m).to_string()
    }
    async fn read(&mut self, uia: &glide_uia::UiaEngine) -> Result<UiSnapshot> {
        self.guard()?;
        self.observations
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let t = Instant::now();
        let mut s = uia.game_document().await?;
        ensure!(
            !self
                .cfg
                .is_app_excluded(&s.window.process_name, &s.window.title)
                && binding(&s)? == self.binding,
            "Computer game changed"
        );
        if chess_board_rect(&s) != Some(self.rect) {
            let r = chess_board_rect(&s).context("Board disappeared")?;
            tokio::time::sleep(Duration::from_millis(90)).await;
            self.guard()?;
            self.observations
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let refreshed = uia.game_document().await?;
            ensure!(
                binding(&refreshed)? == self.binding
                    && !self
                        .cfg
                        .is_app_excluded(&refreshed.window.process_name, &refreshed.window.title)
                    && chess_board_rect(&refreshed) == Some(r)
                    && verified_side(&refreshed, r)? == self.color
                    && self.update(&refreshed).is_some(),
                "Could not reacquire board"
            );
            self.rect = r;
            s = refreshed;
            tracing::info!(layout_recoveries = 1, "board reacquired");
        }
        self.guard()?;
        tracing::info!(
            board_read_ms = t.elapsed().as_millis() as u64,
            "game observation"
        );
        Ok(s)
    }
    fn update(&self, s: &UiSnapshot) -> Option<(Board, Vec<String>, Vec<u64>)> {
        let t = Instant::now();
        let moves = parse_history(
            s.nodes
                .iter()
                .filter(|n| n.role == "text")
                .map(|n| n.name.as_str()),
            &self.moves,
        )?;
        let mut b = self.board.clone();
        let mut h = self.history.clone();
        for san in &moves[self.moves.len()..] {
            let m = parse_san_move(&b, &san.replace('0', "O")).ok()?;
            if !b.is_legal(m) {
                return None;
            }
            b.play_unchecked(m);
            h.push(b.hash());
        }
        tracing::info!(
            state_update_ms = t.elapsed().as_millis() as u64,
            "legal suffix"
        );
        Some((b, moves, h))
    }
    async fn tap(
        &mut self,
        uia: &glide_uia::UiaEngine,
        x: i32,
        y: i32,
        promotion: Option<&str>,
    ) -> Result<()> {
        let old_rect = self.rect;
        let s = self.read(uia).await?;
        ensure!(
            old_rect == self.rect,
            "Layout shifted during input. Selection uncertain; no tap replayed."
        );
        ensure!(
            active(&s) && verified_side(&s, self.rect)? == self.color,
            "Board state changed"
        );
        ensure!(
            self.update(&s).is_some_and(|(_, m, _)| m == self.moves),
            "Position changed before input"
        );
        if let Some(piece) = promotion {
            ensure!(
                picker(&s, piece, self.rect) == Some((x, y)),
                "Promotion selection changed"
            )
        }
        uia.game_target(&s, (x, y), false).await?;
        self.guard()?;
        self.gate
            .check(&s, &self.hub, "click", serde_json::json!({"x":x,"y":y}))?;
        glide_cursor::input::ensure_not_confirm_dialog(self.hwnd)?;
        let t = Instant::now();
        glide_cursor::input::window_tap(self.hwnd, x, y)?;
        tracing::info!(
            input_dispatch_ms = t.elapsed().as_millis() as u64,
            "board input"
        );
        Ok(())
    }
    pub async fn play(
        &mut self,
        mv: Option<Move>,
        uia: &glide_uia::UiaEngine,
        cursor: Option<&glide_cursor::CursorAnimator>,
    ) -> Result<(UiSnapshot, Option<bool>)> {
        let mut expected = self.board.clone();
        let mut path = self.history.clone();
        ensure!(
            !drawn(&self.board, &self.history),
            "Draw by repetition or move counter"
        );
        let mut events = self.signal.as_ref().map(|s| s.subscribe());
        let mut promotion = None;
        ensure!(
            mv.is_some() || self.board.side_to_move() != self.color,
            "No legal local response"
        );
        if let Some(m) = mv {
            ensure!(
                self.board.is_legal(m) && self.board.side_to_move() == self.color,
                "Illegal reply"
            );
            let uci = display_uci_move(&self.board, m).to_string();
            promotion = promotion_name(&uci);
            for pair in uci.as_bytes()[..4].chunks_exact(2) {
                let (mut f, mut r) = ((pair[0] - b'a') as i32, (b'8' - pair[1]) as i32);
                if self.color == Color::Black {
                    f = 7 - f;
                    r = 7 - r
                }
                let x = self.rect.left + (2 * f + 1) * self.rect.width() / 16;
                let y = self.rect.top + (2 * r + 1) * self.rect.height() / 16;
                self.guard()?;
                if let Some(c) = cursor {
                    ensure!(
                        c.glide_to(x, y, 55, self.label(m), true),
                        "Cancelled by user"
                    )
                }
                self.tap(uia, x, y, None).await?;
                tokio::time::sleep(Duration::from_millis(12)).await;
            }
            expected.play_unchecked(m);
            path.push(expected.hash());
        }
        let required = path.len() - 1;
        let started = Instant::now();
        let ponder = Ponder::start(self.table.clone(), expected.clone(), path);
        let mut delay = 65;
        let mut changed_at = Instant::now();
        let mut prior = None;
        let mut observed_own = None;
        loop {
            self.guard()?;
            ensure!(
                started.elapsed() < Duration::from_secs(8),
                "No verified reply; no replay"
            );
            let verify = Instant::now();
            let s = self.read(uia).await?;
            if let Some((b, moves, h)) = self.update(&s) {
                if moves.len() >= required {
                    ensure!(
                        h[required] == expected.hash(),
                        "Unexpected move or promotion"
                    );
                    let status = b.status();
                    if observed_own.is_none() {
                        observed_own = Some(Instant::now());
                    }
                    tracing::info!(
                        verify_ms = verify.elapsed().as_millis() as u64,
                        "move verified"
                    );
                    if status != GameStatus::Ongoing || is_chess_game_over(&s) {
                        self.moves = moves;
                        return Ok((
                            s,
                            Some(status == GameStatus::Won && b.side_to_move() != self.color),
                        ));
                    }
                    if moves.len() == required + 1 && b.side_to_move() == self.color {
                        ensure!(
                            active(&s) && verified_side(&s, self.rect)? == self.color,
                            "Unverified opponent reply"
                        );
                        self.predicted = ponder.finish(&b, &h);
                        tracing::info!(
                            ponder_hits = self.predicted.is_some() as u8,
                            opponent_wait_ms = observed_own.unwrap().elapsed().as_millis() as u64,
                            "observed reply"
                        );
                        self.board = b;
                        self.history = h;
                        self.moves = moves;
                        return Ok((s, None));
                    }
                } else if let Some(piece) = promotion
                    && let Some((x, y)) = picker(&s, piece, self.rect)
                {
                    self.tap(uia, x, y, Some(piece)).await?;
                    promotion = None;
                }
            }
            ensure!(
                started.elapsed() < Duration::from_secs(8),
                "Reply not verified; move will not be repeated"
            );
            // UIA wakes are hints. Ads and unrelated controls must not trigger
            // expensive tree reads while the board is unchanged.
            let r = self.rect;
            loop {
                self.guard()?;
                let timeout = Duration::from_millis(delay);
                if let Some(rx) = events.as_mut() {
                    let _ = tokio::time::timeout(timeout, rx.changed()).await;
                    tokio::time::sleep(Duration::from_millis(65)).await;
                } else {
                    tokio::time::sleep(timeout).await
                }
                delay = (delay * 2).min(360);
                if uia.game_row_changed().await.unwrap_or(true) {
                    break;
                }
                let fg = uia.foreground_window_info().await?;
                ensure!(
                    fg.hwnd == self.hwnd && !self.cfg.is_app_excluded(&fg.process_name, &fg.title),
                    "Foreground changed"
                );
                if changed_at.elapsed() >= Duration::from_millis(750) || promotion.is_some() {
                    break;
                }
                let Ok(frame) = glide_cursor::capture_cv_region(
                    Some(self.hwnd),
                    Some((r.left, r.top, r.width(), r.height())),
                ) else {
                    break;
                };
                let changed = prior
                    .replace(frame)
                    .is_none_or(|old| old.diff(prior.as_ref().unwrap()).is_visual_change());
                if changed {
                    break;
                }
            }
            changed_at = Instant::now();
        }
    }
}
fn promotion_name(uci: &str) -> Option<&'static str> {
    match uci.as_bytes().get(4)? {
        b'q' => Some("queen"),
        b'r' => Some("rook"),
        b'b' => Some("bishop"),
        b'n' => Some("knight"),
        _ => None,
    }
}
fn picker(s: &UiSnapshot, piece: &str, r: Rect) -> Option<(i32, i32)> {
    let mut matches = s.nodes.iter().filter(|n| {
        n.is_enabled
            && n.role == "btn"
            && n.name.eq_ignore_ascii_case(&format!("Promote to {piece}"))
            && r.contains_point(n.rect.center().0, n.rect.center().1)
    });
    let p = matches.next()?.rect.center();
    matches.next().is_none().then_some(p)
}
#[test]
fn promotion_choices() {
    for (m, p) in [
        ("e7e8q", "queen"),
        ("a2a1n", "knight"),
        ("e7e8r", "rook"),
        ("a7a8b", "bishop"),
    ] {
        assert_eq!(promotion_name(m), Some(p))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dia_rehearsal_replays_and_continues_after_scrolling() {
        let (b,moves,hashes)=replay("1. e4 e6 2. d4 g6 3. Bc4 b6 4. Nf3 Bc5 5. dxc5 a5 6. Qd4 Nf6 7. Bg5 Rg8 8. Bxf6 b5 9. Bxd8 Kxd8 10. Qf6+ Ke8 11. Qxf7+ Kxf7 12. Bxb5 Ke8".split_whitespace(),&[]).unwrap();
        assert_eq!(moves.len(), 24);
        let mv = crate::search::choose(&b, &hashes, Duration::from_millis(65)).unwrap();
        assert!(b.is_legal(mv));
        assert!(replay("12. Bxb5 Ke8".split_whitespace(), &moves).is_some());
        assert!(replay("12. Bxb5 Ke8".split_whitespace(), &[]).is_none());
        assert!(replay("1. e4 e6 3. d4".split_whitespace(), &[]).is_none());
        assert!(replay("1. e5".split_whitespace(), &[]).is_none());
        assert!(replay("1. d4".split_whitespace(), &moves).is_none());
    }
    #[cfg(not(windows))]
    fn match_app_dpi() {}
    #[cfg(windows)]
    fn match_app_dpi() {
        use windows::Win32::UI::HiDpi::*;
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
    }

    #[tokio::test]
    #[ignore = "Requires a foreground Chess.com computer game. Captures only the board."]
    async fn inspect_computer_board() -> Result<()> {
        match_app_dpi();
        let uia = glide_uia::UiaEngine::start()?;
        let s = uia.snapshot_foreground(240).await?;
        let game = Game::start(
            &s,
            &uia,
            &SteeringHub::default(),
            None,
            &glide_core::AppConfig::default(),
        )
        .await?;
        let r = game.rect;
        let shot = glide_cursor::capture_screenshot(
            glide_cursor::ScreenResolution::P480,
            glide_cursor::ScreenshotScope::Region {
                left: r.left,
                top: r.top,
                width: r.width(),
                height: r.height(),
            },
            &[],
        )?;
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bot-board.b64");
        std::fs::write(path, shot.base64_data)?;
        println!("{} | {:?} | {:?}", game.board, r, game.color);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "Plays one actual move on the foreground Chess.com computer board"]
    async fn live_bot_reply() -> Result<()> {
        match_app_dpi();
        let uia = glide_uia::UiaEngine::start()?;
        let s = uia.snapshot_foreground(240).await?;
        let mut game = Game::start(
            &s,
            &uia,
            &SteeringHub::default(),
            None,
            &glide_core::AppConfig::default(),
        )
        .await?;
        let mv = game.next();
        let start = Instant::now();
        println!("{} | {:?} | {:?}", game.board, game.rect, mv);
        let before = glide_cursor::cursor_pos();
        let result = game.play(mv, &uia, None).await;
        let after = glide_cursor::cursor_pos();
        println!(
            "Mouse unchanged: {} {:?} {:?}",
            before == after,
            before,
            after
        );
        let (_, end) = result?;
        assert_eq!(before, after, "Mouse position changed during the test");
        println!(
            "Observed {:?} in {:?}; outcome {:?}",
            game.moves,
            start.elapsed(),
            end
        );
        Ok(())
    }

    #[test]
    fn require_game_instruction() {
        assert!(requested("Checkmate him as fast as you can!"));
        for s in [
            "How can I checkmate?",
            "don't checkmate",
            "open chess",
            "resign and rematch then checkmate",
            "estimate the winner",
        ] {
            assert!(!requested(s));
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum PageKind {
    None,
    Lobby,
    VerifiedBot,
    HumanOrUnknown,
}

/// True when the active foreground document URL is explicitly a Chess.com computer/bot page
/// (`/play/computer`, `/play/computer/<bot-slug>`, or `/game/computer/<digits>`).
/// Strictly false for `/game/live`, `/game/daily`, `/play/online`, and Lichess.
pub(crate) fn is_computer_route(s: Option<&UiSnapshot>) -> bool {
    let Some(s) = s else {
        return false;
    };
    s.nodes.iter().any(|n| {
        if n.role != "doc" {
            return false;
        }
        let Some(url) = n.value.as_deref() else {
            return false;
        };
        let clean = url
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim_end_matches('/');
        let Some(path) = clean
            .strip_prefix("https://www.chess.com/")
            .or_else(|| clean.strip_prefix("https://chess.com/"))
        else {
            return false;
        };
        if path == "play/computer" {
            return true;
        }
        if let Some(slug) = path.strip_prefix("play/computer/") {
            return !slug.is_empty()
                && !slug.contains('/')
                && slug
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        }
        if let Some(id) = path.strip_prefix("game/computer/") {
            return !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit());
        }
        false
    })
}

/// True only when the active foreground document URL is a live human/online chess game
/// (`/game/live`, `/game/daily`, `/play/online`, or any `lichess.org` page).
pub(crate) fn is_live_human_chess_page(s: Option<&UiSnapshot>) -> bool {
    let Some(s) = s else {
        return false;
    };
    s.nodes.iter().any(|n| {
        if n.role != "doc" {
            return false;
        }
        let Some(url) = n.value.as_deref() else {
            return false;
        };
        let u = url
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim_end_matches('/')
            .to_ascii_lowercase();
        u.contains("lichess.org")
            || u.contains("/game/live")
            || u.contains("/game/daily")
            || u.contains("/play/online")
            || u.ends_with("/live")
    })
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Route {
    Board,
    Puzzle,
    Deny,
    Ignore,
    Desktop,
}

/// Classify the active foreground document FIRST using trusted URL + board state.
/// Never treat a background chess tab or `/play/online` as a safe lobby page.
pub(crate) fn classify_page(s: Option<&UiSnapshot>) -> PageKind {
    let Some(s) = s else {
        return PageKind::None;
    };
    let title_chess = {
        let t = s.window.title.to_ascii_lowercase();
        t.contains("chess.com") || t.contains("lichess") || t.contains("chess")
    };
    let doc_urls: Vec<String> = s
        .nodes
        .iter()
        .filter(|n| n.role == "doc")
        .filter_map(|n| n.value.as_deref())
        .map(|u| {
            u.split(['?', '#'])
                .next()
                .unwrap_or("")
                .trim_end_matches('/')
                .to_ascii_lowercase()
        })
        .filter(|u| !u.is_empty())
        .collect();

    let has_chess_doc = doc_urls
        .iter()
        .any(|u| u.contains("chess.com") || u.contains("lichess.org"));
    if !has_chess_doc {
        if title_chess && doc_urls.is_empty() && chess_board_rect(s).is_some() {
            return PageKind::HumanOrUnknown;
        }
        return PageKind::None;
    }

    if binding(s).is_ok() {
        return PageKind::VerifiedBot;
    }

    // Any live/human/daily/online game URL or Lichess is always HumanOrUnknown.
    let human_url = doc_urls.iter().any(|u| {
        u.contains("lichess.org")
            || u.contains("/game/live")
            || u.contains("/game/daily")
            || u.contains("/live")
            || u.contains("/play/online")
            || u.contains("/game/")
    });
    if human_url || chess_board_rect(s).is_some() {
        return PageKind::HumanOrUnknown;
    }

    // Explicit lobby/setup URLs with NO active board.
    let lobby_url = doc_urls.iter().any(|u| {
        matches!(
            u.as_str(),
            "https://www.chess.com"
                | "https://chess.com"
                | "https://www.chess.com/home"
                | "https://chess.com/home"
                | "https://www.chess.com/play"
                | "https://chess.com/play"
                | "https://www.chess.com/play/computer"
                | "https://chess.com/play/computer"
                | "https://www.chess.com/puzzles"
                | "https://chess.com/puzzles"
        )
    });
    if lobby_url {
        PageKind::Lobby
    } else {
        PageKind::HumanOrUnknown
    }
}

fn is_chess_advice_or_move(words: &[&str], g: &str) -> bool {
    let has = |w: &str| words.contains(&w);
    let advice_words = [
        "move", "moves", "suggest", "hint", "analyze", "analyse", "checkmate", "mate", "blunder",
        "eval", "evaluate", "engine", "stockfish", "best", "winning", "castle", "promote",
        "capture", "knight", "bishop", "rook", "queen", "king", "pawn", "fork", "pin",
    ]
    .iter()
    .any(|w| has(w));
    let square_click = has("click")
        && words
            .iter()
            .any(|w| w.len() == 2 && matches!(w.as_bytes()[0], b'a'..=b'h') && matches!(w.as_bytes()[1], b'1'..=b'8'));
    let algebraic_to = words.contains(&"to")
        && words
            .iter()
            .any(|w| w.len() == 2 && matches!(w.as_bytes()[0], b'a'..=b'h') && matches!(w.as_bytes()[1], b'1'..=b'8'));
    advice_words
        || square_click
        || algebraic_to
        || g.contains("best move")
        || g.contains("what should i play")
        || g.contains("help me out")
}

fn is_safe_escape_command(words: &[&str]) -> bool {
    let has = |w: &str| words.contains(&w);
    if [
        "play", "move", "moves", "suggest", "hint", "analyze", "analyse", "checkmate", "mate",
        "click", "drag", "castle", "promote", "capture", "take", "blunder", "eval", "evaluate",
        "engine", "stockfish", "best", "winning", "reply", "respond", "answer",
    ]
    .iter()
    .any(|w| has(w))
    {
        return false;
    }
    (has("tab") && (has("close") || has("switch") || has("new") || has("open") || has("next") || has("previous") || has("prev")))
        || has("minimize")
        || has("maximize")
        || has("restore")
        || has("refresh")
        || has("reload")
        || (has("go") && (has("back") || has("forward")))
        || (has("switch") && has("to"))
        || (has("close") && (has("window") || has("edge") || has("chrome") || has("browser")))
}

fn is_site_launch(words: &[&str], g: &str) -> bool {
    let has = |w: &str| words.contains(&w);
    (has("open") || has("launch") || (has("go") && has("to")) || has("visit"))
        && (g.contains("chess.com")
            || g.contains("chess dot")
            || (has("chess") && !has("move") && !has("hint") && !has("play")))
}

pub(crate) fn is_ambiguous_nav_prefix(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() || words.len() > 3 {
        return false;
    }
    matches!(words[0], "open" | "go" | "click" | "select" | "launch" | "navigate")
}

pub(crate) fn route(goal: &str, s: Option<&UiSnapshot>) -> Route {
    let g = goal.to_ascii_lowercase();
    let words = g
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>();
    let page = classify_page(s);

    // 1. Escape browser/window commands ("close this tab", "next tab", "switch to YouTube") always work.
    if is_safe_escape_command(&words) && !words.contains(&"chess") && !words.contains(&"lichess") {
        return Route::Desktop;
    }

    // 2. Site launch ("Open chess.com", "Open chess dot com", "Open chess dot") allowed when NOT on a human/unknown game.
    if page != PageKind::HumanOrUnknown && is_site_launch(&words, &g) {
        return Route::Desktop;
    }

    // 3. Explicit chess game request routes to verified bot board engine (or Deny if unverified).
    if requested(goal) {
        return Route::Board;
    }

    // 4. Page-first classification.
    match page {
        PageKind::VerifiedBot => Route::Board,
        PageKind::HumanOrUnknown => {
            if is_chess_advice_or_move(&words, &g) || words.contains(&"chess") || g.contains("lichess") {
                Route::Deny
            } else {
                // Unrelated/ambient speech on a live/unknown game: silently ignore (0 cloud calls, no error).
                Route::Ignore
            }
        }
        PageKind::Lobby => {
            if is_chess_advice_or_move(&words, &g) {
                Route::Deny
            } else {
                Route::Desktop
            }
        }
        PageKind::None => {
            if words.contains(&"chess") || g.contains("lichess") || words.contains(&"checkmate") {
                if is_chess_advice_or_move(&words, &g)
                    || words.contains(&"play")
                    || words.contains(&"checkmate")
                {
                    return Route::Deny;
                }
            }
            if (words.contains(&"sudoku")
                || s.is_some_and(|s| s.window.title.to_ascii_lowercase().contains("sudoku")))
                && words
                    .iter()
                    .any(|w| matches!(*w, "solve" | "fill" | "play" | "finish"))
            {
                return Route::Puzzle;
            }
            Route::Desktop
        }
    }
}
#[cfg(test)]
mod safety {
    use super::*;
    use glide_uia::UiNode;
    fn page(route: &str) -> UiSnapshot {
        let mut s = UiSnapshot::default();
        s.window.hwnd = 17;
        s.window.title = "Chess.com".into();
        s.nodes = vec![
            UiNode {
                role: "doc".into(),
                id: "page-1".into(),
                value: Some(route.into()),
                ..Default::default()
            },
            UiNode {
                role: "img".into(),
                rect: Rect {
                    left: 200,
                    top: 120,
                    right: 680,
                    bottom: 600,
                },
                ..Default::default()
            },
            UiNode {
                role: "img".into(),
                name: "Avatar computer bot".into(),
                rect: Rect {
                    left: 210,
                    top: 65,
                    right: 245,
                    bottom: 112,
                },
                ..Default::default()
            },
        ];
        s
    }
    #[test]
    fn requires_bot_and_game_id() {
        let mut s = page("https://www.chess.com/play/computer");
        // Real Edge `/play/computer` sessions omit `game-id-*`, so fall back cleanly to "play-computer".
        assert_eq!(binding(&s).unwrap().id, "play-computer");
        s.nodes[0].value = Some("https://www.chess.com/play/computer/Dark-Square-Knight-BOT".into());
        assert_eq!(binding(&s).unwrap().id, "Dark-Square-Knight-BOT");
        s.nodes[0].value = Some("https://www.chess.com/play/computer/Dark-Square-Knight-BOT/extra".into());
        assert!(binding(&s).is_err());
        s.nodes[0].value = Some("https://www.chess.com/play/computer".into());
        s.nodes[1].automation_id = "game-id-42".into();
        let setup = binding(&s).unwrap();
        assert_eq!(setup.id, "42");
        s.nodes[0].value = Some("https://chess.com/game/computer/42?x=1".into());
        let game = binding(&s).unwrap();
        assert_ne!(setup, game);
        s.nodes[0].id = "page-2".into();
        assert_ne!(binding(&s).unwrap(), game);
        s.nodes.pop();
        assert!(binding(&s).is_err());
    }
    #[test]
    fn conflicting_ids_and_boards_stop() {
        let mut s = page("https://chess.com/game/computer/42");
        s.nodes[1].automation_id = "game-id-8".into();
        assert!(binding(&s).is_err());
        s.nodes[1].automation_id.clear();
        let mut other = s.nodes[1].clone();
        other.rect.top += 10;
        s.nodes.push(other);
        assert!(binding(&s).is_err());
    }
    #[test]
    fn unsafe_pages_have_no_dispatch() {
        let mut cloud = 0;
        let mut moves = 0;
        for url in [
            "https://www.chess.com/game/live/12",
            "https://chess.com/game/daily/7",
            "https://chess.com/game/computerized/23",
            "https://chess.com.evil.test/game/computer/1",
            "http://chess.com/game/computer/42",
            "https://chess.com/game/computer/",
            "https://chess.com/game/computer/42/extra",
            "",
        ] {
            let mut s = page(url);
            for _ in 0..2 {
                for goal in ["play chess", "checkmate him", "suggest a move", "click e4"] {
                    match route(goal, Some(&s)) {
                        Route::Board => moves += binding(&s).is_ok() as usize,
                        Route::Desktop => cloud += 1,
                        Route::Deny | Route::Ignore => {}
                        Route::Puzzle => panic!(),
                    }
                }
                s.nodes.push(
                    page("https://www.chess.com/game/computer/42")
                        .nodes
                        .remove(0),
                );
            }
        }
        assert_eq!((moves, cloud), (0, 0));
        assert!(requested("play chess"));
    }

    #[test]
    fn browser_commands_allowed_on_chess_pages_without_allowing_moves() {
        let live = page("https://www.chess.com/game/live/12345");
        for goal in [
            "close this tab",
            "switch to YouTube",
            "minimize Edge",
            "maximize window",
            "go back",
            "refresh",
            "new tab",
        ] {
            assert_eq!(route(goal, Some(&live)), Route::Desktop, "goal={goal}");
        }
        for goal in [
            "close tab and suggest a move",
            "switch to best move",
            "what should I play",
            "analyze this position",
            "click e4",
            "hint",
            "play chess",
        ] {
            assert_ne!(route(goal, Some(&live)), Route::Desktop, "goal={goal}");
        }
        // On Chess.com home/lobby pages (NO active board!), allow navigating to bots!
        let mut home = page("https://www.chess.com/home");
        home.nodes.retain(|n| n.role != "img");
        for goal in [
            "Open chess.com",
            "Open chess dot com",
            "Open chess dot",
            "Click Playbots",
            "Go to playbots",
            "Go to play bot",
            "Click play computer",
            "select a bot",
            "start game",
            "next tab",
            "Just a little bit.",
        ] {
            assert_eq!(route(goal, Some(&home)), Route::Desktop, "home goal={goal}");
        }
        // Live human game: moves/advice denied, unrelated speech silently ignored (NOT Desktop!).
        assert_eq!(route("knight to f3", Some(&live)), Route::Deny);
        assert_eq!(route("click e4", Some(&live)), Route::Deny);
        assert_eq!(route("go to playbots", Some(&live)), Route::Ignore);
        assert_eq!(route("Just a little bit.", Some(&live)), Route::Ignore);
        // `/play/online` with a board is HumanOrUnknown, NOT a safe lobby!
        let online = page("https://www.chess.com/play/online");
        assert_eq!(classify_page(Some(&online)), PageKind::HumanOrUnknown);
        assert_eq!(route("knight to f3", Some(&online)), Route::Deny);
        assert_eq!(route("Click Playbots", Some(&online)), Route::Ignore);
        // Background chess tab with YouTube active must stay PageKind::None!
        let mut yt = UiSnapshot::default();
        yt.window.title = "YouTube - Microsoft Edge".into();
        yt.nodes.push(UiNode {
            role: "doc".into(),
            value: Some("https://www.youtube.com".into()),
            ..Default::default()
        });
        assert_eq!(classify_page(Some(&yt)), PageKind::None);
        assert_eq!(route("Open chess.com", Some(&yt)), Route::Desktop);
        assert_eq!(route("pause the video", Some(&yt)), Route::Desktop);
    }

    #[test]
    fn verified_side_falls_back_to_unambiguous_board_coords() {
        let r = Rect { left: 200, top: 120, right: 680, bottom: 600 };
        let mut s = page("https://www.chess.com/game/computer/42");
        s.nodes.push(UiNode {
            role: "img".into(),
            name: "Avatar me".into(),
            rect: Rect { left: 210, top: 610, right: 245, bottom: 650 },
            ..Default::default()
        });
        // Neither white nor black coordinates -> rejected.
        assert!(verified_side(&s, r).is_err());

        // Add White corner coordinate `a` -> accepted without Explorer link.
        s.nodes.push(UiNode {
            role: "text".into(),
            name: "a".into(),
            rect: Rect { left: 205, top: 580, right: 220, bottom: 595 },
            ..Default::default()
        });
        assert_eq!(verified_side(&s, r).unwrap(), Color::White);

        // Conflicting Explorer link saying black -> rejected!
        s.nodes.push(UiNode {
            role: "link".into(),
            name: "Explorer".into(),
            value: Some("https://www.chess.com/analysis/explorer?color=black".into()),
            ..Default::default()
        });
        assert!(verified_side(&s, r).is_err());
    }
}

use crate::gate::{ActionKey, DispatchCheck, ExecutionGate, GateVerdict, WindowBinding};
pub(crate) struct GameGate {
    gate: ExecutionGate,
    window: WindowBinding,
    epoch: u64,
    generation: u64,
    seq: u64,
}
impl GameGate {
    fn window(s: &UiSnapshot) -> WindowBinding {
        WindowBinding {
            hwnd: s.window.hwnd,
            title: s.window.title.clone(),
            process_name: s.window.process_name.clone(),
        }
    }
    pub fn new(s: &UiSnapshot, hub: &SteeringHub) -> Self {
        Self {
            gate: ExecutionGate::new(),
            window: Self::window(s),
            epoch: hub.cancel_epoch(),
            generation: hub.intent_generation(),
            seq: 0,
        }
    }
    pub fn check(
        &mut self,
        s: &UiSnapshot,
        hub: &SteeringHub,
        tool: &str,
        args: serde_json::Value,
    ) -> Result<()> {
        self.seq += 1;
        self.gate.note_dom_refreshed();
        ensure!(
            !hub.is_cancelled()
                && !hub.is_paused()
                && self
                    .gate
                    .check_intent_generation(self.generation, hub.intent_generation())
                    == GateVerdict::Allow,
            "Interrupted game"
        );
        let verdict = self.gate.check_and_commit(&DispatchCheck {
            key: ActionKey {
                run_id: s.nodes[0].id.clone(),
                plan_revision: 0,
                seq: self.seq,
            },
            action_cancel_generation: self.epoch,
            current_cancel_generation: hub.cancel_epoch(),
            action_dom_generation: self.gate.dom_generation(),
            provider_ready: true,
            tool,
            args: &args,
            bound_window: Some(&self.window),
            current_window: Some(&Self::window(s)),
            consequential_authorized: false,
        });
        ensure!(verdict == GateVerdict::Allow, "Input blocked: {verdict:?}");
        Ok(())
    }
}
