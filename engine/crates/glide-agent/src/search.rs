//! Time-bounded move selection for computer opponents. No opening book.
use cozy_chess::{Board, Color, Move, Piece, Square};
use std::time::{Duration, Instant};

const MATE: i32 = 30000;

fn value(piece: Piece) -> i32 {
    [100, 320, 335, 505, 930, 0][piece as usize]
}

fn distance(a: Square, b: Square) -> i32 {
    (a.file() as i32 - b.file() as i32)
        .abs()
        .max((a.rank() as i32 - b.rank() as i32).abs())
}

fn evaluate(board: &Board) -> i32 {
    let side = board.side_to_move();
    let mut score = 0;
    for c in [side, !side] {
        let mut subtotal = 0;
        for piece in Piece::ALL {
            let pieces = board.pieces(piece) & board.colors(c);
            subtotal += value(piece) * pieces.len() as i32;
            for sq in pieces {
                let f = sq.file() as i32;
                let r = if c == Color::White {
                    sq.rank() as i32
                } else {
                    7 - sq.rank() as i32
                };
                let center = 14 - (2 * f - 7).abs() - (2 * r - 7).abs();
                subtotal += match piece {
                    Piece::Pawn => r * r * 2 + center,
                    Piece::Knight | Piece::Bishop => center * 4,
                    Piece::King if board.occupied().len() <= 10 => center * 4,
                    Piece::King => -center * 2,
                    _ => center,
                };
            }
        }
        score += if c == side { subtotal } else { -subtotal };
    }
    if board.occupied().len() <= 10 && score.abs() > 350 {
        score += score.signum() * 12 * (7 - distance(board.king(side), board.king(!side)));
    }
    score
}

fn moves(board: &Board, best: Option<Move>) -> Vec<Move> {
    let mut all = Vec::with_capacity(40);
    board.generate_moves(|list| {
        all.extend(list);
        false
    });
    all.sort_by_cached_key(|m| {
        if Some(*m) == best {
            return -50000;
        }
        let gain = board.piece_on(m.to).map_or(0, value) + m.promotion.map_or(0, value);
        if gain > 0 {
            board.piece_on(m.from).map_or(0, value) - 10 * gain
        } else {
            0
        }
    });
    all
}

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
#[derive(Clone, Copy, PartialEq, Default)]
enum Bound {
    #[default]
    Exact,
    Lower,
    Upper,
}
#[derive(Clone, Copy, Default)]
struct Entry {
    key: u64,
    context: u64,
    depth: i32,
    best: Option<Move>,
    value: i32,
    bound: Bound,
    generation: u32,
}
fn encode(s: i32, p: i32) -> i32 {
    if s.abs() > MATE - 100 {
        s + s.signum() * p
    } else {
        s
    }
}
fn context(b: &Board, h: &[u64]) -> u64 {
    // Only reversible ancestors can affect a draw. Never reuse a score across histories.
    h.iter()
        .rev()
        .take(b.halfmove_clock() as usize + 1)
        .fold(b.halfmove_clock() as u64, |a, x| {
            a.rotate_left(13)
                .wrapping_add(*x)
                .wrapping_mul(0x9e3779b97f4a7c15)
        })
}
pub(crate) fn draw(b: &Board, h: &[u64]) -> bool {
    b.halfmove_clock() >= 100
        || h.iter()
            .rev()
            .take(b.halfmove_clock() as usize + 1)
            .filter(|&&k| k == b.hash())
            .count()
            >= 3
}
pub(crate) struct Search {
    table: Vec<Entry>,
    // Keep independently proven winning subtrees across TT replacement by pondering.
    mates: std::collections::VecDeque<Entry>,
    generation: u32,
    deadline: Instant,
    stop: Arc<AtomicBool>,
    nodes: usize,
    hits: usize,
    pub depth: i32,
    pub mate: Option<i32>,
}
impl Search {
    pub fn new() -> Self {
        let mb = std::env::var("GLIDE_CHESS_TT_MB")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|m| matches!(*m, 4 | 16 | 32 | 64))
            .unwrap_or(16);
        Self {
            mates: std::collections::VecDeque::with_capacity(256),
            table: vec![Entry::default(); mb * 1024 * 1024 / std::mem::size_of::<Entry>()],
            generation: 0,
            deadline: Instant::now(),
            stop: Arc::default(),
            nodes: 0,
            hits: 0,
            depth: 0,
            mate: None,
        }
    }
    pub fn rate(&self) -> f64 {
        self.hits as f64 / self.nodes.max(1) as f64
    }
    fn index(&self, b: &Board) -> usize {
        b.hash() as usize % self.table.len()
    }
    fn score(
        &mut self,
        b: &Board,
        h: &mut Vec<u64>,
        depth: i32,
        ply: i32,
        mut alpha: i32,
        beta: i32,
    ) -> Option<i32> {
        self.nodes += 1;
        if self.stop.load(Ordering::Relaxed) || Instant::now() >= self.deadline {
            return None;
        }
        let i = self.index(b);
        let old = self.table[i];
        let key = b.hash();
        let hint = if old.key == key { old.best } else { None };
        let ctx = context(b, h);
        let check = !b.checkers().is_empty();
        let all = moves(b, hint);
        if all.is_empty() {
            return Some(if check { -MATE + ply } else { 0 });
        }
        if draw(b, h) {
            return Some(0);
        }
        if hint.is_some() && old.context == ctx && old.depth >= depth {
            let v = encode(old.value, -ply);
            if old.bound == Bound::Exact
                || (old.bound == Bound::Lower && v >= beta)
                || (old.bound == Bound::Upper && v <= alpha)
            {
                self.hits += 1;
                return Some(v);
            }
        }
        let start = alpha;
        if depth <= 0 && (!check || depth <= -3) {
            let v = evaluate(b);
            if depth <= -3 || v >= beta {
                return Some(v);
            }
            alpha = alpha.max(v);
        }
        let mut best = None;
        for mv in all {
            if depth <= 0
                && !check
                && mv.promotion.is_none()
                && !b.colors(!b.side_to_move()).has(mv.to)
            {
                continue;
            }
            let mut child = b.clone();
            child.play_unchecked(mv);
            h.push(child.hash());
            let mut v = if best.is_some() {
                -self.score(&child, h, depth - 1, ply + 1, -alpha - 1, -alpha)?
            } else {
                -self.score(&child, h, depth - 1, ply + 1, -beta, -alpha)?
            };
            if best.is_some() && v > alpha && v < beta {
                v = -self.score(&child, h, depth - 1, ply + 1, -beta, -alpha)?
            }
            h.pop();
            if best.is_none() || v > alpha {
                best = Some(mv)
            }
            alpha = alpha.max(v);
            if alpha >= beta {
                break;
            }
        }
        let bound = if alpha >= beta {
            Bound::Lower
        } else if alpha <= start {
            Bound::Upper
        } else {
            Bound::Exact
        };
        if depth > 0 && (old.generation != self.generation || depth >= old.depth) {
            self.table[i] = Entry {
                key,
                context: ctx,
                depth,
                best,
                value: encode(alpha, ply),
                bound,
                generation: self.generation,
            };
        }
        if bound == Bound::Exact && alpha > MATE - 100 && best.is_some() {
            if self.mates.len() == 256 {
                self.mates.pop_front();
            }
            self.mates.push_back(Entry {
                key,
                context: ctx,
                depth,
                best,
                value: encode(alpha, ply),
                bound,
                generation: self.generation,
            });
        }
        Some(alpha)
    }
    pub fn pick(
        &mut self,
        b: &Board,
        h: &[u64],
        budget: Duration,
        stop: Arc<AtomicBool>,
    ) -> Option<Move> {
        self.stop = stop;
        self.generation = self.generation.wrapping_add(1);
        self.deadline = Instant::now() + budget;
        self.depth = 0;
        self.mate = None;
        self.nodes = 0;
        self.hits = 0;
        if draw(b, h) || self.stop.load(Ordering::Relaxed) {
            return None;
        }
        let i = self.index(b);
        let ctx = context(b, h);
        let old = self
            .mates
            .iter()
            .rev()
            .find(|e| e.key == b.hash() && e.context == ctx)
            .copied()
            .unwrap_or(self.table[i]);
        // Only exact wins can short-circuit search. A PV hint alone is insufficient.
        if old.key == b.hash()
            && old.context == context(b, h)
            && old.bound == Bound::Exact
            && old.value > MATE - 100
            && old.best.is_some_and(|m| b.is_legal(m))
        {
            self.mate = Some(MATE - old.value);
            self.hits = 1;
            self.nodes = 1;
            self.depth = old.depth;
            return old.best;
        }
        let mut best = moves(b, None).first().copied()?;
        for d in 1..=10 {
            let Some(v) = self.score(b, &mut h.to_vec(), d, 0, -MATE - 1, MATE + 1) else {
                break;
            };
            let e = self.table[i];
            if e.key == b.hash()
                && e.context == context(b, h)
                && let Some(m) = e.best
            {
                best = m;
            }
            self.depth = d;
            if v > MATE - 100 {
                self.mate = Some(MATE - v);
                break;
            }
        }
        Some(best)
    }
}
pub(crate) struct Ponder {
    stop: Arc<AtomicBool>,
    rx: std::sync::mpsc::Receiver<(Board, Vec<u64>, Move)>,
}
impl Drop for Ponder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release)
    }
}
impl Ponder {
    pub fn start(table: Arc<parking_lot::Mutex<Search>>, b: Board, h: Vec<u64>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("chess-ponder".into())
            .spawn(move || {
                #[cfg(windows)]
                unsafe {
                    use windows::Win32::System::Threading::*;
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                let Some(mut search) = table.try_lock() else {
                    return;
                };
                let preferred = search.pick(&b, &h, Duration::from_millis(22), cancel.clone());
                for reply in moves(&b, preferred).into_iter().take(3) {
                    if cancel.load(Ordering::Acquire) {
                        break;
                    }
                    let mut child = b.clone();
                    child.play_unchecked(reply);
                    let mut path = h.clone();
                    path.push(child.hash());
                    if let Some(m) =
                        search.pick(&child, &path, Duration::from_millis(65), cancel.clone())
                    {
                        if cancel.load(Ordering::Acquire) || tx.send((child, path, m)).is_err() {
                            break;
                        }
                    }
                }
            });
        Self { stop, rx }
    }
    pub fn finish(self, b: &Board, h: &[u64]) -> Option<Move> {
        self.stop.store(true, Ordering::Release);
        self.rx
            .try_iter()
            .find(|(p, path, m)| p == b && path == h && b.is_legal(*m))
            .map(|t| t.2)
    }
}
#[cfg(test)]
pub(crate) fn choose(b: &Board, h: &[u64], budget: Duration) -> Option<Move> {
    Search::new().pick(b, h, budget, Arc::default())
}
#[test]
fn normalization_and_history() {
    for v in [MATE - 7, 5, -MATE + 7] {
        assert_eq!(encode(encode(v, 4), -4), v)
    }
    let b = Board::default();
    let mut repeated = b.clone();
    for _ in 0..2 {
        for m in ["g1f3", "g8f6", "f3g1", "f6g8"] {
            repeated.play(m.parse().unwrap())
        }
    }
    let h = [b.hash(); 9];
    assert!(draw(&repeated, &h));
    assert!(!draw(&b, &h));
    assert_ne!(context(&b, &h), context(&repeated, &h));
}
#[test]
fn ponder_exact_match_only() {
    let b = Board::default();
    for hit in [true, false] {
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = Arc::<AtomicBool>::default();
        tx.send((b.clone(), vec![b.hash()], "e2e4".parse().unwrap()))
            .unwrap();
        assert_eq!(
            Ponder {
                rx,
                stop: stop.clone()
            }
            .finish(&b, &[if hit { b.hash() } else { 0 }])
            .is_some(),
            hit
        );
        assert!(stop.load(Ordering::Acquire));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finishes_mate_in_one_and_leaves_stalemates_alone() {
        for fen in [
            "7k/5Q2/6K1/8/8/8/8/8 w - - 0 1",
            "8/8/8/8/8/6k1/5q2/7K b - - 0 1",
        ] {
            let mut b: Board = fen.parse().unwrap();
            let mv = choose(&b, &[], Duration::from_millis(50)).unwrap();
            b.play(mv);
            assert_eq!(b.status(), cozy_chess::GameStatus::Won);
        }
        let stale: Board = "7k/5Q2/6K1/8/8/8/8/8 b - - 0 1".parse().unwrap();
        assert_eq!(choose(&stale, &[], Duration::from_millis(5)), None);
    }
}
#[test]
fn warm_mate_and_cancellation() {
    let b: Board = "7k/5Q2/6K1/8/8/8/8/8 w - - 0 1".parse().unwrap();
    let mut s = Search::new();
    let history = [b.hash()];
    let cold = Instant::now();
    let m = s
        .pick(&b, &history, Duration::from_millis(250), Arc::default())
        .unwrap();
    let first = cold.elapsed();
    let warm = Instant::now();
    assert_eq!(
        Some(m),
        s.pick(&b, &history, Duration::ZERO, Arc::default())
    );
    println!(
        "mate cold {:?}, cached {:?}, depth {}, hit fraction {}",
        first,
        warm.elapsed(),
        s.depth,
        s.rate()
    );
    assert_eq!(s.rate(), 1.);
    assert_eq!(s.mate, Some(1));
    assert!(
        s.pick(
            &b,
            &history,
            Duration::from_secs(1),
            Arc::new(AtomicBool::new(true))
        )
        .is_none()
    );
    let drawn: Board = "7k/5Q2/6K1/8/8/8/8/8 w - - 100 51".parse().unwrap();
    assert!(
        s.pick(&drawn, &history, Duration::from_secs(1), Arc::default())
            .is_none()
    );
}
