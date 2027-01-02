//! Optional persistent local UCI chess engine wrapper (e.g. Stockfish).
//! Zero external crates, zero network calls, zero GPL bundling.
//! Automatically falls back to the built-in `search.rs` engine when unavailable.
use cozy_chess::{Board, Move};
use parking_lot::Mutex;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

struct Engine {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Engine {
    fn spawn(path: &Path) -> std::io::Result<Self> {
        let mut cmd = Command::new(path);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "missing stdin")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "missing stdout")
        })?;
        let mut eng = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        };
        eng.send("uci")?;
        if !eng.wait_for("uciok", Duration::from_secs(3)) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "UCI engine did not respond with uciok",
            ));
        }
        let _ = eng.send("setoption name Hash value 64");
        eng.send("isready")?;
        if !eng.wait_for("readyok", Duration::from_secs(3)) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "UCI engine did not respond with readyok",
            ));
        }
        Ok(eng)
    }

    fn send(&mut self, line: &str) -> std::io::Result<()> {
        writeln!(self.stdin, "{line}")?;
        self.stdin.flush()
    }

    fn wait_for(&mut self, token: &str, timeout: Duration) -> bool {
        let start = Instant::now();
        let mut line = String::new();
        while start.elapsed() < timeout {
            line.clear();
            match self.stdout.read_line(&mut line) {
                Ok(0) | Err(_) => return false,
                Ok(_) if line.trim() == token => return true,
                Ok(_) => {}
            }
        }
        false
    }

    fn best_move(&mut self, board: &Board, movetime_ms: u64) -> Option<(Move, Option<u32>)> {
        let fen = board.to_string();
        self.send(&format!("position fen {fen}")).ok()?;
        self.send(&format!("go movetime {movetime_ms}")).ok()?;
        let deadline = Duration::from_millis(movetime_ms.saturating_add(2_000));
        let start = Instant::now();
        let mut line = String::new();
        let mut last_depth = None;
        while start.elapsed() < deadline {
            line.clear();
            match self.stdout.read_line(&mut line) {
                Ok(0) | Err(_) => return None,
                Ok(_) => {
                    let trimmed = line.trim();
                    if let Some(d) = parse_info_depth(trimmed) {
                        last_depth = Some(d);
                    }
                    if let Some(mv_str) = parse_bestmove(trimmed) {
                        let mv = parse_legal_uci_move(board, mv_str)?;
                        return Some((mv, last_depth));
                    }
                }
            }
        }
        let _ = self.send("stop");
        None
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.send("quit");
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn parse_info_depth(line: &str) -> Option<u32> {
    if !line.starts_with("info ") {
        return None;
    }
    let mut parts = line.split_whitespace();
    while let Some(tok) = parts.next() {
        if tok == "depth" {
            return parts.next()?.parse().ok();
        }
    }
    None
}

fn parse_bestmove(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("bestmove ")?;
    let mv = rest.split_whitespace().next()?;
    if mv.is_empty() || mv == "(none)" || mv == "0000" {
        None
    } else {
        Some(mv)
    }
}

fn parse_legal_uci_move(board: &Board, uci: &str) -> Option<Move> {
    if let Ok(mv) = Move::from_str(uci) {
        if board.is_legal(mv) {
            return Some(mv);
        }
    }
    // Standard UCI emits king-destination castling (e1g1/e1c1/e8g8/e8c8),
    // while cozy-chess uses king-captures-rook (e1h1/e1a1/e8h8/e8a8).
    let mapped = match uci {
        "e1g1" => Some("e1h1"),
        "e1c1" => Some("e1a1"),
        "e8g8" => Some("e8h8"),
        "e8c8" => Some("e8a8"),
        _ => None,
    }?;
    let mv = Move::from_str(mapped).ok()?;
    (board.piece_on(mv.from) == Some(cozy_chess::Piece::King) && board.is_legal(mv)).then_some(mv)
}

fn find_binary() -> Option<PathBuf> {
    if let Some(custom) = std::env::var_os("GLIDE_STOCKFISH") {
        let p = PathBuf::from(custom);
        if p.is_file() {
            return Some(p);
        }
    }
    let names: &[&str] = if cfg!(target_os = "windows") {
        &["stockfish.exe", "stockfish"]
    } else {
        &["stockfish"]
    };
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local);
        for dir in ["GLIDE", "BUADive-Computer"] {
            for name in names {
                let p = base.join(dir).join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            for name in names {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

static STATE: OnceLock<Mutex<Option<Engine>>> = OnceLock::new();
static BINARY: OnceLock<Option<PathBuf>> = OnceLock::new();

/// True when an optional local UCI chess engine binary is available.
pub(crate) fn available() -> bool {
    BINARY.get_or_init(find_binary).is_some()
}

/// Queries an optional local UCI chess engine (e.g. Stockfish).
/// Returns `None` cleanly if no binary is installed, if the engine fails, or if
/// the returned move is illegal, letting `bot.rs` fall back to `search.rs`.
pub(crate) fn best_move(board: &Board, movetime_ms: u64) -> Option<Move> {
    let bin = BINARY.get_or_init(find_binary).as_ref()?;
    let lock = STATE.get_or_init(|| Mutex::new(None));
    let mut guard = lock.lock();
    if guard.is_none() {
        match Engine::spawn(bin) {
            Ok(eng) => {
                tracing::info!(engine = %bin.display(), "Local UCI chess engine ready");
                *guard = Some(eng);
            }
            Err(e) => {
                tracing::warn!(engine = %bin.display(), error = %e, "Failed to start local UCI engine; falling back to built-in search");
                return None;
            }
        }
    }
    let started = Instant::now();
    let result = guard.as_mut()?.best_move(board, movetime_ms);
    if result.is_none() {
        tracing::warn!("Local UCI engine failed to return a legal move; resetting and falling back");
        *guard = None;
        return None;
    }
    let (mv, depth) = result?;
    tracing::info!(
        uci = %mv,
        depth = ?depth,
        search_ms = started.elapsed().as_secs_f64() * 1000.0,
        "local uci search"
    );
    Some(mv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bestmove_and_depth() {
        assert_eq!(parse_bestmove("bestmove e2e4 ponder e7e5"), Some("e2e4"));
        assert_eq!(parse_bestmove("bestmove (none)"), None);
        assert_eq!(parse_bestmove("bestmove 0000"), None);
        assert_eq!(parse_bestmove("info depth 14 score cp 32"), None);
        assert_eq!(parse_info_depth("info depth 18 seldepth 24 pv e2e4"), Some(18));
        assert_eq!(parse_info_depth("bestmove e2e4"), None);
    }

    #[test]
    fn validates_legal_uci_moves_against_board() {
        let board = Board::default();
        assert!(parse_legal_uci_move(&board, "e2e4").is_some());
        assert!(parse_legal_uci_move(&board, "e2e5").is_none());
        assert!(parse_legal_uci_move(&board, "e7e5").is_none());
        assert!(parse_legal_uci_move(&board, "invalid").is_none());

        let castle: Board =
            "r2qkbnr/pppb1ppp/2np4/1B6/3NP3/8/PPP2PPP/RNBQK2R w KQkq - 1 6"
                .parse()
                .unwrap();
        let mv = parse_legal_uci_move(&castle, "e1g1").unwrap();
        assert_eq!(mv.to_string(), "e1h1");
    }
}
