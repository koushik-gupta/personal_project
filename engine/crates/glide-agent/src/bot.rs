//! Local chess using a scoped browser document and legal move replay.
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
        || ((has("play") || has("continue") || has("start")) && has("chess"))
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
    // Bind to the live document, not an opponent badge or a particular game URL.
    // The game ID is optional on Edge. If present it must stay consistent.
    let mut ids = s.nodes.iter().filter_map(|n| n.automation_id.strip_prefix("game-id-"));
    let id = ids.next().unwrap_or_default();
    ensure!(ids.all(|other| other == id), "Conflicting game identifiers");
    let board = chess_board_rect(s).context("No board geometry")?;
    ensure!(
        !s.nodes.iter().any(|n| n.role == "img"
            && n.rect.width() >= 260
            && n.rect.height() >= 260
            && (n.rect.width() - n.rect.height()).abs() <= 24
            && n.rect != board),
        "Ambiguous board geometry"
    );
    Ok(Binding {
        hwnd: s.window.hwnd,
        doc: d.id.clone(),
        route: url.into(),
        id: id.into(),
    })
}
// Local occupancy is only evidence for an opening or a unique, legal
// continuation of a known board. It cannot reconstruct an arbitrary FEN.
struct Grid {
    occupied: u64,
    side: Option<Color>,
}

fn read_grid(page: &UiSnapshot, r: Rect) -> Option<Grid> {
    use glide_cursor::{capture_raw_bgra_frame, ScreenResolution, ScreenshotScope};
    if page.is_excluded_window || glide_cursor::foreground_window_rect()?.0 != page.window.hwnd {
        return None;
    }
    let f = capture_raw_bgra_frame(ScreenResolution::P480, ScreenshotScope::Region {
        left:r.left, top:r.top, width:r.width(), height:r.height(),
    }).ok()?;
    if (f.orig_left,f.orig_top,f.orig_width,f.orig_height)!=(r.left,r.top,r.width(),r.height()) {
        return None;
    }
    tracing::info!(bytes_captured=f.bgra.len(),"local chess crop");
    classify_grid(&f.bgra, f.width as usize, f.height as usize)
}

fn classify_grid(pixels: &[u8], w: usize, h: usize) -> Option<Grid> {
    if w < 240 || h < 240 || pixels.len()!=w*h*4 {return None}
    let mut occupied = 0u64;
    let mut ink = [0i32;8];
    for cell in 0..64 {
        let (row,col)=(cell/8,cell%8);
        let mut samples = [0i32; 256];
        let mut outer_min=255;
        let mut outer_max=0;
        for (i,v) in samples.iter_mut().enumerate() {
            let x=(col*24+4+i%16)*w/192;
            let y=(row*24+4+i/16)*h/192;
            let at=4*(y*w+x);
            *v=(pixels[at] as i32+pixels[at+1] as i32+pixels[at+2] as i32)/3;
            if i%16<4 || i%16>=12 || i/16<4 || i/16>=12 {
                outer_min=outer_min.min(*v);
                outer_max=outer_max.max(*v);
            }
        }
        // Ignore isolated pixels, small selection marks and compression noise.
        samples.sort_unstable();
        let spread=samples[250]-samples[5];
        if spread<28 || outer_max-outer_min<25 {continue}
        if spread<42 {return None}
        occupied |= 1u64<<cell;
        // Compare the interior of pieces, rather than counting bright board
        // pixels as white pieces or requiring black squares to be black.
        let mut center = 0;
        for y in 9..15 {
            for x in 9..15 {
                let at=4*((row*24+y)*h/192*w+(col*24+x)*w/192);
                center+=pixels[at] as i32+pixels[at+1] as i32+pixels[at+2] as i32;
            }
        }
        ink[row]+=center/108;
    }
    let contrast=ink[6]+ink[7]-ink[0]-ink[1];
    let side=if contrast>400 {Some(Color::White)} else if contrast < -400 {Some(Color::Black)} else {None};
    Some(Grid{occupied,side})
}

fn matches_grid(board:&Board, side:Color, grid:&Grid)->bool {
    let pieces=board.occupied().0;
    let projected=if side==Color::White {pieces.swap_bytes()} else {pieces.reverse_bits().swap_bytes()};
    grid.occupied==projected
}

fn opening_side(page:&UiSnapshot,r:Rect)->Option<Color>{
    let grid=read_grid(page,r)?;
    matches_grid(&Board::default(),Color::White,&grid).then_some(grid.side).flatten()
}

fn unique_reply(board:&Board, side:Color, grid:&Grid)->Option<Move>{
    let mut found=None;
    let mut ambiguous=false;
    board.generate_moves(|list|{
        for mv in list {
            let mut next=board.clone();
            next.play_unchecked(mv);
            if matches_grid(&next,side,grid) {
                if found.replace(mv).is_some(){ambiguous=true;return true}
            }
        }
        false
    });
    if ambiguous {None} else {found}
}

pub(crate) fn can_observe_setup(s:&UiSnapshot)->bool {
    let Ok(game)=binding(s) else {return false};
    let path=game.route.strip_prefix("https://www.chess.com/")
        .or_else(|| game.route.strip_prefix("https://chess.com/"));
    active(s) && path.is_some_and(|p| p=="play/computer" || p.starts_with("play/computer/")
        || p.starts_with("game/computer/"))
}

fn numbered(label:&str)->bool{
    let Some((num,tail))=label.split_once('.') else {return false};
    num.parse::<u16>().is_ok_and(|n| n>0) && tail.split_whitespace().next()
        .is_none_or(|v| is_chess_san_move(v) || v.starts_with(".."))
}

fn row_label(n:&glide_uia::UiNode)->Option<&str>{
    if n.is_protected {return None}
    let label=n.name.trim();
    if matches!(n.role.as_str(),"text"|"history") {
        return Some(label);
    }
    // Edge sometimes exposes moves as buttons or a single labelled row.
    if matches!(n.role.as_str(),"btn"|"listitem"|"item"|"link"|"group") &&
       (is_chess_san_move(label) || label.eq_ignore_ascii_case("Starting Position") ||
        numbered(label)) {
        return Some(label)
    }
    None
}

fn has_rows(s:&UiSnapshot)->bool{
    s.nodes.iter().filter_map(row_label).any(|name|
        numbered(name))
}

fn verified_side(s:&UiSnapshot,r:Rect,b:&Board)->Result<Color>{
    orientation(s,r,b,None)
}

fn orientation(s:&UiSnapshot,r:Rect,b:&Board,known:Option<Color>)->Result<Color>{
 let mut possible=[true,true];
 let mut player=None;
 let mut candidates=Vec::new();
 for n in &s.nodes{
 let id=n.automation_id.as_str();
 if n.role=="link" && n.name=="Explorer" {
 if let Some(q)=n.value.as_deref().and_then(|u|u.strip_prefix("https://www.chess.com/analysis/explorer?")){
 for c in q.split('&').filter_map(|v|v.strip_prefix("color=")){candidates.push(c)}
 }
 }
 if matches!(id,"player-bottom-white"|"player-bottom-black"){candidates.push(id.trim_start_matches("player-bottom-"))}
 let (x,y)=n.rect.center();
 if !r.contains_point(x,y)||n.rect.width()>r.width()/6||n.rect.height()>r.height()/6{continue}
 let (col,row)=(((x-r.left)*8/r.width()).clamp(0,7) as u8,((y-r.top)*8/r.height()).clamp(0,7) as u8);
 let name=n.name.to_ascii_lowercase();
 let mut words=name.split_whitespace();
 let piece=match (words.next(),words.next()){
 (Some(c @ ("white"|"black")),Some(kind @ ("pawn"|"rook"|"knight"|"bishop"|"queen"|"king")))=>Some((c,kind)),
 _=>None
 };
 for (i,valid) in possible.iter_mut().enumerate(){
 let (file,rank)=if i==0{(b'a'+col,b'8'-row)}else{(b'h'-col,b'1'+row)};
 if n.role=="text"{
 match name.as_bytes(){
 [v @ b'a'..=b'h'] if row==7=>{*valid &= *v==file},
 [v @ b'1'..=b'8'] if col==0||col==7=>{*valid &= *v==rank},
 _=>{}
 }
 }
 if let Some((c,k))=piece{
 let sq=cozy_chess::Square::try_index(((rank-b'1')*8+file-b'a') as usize).unwrap();
 *valid &= b.color_on(sq)==Some(if c=="white"{Color::White}else{Color::Black}) && b.piece_on(sq).is_some_and(|p|format!("{p:?}").eq_ignore_ascii_case(k));
 }
 }
 }
 for c in candidates{
 let side=match c{"white"=>Color::White,"black"=>Color::Black,_=>anyhow::bail!("orientation.invalid_player")};
 ensure!(player.replace(side).is_none_or(|old|old==side),"orientation.conflicting_player");
 }
 match possible {
     [false,false] => anyhow::bail!("orientation.conflicting_board"),
     [true,true] => player.or(known).or_else(|| if b==&Board::default(){opening_side(s,r)}else if b.fullmove_number()==1 && b.side_to_move()==Color::Black {let grid=read_grid(s,r)?; let color=grid.side?; matches_grid(b,color,&grid).then_some(color)}else{None}).context("No board coordinates, piece projection or Explorer color"),
     _ => {
         let facing = if possible[0] {Color::White} else {Color::Black};
         ensure!(player.is_none_or(|side|side==facing),"orientation.flipped_board");
         Ok(facing)
     }
 }
}

fn active(s: &UiSnapshot) -> bool {
    !is_chess_game_over(s) && !s.nodes.iter().any(|n| {
        n.role == "btn" && n.is_enabled && n.name.eq_ignore_ascii_case("Cancel")
    })
}

/// Preserve a previously verified prefix only when visible rows still overlap it.
fn parse_history<'a>(
    names: impl Iterator<Item = &'a str>,
    previous: &[String],
) -> Option<Vec<String>> {
    let mut entries = Vec::new();
    let mut expecting = None;
    let mut initial = false;
    // Chromium may combine a full numbered move row into one accessible label.
    let mut tokens = Vec::new();
    for label in names.map(str::trim) {
        if let Some(dot) = label.find('.').filter(|&i|numbered(label) && is_chess_move_number(&label[..=i])) {
            tokens.push(&label[..=dot]);
            for part in label[dot+1..].split_whitespace() {
                if let Some(i)=part.find('.').filter(|&i|is_chess_move_number(&part[..=i])) {
                    tokens.push(&part[..=i]);
                    if part.len()>i+1 {tokens.push(&part[i+1..]);}
                } else {
                    tokens.push(part);
                }
            }
        } else {
            tokens.push(label);
        }
    }
    for name in tokens {
        if name.eq_ignore_ascii_case("Starting Position") {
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
    recoveries:crate::games::Recovery,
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

fn full_history(page:&UiSnapshot)->Option<(Board,Vec<String>,Vec<u64>)>{
    position(page, &[]).or_else(|| {
            let full = replay(
                page.nodes
                    .iter()
                    .filter_map(row_label),
                &[],
            )?;
            if page.nodes.iter().filter(|n|n.role!="history").filter_map(row_label)
                .any(|name|numbered(name)) {
                position(page, &full.1)
            } else {
                // A scrolled-out history must match a live board crop.
                let r=chess_board_rect(page)?;
                let side=verified_side(page,r,&full.0).ok()?;
                matches_grid(&full.0,side,&read_grid(page,r)?).then_some(full)
            }
        }).or_else(|| {
            if has_rows(page) {return None}
            let grid=read_grid(page,chess_board_rect(page)?)?;
            let mut board=Board::default();
            let hash=board.hash();
            if matches_grid(&board,Color::White,&grid) {
                return Some((board,Vec::new(),vec![hash]));
            }
            // The computer may already have played White's opening move.
            let side=grid.side?;
            let first=unique_reply(&board,side,&grid)?;
            let san=display_san_move(&board,first).to_string();
            board.play_unchecked(first);
            let history=vec![hash,board.hash()];
            Some((board,vec![san],history))
        })
}
fn position(s: &UiSnapshot, previous: &[String]) -> Option<(Board, Vec<String>, Vec<u64>)> {
    replay(
        s.nodes
            .iter()
            .filter(|n|n.role!="history").filter_map(row_label),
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
#[derive(Debug)]
pub(crate) struct MissingPosition;
impl std::fmt::Display for MissingPosition {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        f.write_str("No readable move history or settled opening position")
    }
}
impl std::error::Error for MissingPosition {}

impl Game {
    pub async fn start(
        s: &UiSnapshot,
        uia: &glide_uia::UiaEngine,
        hub: &SteeringHub,
        signal: Option<glide_uia::UiaChangeSignal>,
        cfg: &glide_core::AppConfig,
    ) -> Result<Self> {
        let page = uia.reacquire_game().await?;
        let first=Self::from_document(s,page.clone(),hub,signal.clone(),cfg);
        if first.as_ref().err().is_none_or(|e|!e.is::<MissingPosition>()) {return first}
        // Edge can expose the panel before the board has settled.
        tokio::time::sleep(Duration::from_millis(220)).await;
        ensure!(!hub.is_cancelled() && !hub.is_paused(),"Interrupted game");
        let fresh=uia.reacquire_game().await?;
        ensure!(binding(&page)?==binding(&fresh)?,"Chess document changed");
        Self::from_document(s,fresh,hub,signal,cfg)
    }
    pub(crate) fn from_document(s:&UiSnapshot,page:UiSnapshot,hub:&SteeringHub,signal:Option<glide_uia::UiaChangeSignal>,cfg:&glide_core::AppConfig)->Result<Self>{
        ensure!(
            s.window.hwnd == page.window.hwnd && !s.is_excluded_window,
            "Window changed"
        );
        ensure!(
            !cfg.is_app_excluded(&page.window.process_name, &page.window.title),
            "Private window"
        );
        let binding = binding(&page)?;
        ensure!(active(&page), "Chess board inactive or game over");
        let rect = chess_board_rect(&page).context("Board not found")?;

        let complete=full_history(&page);
        let (board, moves, history) = complete.ok_or(MissingPosition)?;
        let color=verified_side(&page,rect,&board)?;
        tracing::info!(plies=moves.len(),source=if has_rows(&page) {"moves"} else {"opening"},?color,"Local chess position acquired");
        Ok(Self {
            recoveries:Default::default(),
            observations: std::sync::atomic::AtomicUsize::new(1),
            gate: GameGate::new(Category::TurnBased,&page, hub),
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
            "Chess document changed"
        );
        if chess_board_rect(&s) != Some(self.rect) {
            self.recoveries.take()?;
            let r = chess_board_rect(&s).context("Board disappeared")?;
            tokio::time::sleep(Duration::from_millis(90)).await;
            self.guard()?;
            self.observations
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let refreshed = uia.reacquire_game().await?;
            ensure!(
                binding(&refreshed)? == self.binding
                    && !self
                        .cfg
                        .is_app_excluded(&refreshed.window.process_name, &refreshed.window.title)
                    && chess_board_rect(&refreshed) == Some(r)
                    && orientation(&refreshed,r,&self.update(&refreshed).or_else(||position(&refreshed,&[])).context("Unverified layout history")?.0,Some(self.color))?==self.color,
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
                .filter(|n|n.role!="history").filter_map(row_label),
            &self.moves,
        ).or_else(|| {
            if !has_rows(s) && matches_grid(&self.board,self.color,&read_grid(s,self.rect)?) {
                Some(self.moves.clone())
            } else { None }
        })?;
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
    fn visual_progress(&self,s:&UiSnapshot,own:Option<Move>,expected:&Board)
        -> Option<(Board,Vec<String>,Vec<u64>)> {
        if has_rows(s) {return None}
        let grid=read_grid(s,self.rect)?;
        let mut moves=self.moves.clone();
        let mut history=self.history.clone();
        let mut board=expected.clone();
        if let Some(mv)=own {
            moves.push(self.label(mv));
            history.push(board.hash());
        }
        if !matches_grid(&board,self.color,&grid) {
            let reply=unique_reply(&board,self.color,&grid)?;
            moves.push(display_san_move(&board,reply).to_string());
            board.play_unchecked(reply);
            history.push(board.hash());
        }
        Some((board,moves,history))
    }
    async fn recover(&mut self,uia:&glide_uia::UiaEngine,s:&UiSnapshot)->Result<UiSnapshot>{
        self.recoveries.take()?;
        let (_,first,_)=full_history(s).context("recovery.missing_prefix")?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.guard()?;
        let fresh=uia.reacquire_game().await?;
        ensure!(binding(&fresh)?==self.binding && !self.cfg.is_app_excluded(&fresh.window.process_name,&fresh.window.title) && chess_board_rect(&fresh)==Some(self.rect),"recovery.binding_changed");
        let (board,moves,history)=full_history(&fresh).context("recovery.incomplete_replay")?;
        ensure!(moves==first && active(&fresh) && verified_side(&fresh,self.rect,&board)?==self.color,"recovery.unstable");
        self.table=Arc::new(parking_lot::Mutex::new(Search::new()));
        self.predicted=None;
        (self.board,self.moves,self.history)=(board,moves,history);
        tracing::info!(history_rebuilds=1,"Rebound verified game");
        Ok(fresh)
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
        let (x,y)=if old_rect!=self.rect{
            if let Some(piece)=promotion {picker(&s,piece,self.rect).context("Lost promotion target")?}
            else {remap(old_rect,self.rect,x,y)?}
        }else{(x,y)};
        ensure!(
            active(&s) && orientation(&s,self.rect,&self.board,Some(self.color))? == self.color,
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
        if mv.is_some(){
            let now=self.read(uia).await?;
            if !self.update(&now).is_some_and(|(_,m,_)|m==self.moves){
                let fresh=self.recover(uia,&now).await?;
                return Ok((fresh,None));
            }
        }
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
        let mut rescanned=false;
        loop {
            self.guard()?;
            ensure!(
                started.elapsed() < Duration::from_secs(8),
                "No verified reply; no replay"
            );
            let verify = Instant::now();
            let s = self.read(uia).await?;
            let mut progress=self.update(&s);
            if progress.as_ref().is_none_or(|(_,m,_)|m.len()<=self.moves.len()) && !has_rows(&s) {
                if let Some(candidate)=self.visual_progress(&s,mv,&expected) {
                    // A transient animation cannot authorize a second move.
                    tokio::time::sleep(Duration::from_millis(55)).await;
                    self.guard()?;
                    if read_grid(&s,self.rect).is_some_and(|g|matches_grid(&candidate.0,self.color,&g)){
                        progress=Some(candidate);
                    }
                }
            }
            if !rescanned && started.elapsed()>Duration::from_millis(1100) && progress.as_ref().is_none_or(|(_,m,_)|m.len()<=required){
                self.guard()?;
                let full=uia.reacquire_game().await?;
                ensure!(binding(&full)?==self.binding && !self.cfg.is_app_excluded(&full.window.process_name,&full.window.title),"recovery.binding_changed");
                rescanned=true;
                continue;
            }
            if progress.is_none() && (mv.is_none()||observed_own.is_some()) && full_history(&s).is_some(){
                drop(ponder);
                return Ok((self.recover(uia,&s).await?,None));
            }
            if let Some((b, moves, h)) = progress {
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
                            active(&s) && orientation(&s,self.rect,&b,Some(self.color))? == self.color,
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
                tracing::info!(bytes_captured=frame.luma.len()+frame.edges.len(),"board change probe");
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
fn remap(old:Rect,new:Rect,x:i32,y:i32)->Result<(i32,i32)>{
 ensure!(old.contains_point(x,y),"Stale board target");
 let col=(x-old.left)*8/old.width();let row=(y-old.top)*8/old.height();
 ensure!(col<8&&row<8,"Invalid board cell");
 Ok((new.left+(2*col+1)*new.width()/16,new.top+(2*row+1)*new.height()/16))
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

#[derive(Debug, PartialEq, Clone, Copy)]
pub(crate) enum Route {
    Board,
    Puzzle,
    Hint,
    Desktop,
}
pub(crate) fn chess_surface(s:&UiSnapshot)->bool{
 let title=s.window.title.to_ascii_lowercase();
 title.contains("chess")||s.nodes.iter().filter(|n|n.role=="doc").any(|n|{
 let url=n.value.as_deref().unwrap_or("").to_ascii_lowercase();
 url.contains("chess.com")||url.contains("lichess.org")
 })
}

// Only return a single, fully specified navigation operation. Never pass
// an ambiguous continuation to a provider with a live board in context.
pub(crate) fn navigation(goal:&str)->Option<(&'static str,serde_json::Value)>{
 let cmd=goal.trim().trim_end_matches(['.','!','?']).to_ascii_lowercase();
 let cmd=cmd.strip_prefix("please ").unwrap_or(&cmd);
 if cmd.contains([',',';','\n'])||cmd.split_whitespace().any(|w|matches!(w,"and"|"then"|"play"|"move"|"click"|"hint"|"analyze"|"analyse"|"analysis"|"suggest"|"best"|"checkmate"|"board"|"evaluate"|"strategy"|"chess"|"instead"|"not"|"don't")|| (w.len()==2 && matches!(w.as_bytes(),[b'a'..=b'h',b'1'..=b'8']))){return None}
 if cmd=="switch tab"||cmd=="switch tabs"{return Some(("hotkey",serde_json::json!({"keys":"ctrl+tab"})))}
 if let Some((op,target))=cmd.split_once(' '){
 if matches!(op,"maximize"|"minimize"|"restore"|"close")&&matches!(target,"this window"|"window"|"browser"|"edge"|"the window"|"the browser"){
 return Some(("window_control",serde_json::json!({"action":op})))
 }
 }
 if matches!(cmd,"minimize"|"maximize"|"restore"){return Some(("window_control",serde_json::json!({"action":cmd})))}
 if let Some(t)=cmd.strip_prefix("switch to ").or_else(||cmd.strip_prefix("switch tab to ")){
 if !t.is_empty()&&t.split_whitespace().count()<=5 && !matches!(t,"next tab"|"previous tab"){
 return Some(("switch_tab",serde_json::json!({"target":t.trim_end_matches(" tab")})))
 }
 }
 let (tool,args)=crate::local::launch_with_catalog_state(goal,true,None)?;
 match tool{
 "scroll"|"switch_tab"=>Some((tool,args)),
 "open_url" if matches!(cmd.split_whitespace().next(),Some("open"|"go"|"launch")) && args["url"].as_str().is_some_and(|v|v.starts_with("https://")||v.starts_with("http://"))=>Some((tool,args)),
 "hotkey" if matches!(args["keys"].as_str(),Some("ctrl+w"|"cmd+w"|"ctrl+t"|"ctrl+tab"|"ctrl+shift+tab"|"alt+left"|"alt+right"|"ctrl+r"|"ctrl+shift+t"|"f5"|"cmd+["|"cmd+]"))=>Some((tool,args)),
 _=>None
 }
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
    let words = g.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>();
    let page = s.is_some_and(chess_surface);
    if page && navigation(goal).is_some() {
        return Route::Desktop;
    }
    let has = |w: &str| words.contains(&w);
    let board_command = page && matches!(words.as_slice(),
        ["play"] | ["play","now"] | ["start","playing"] | ["play","it"] | ["play","for","me"] | ["play","this","game"] | ["play","the","game"] |
        ["continue","playing"] | ["continue","the","game"] | ["continue","this","game"]);
    if requested(goal) || board_command || (page && g.ends_with("continue this game") && !has("not") && !has("don")) {
        return Route::Board;
    }
    if (page || has("chess")) && (has("hint") || has("suggest") || has("analyze")
        || has("analyse") || has("move") || (has("best") && has("move")) || g.contains("what should i play")) {
        return Route::Hint;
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
    fn edge_orientation_and_recovery(){
 let mut s=page("https://www.chess.com/game/computer/42");
 s.nodes[2].automation_id="player-top-bot".into();s.nodes[2].name="Opponent 1".into();
 assert!(binding(&s).is_ok());
 let r=s.nodes[1].rect;
 for (name,x,y) in [("a",205,570),("1",665,570),("White Pawn",230,508),("Black Pawn",230,210),("Avatar",209,610)]{
 s.nodes.push(UiNode{role:if name=="Avatar"{"img"}else{"text"}.into(),name:name.into(),rect:Rect{left:x,top:y,right:x+10,bottom:y+10},..Default::default()});
 }
 assert_eq!(verified_side(&s,r,&Board::default()).unwrap(),Color::White);
 s.nodes[4].name="8".into();assert!(verified_side(&s,r,&Board::default()).is_err());
 s.nodes[4].name="1".into();s.nodes[5].name="Black Pawn".into();assert!(verified_side(&s,r,&Board::default()).is_err());
 assert_eq!(remap(r,Rect{left:10,top:0,right:810,bottom:800},230,150).unwrap(),(60,50));
 assert!(replay(["1.","e4"].into_iter(),&["e4".into(),"e5".into()]).is_none());
 assert!(replay(["1.","e4"].into_iter(),&[]).is_some());
 assert_eq!(replay(["1. e4 e5","2. Nf3"].into_iter(),&[]).unwrap().1.len(),3);
 }
 #[test]
    fn local_engine_is_independent_of_opponent_metadata() {
        for url in ["https://www.chess.com/play/computer", "https://www.chess.com/play/computer/slug",
                    "https://www.chess.com/game/live/39", "https://lichess.org/xyz"] {
            let mut s = page(url);
            s.nodes.pop();
            let initial = binding(&s).unwrap();
            s.nodes[0].id = "page-2".into();
            assert_ne!(initial, binding(&s).unwrap());
            s.nodes.push(UiNode {role:"link".into(),name:"Explorer".into(),
                value:Some("https://www.chess.com/analysis/explorer?color=black".into()),..Default::default()});
            assert_eq!(verified_side(&s,s.nodes[1].rect,&Board::default()).unwrap(),Color::Black);
        }
    }
    #[test]
    fn conflicting_ids_and_boards_stop() {
        let mut s = page("https://chess.com/game/computer/42");
        s.nodes[1].automation_id = "game-id-8".into();
        s.nodes[2].automation_id = "game-id-9".into();
        assert!(binding(&s).is_err());
        s.nodes[1].automation_id.clear();
        let mut other = s.nodes[1].clone();
        other.rect.top += 10;
        s.nodes.push(other);
        assert!(binding(&s).is_err());
    }
    #[test]
    fn unrelated_speech_does_not_start_play() {
        let s = page("https://chess.com/game/live/42");
        assert_eq!(route("play chess",Some(&s)), Route::Board);
        assert_eq!(route("hint",Some(&s)), Route::Hint);
        assert_eq!(route("please open chess.com",Some(&s)), Route::Desktop);
        assert_eq!(route("what time is it",Some(&s)), Route::Desktop);
    }
}

use crate::games::{Category,GameGate};
#[test]fn navigation_is_separate_from_assistance(){
 let mut page=UiSnapshot::default();page.window.title="Chess.com".into();
 for cmd in ["close this tab","switch to YouTube","minimize Edge","go back","scroll down","switch tab","maximize","open https://example.org"]{
 assert_eq!(route(cmd,Some(&page)),Route::Desktop,"{cmd}");
 }
 for cmd in ["suggest a move","analyze this position","hint"]{
 assert_eq!(route(cmd,Some(&page)),Route::Hint,"{cmd}");
 }
}

#[cfg(test)]
mod edge_replay {
    use super::*;

    #[test]
    fn compact_rows_and_buttons() {
        let mut s=UiSnapshot::default();
        for label in ["1.e4 e5", "2.", "Nf3", "Nc6"] {
            s.nodes.push(glide_uia::UiNode {role:"btn".into(),name:label.into(),..Default::default()});
        }
        let (_,moves,hashes)=position(&s,&[]).unwrap();
        assert_eq!(moves.len(),4);
        assert_eq!(hashes.len(),5);
        assert!(replay(["1.e4 e5 2.Nf3 Nc6"].into_iter(),&[]).is_some());
        assert!(replay(["1.e4 e6 2.e5 e5"].into_iter(),&[]).is_none());
    }

    #[test]
    fn crop_and_unique_reply_both_orientations() {
        let mut pixels=vec![150u8;480*480*4];
        for row in [0usize,1,6,7] {
            for col in 0..8 {
                for y in 15..45 {
                    for x in 15..45 {
                        let i=((row*60+y)*480+col*60+x)*4;
                        pixels[i..i+3].fill(if row<2 {35}else{245});
                    }
                }
            }
        }
        let grid=classify_grid(&pixels,480,480).unwrap();
        assert_eq!(grid.side,Some(Color::White));
        assert!(matches_grid(&Board::default(),Color::White,&grid));
        let board=Board::default();
        let mv=parse_san_move(&board,"e4").unwrap();
        for (side,from,to) in [(Color::White,52,36),(Color::Black,11,27)] {
            let after=Grid{occupied:grid.occupied^(1u64<<from)^(1u64<<to),side:Some(side)};
            assert_eq!(unique_reply(&board,side,&after),Some(mv));
            assert!(unique_reply(&board,side,&grid).is_none());
        }
    }
}
